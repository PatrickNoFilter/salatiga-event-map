use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use std::net::{IpAddr, SocketAddr};
use tokio::sync::OnceCell;

use crate::{db_err, AppError, AppState};

/// Visitor counting with an IP log (v0.5.0). The web app and the Android
/// app POST /api/visit once per open; the API records time, client IP,
/// user agent, source (web/app) and path in Neon. GET /api/admin/stats
/// (admin token) aggregates: visits = sessions (same IP + UA within a
/// 30-minute bucket counts once), people = unique IPs. Obvious bots are
/// excluded from the aggregates by UA pattern but kept in the raw rows.
/// Entries older than 90 days are deleted whenever stats are loaded.
/// The table is created lazily on first use (same DDL as
/// migrations/0004_visits.sql) so deploys need no manual migration step.
const BOT_RE: &str = "(bot|crawler|spider|slurp|headless|curl|wget|python-requests|go-http-client|scrapy|monitor|uptime|bingpreview|facebookexternalhit|whatsapp|telegrambot)";

const SESSION_EXPR: &str = "count(DISTINCT (ip || '|' || ua || '|' || (floor(extract(epoch from ts) / 1800)::bigint)::text))";

static VISITS_READY: OnceCell<()> = OnceCell::const_new();

async fn ensure_visits(pool: &PgPool) -> Result<(), AppError> {
    VISITS_READY
        .get_or_try_init(|| async {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS visits (\
                    id uuid PRIMARY KEY DEFAULT gen_random_uuid(), \
                    ts timestamptz NOT NULL DEFAULT now(), \
                    ip text NOT NULL, \
                    ua text NOT NULL DEFAULT '', \
                    source text NOT NULL DEFAULT 'web', \
                    path text NOT NULL DEFAULT '/')",
            )
            .execute(pool)
            .await
            .map_err(db_err)?;
            sqlx::query("CREATE INDEX IF NOT EXISTS visits_ts_idx ON visits (ts DESC)")
                .execute(pool)
                .await
                .map_err(db_err)?;
            sqlx::query("CREATE INDEX IF NOT EXISTS visits_ip_idx ON visits (ip)")
                .execute(pool)
                .await
                .map_err(db_err)?;
            Ok::<(), AppError>(())
        })
        .await?;
    Ok(())
}

fn client_ip(headers: &HeaderMap, addr: &SocketAddr) -> String {
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = xff.split(',').next() {
            let t = first.trim();
            if t.parse::<IpAddr>().is_ok() {
                return t.to_string();
            }
        }
    }
    if let Some(xr) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        let t = xr.trim();
        if t.parse::<IpAddr>().is_ok() {
            return t.to_string();
        }
    }
    addr.ip().to_string()
}

#[derive(Deserialize)]
pub struct VisitIn {
    source: Option<String>,
    path: Option<String>,
}

pub async fn record_visit(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<VisitIn>,
) -> Result<StatusCode, AppError> {
    ensure_visits(&state.pool).await?;
    let ip = client_ip(&headers, &addr);
    let ua: String = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    let source = match body.source.as_deref() {
        Some("app") => "app",
        _ => "web",
    };
    let path: String = body
        .path
        .unwrap_or_else(|| "/".to_string())
        .chars()
        .take(200)
        .collect();
    // Collapse double-fires (reloads, double mounts) inside 60 seconds.
    let dup: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM visits WHERE ip = $1 AND ua = $2 AND ts > now() - interval '60 seconds' LIMIT 1",
    )
    .bind(&ip)
    .bind(&ua)
    .fetch_optional(&state.pool)
    .await
    .map_err(db_err)?;
    if dup.is_none() {
        sqlx::query("INSERT INTO visits (ip, ua, source, path) VALUES ($1, $2, $3, $4)")
            .bind(&ip)
            .bind(&ua)
            .bind(source)
            .bind(&path)
            .execute(&state.pool)
            .await
            .map_err(db_err)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn window_stats(pool: &PgPool, cond: &'static str) -> Result<serde_json::Value, AppError> {
    let sql = format!(
        "SELECT {SESSION_EXPR} AS visits, count(DISTINCT ip) AS people, count(*) AS raw \
         FROM visits WHERE {cond} AND ua !~* $1"
    );
    let (visits, people, raw): (i64, i64, i64) = sqlx::query_as(&sql)
        .bind(BOT_RE)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
    Ok(json!({ "visits": visits, "people": people, "raw": raw }))
}

pub async fn admin_stats(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    ensure_visits(&state.pool).await?;
    sqlx::query("DELETE FROM visits WHERE ts < now() - interval '90 days'")
        .execute(&state.pool)
        .await
        .map_err(db_err)?;

    let today = window_stats(
        &state.pool,
        "(ts AT TIME ZONE 'Asia/Jakarta')::date = (now() AT TIME ZONE 'Asia/Jakarta')::date",
    )
    .await?;
    let days7 = window_stats(&state.pool, "ts > now() - interval '7 days'").await?;
    let days30 = window_stats(&state.pool, "ts > now() - interval '30 days'").await?;
    let all = window_stats(&state.pool, "true").await?;

    let by_source_sql = format!(
        "SELECT source, {SESSION_EXPR} AS visits, count(DISTINCT ip) AS people \
         FROM visits WHERE ts > now() - interval '30 days' AND ua !~* $1 \
         GROUP BY source ORDER BY visits DESC"
    );
    let by_source: Vec<(String, i64, i64)> = sqlx::query_as(&by_source_sql)
        .bind(BOT_RE)
        .fetch_all(&state.pool)
        .await
        .map_err(db_err)?;

    let daily_sql = format!(
        "SELECT ((ts AT TIME ZONE 'Asia/Jakarta')::date)::text AS d, \
         {SESSION_EXPR} AS visits, count(DISTINCT ip) AS people \
         FROM visits WHERE ts > now() - interval '30 days' AND ua !~* $1 \
         GROUP BY d ORDER BY d DESC"
    );
    let daily: Vec<(String, i64, i64)> = sqlx::query_as(&daily_sql)
        .bind(BOT_RE)
        .fetch_all(&state.pool)
        .await
        .map_err(db_err)?;

    let paths_sql = format!(
        "SELECT path, {SESSION_EXPR} AS visits \
         FROM visits WHERE ts > now() - interval '30 days' AND ua !~* $1 \
         GROUP BY path ORDER BY visits DESC LIMIT 10"
    );
    let top_paths: Vec<(String, i64)> = sqlx::query_as(&paths_sql)
        .bind(BOT_RE)
        .fetch_all(&state.pool)
        .await
        .map_err(db_err)?;

    let recent: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT to_char(ts AT TIME ZONE 'Asia/Jakarta', 'YYYY-MM-DD HH24:MI') AS t, \
         ip, source, path, left(ua, 120) AS ua \
         FROM visits WHERE ua !~* $1 ORDER BY ts DESC LIMIT 50",
    )
    .bind(BOT_RE)
    .fetch_all(&state.pool)
    .await
    .map_err(db_err)?;

    Ok(Json(json!({
        "windows": { "today": today, "days7": days7, "days30": days30, "all": all },
        "by_source": by_source.iter().map(|(s, v, p)| json!({ "source": s, "visits": v, "people": p })).collect::<Vec<_>>(),
        "daily": daily.iter().map(|(d, v, p)| json!({ "date": d, "visits": v, "people": p })).collect::<Vec<_>>(),
        "top_paths": top_paths.iter().map(|(p, v)| json!({ "path": p, "visits": v })).collect::<Vec<_>>(),
        "recent": recent.iter().map(|(t, ip, s, p, ua)| json!({ "time": t, "ip": ip, "source": s, "path": p, "ua": ua })).collect::<Vec<_>>(),
    })))
}
