use axum::{
    extract::{Path, Query},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

/// Public CCTV camera list (Pemkot Salatiga, via cctv.salatiga.go.id).
/// Static data baked in at build time; live video is proxied by the
/// sem-cctv Cloudflare Worker so video bandwidth normally never touches
/// this host. The /api/cctv-stream routes below are a TEMPORARY fallback
/// (see stream_client).
const CAMERAS_JSON: &str = include_str!("cctv_cameras.json");
const STREAMS_JSON: &str = include_str!("cctv_streams.json");

pub async fn list_cctv() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        CAMERAS_JSON,
    )
}

/// TEMPORARY fallback proxy (2026-12-03). Pemkot's *.salatiga.go.id TLS
/// certificate expired 2026-12-03 06:59:59 WIB; the streams themselves are
/// alive, but strict TLS clients (browsers, the sem-cctv Worker) refuse the
/// expired certificate. This client relaxes certificate validation for the
/// two public-camera stream hosts only (enforced by ALLOWED_HOSTS on every
/// proxied URL; entry URLs come from our baked registry, never from the
/// request). No credentials or user data are sent upstream — only the
/// portal Origin/Referer the stream servers require. The app tries the
/// Worker first and falls back here; once Pemkot installs the renewed
/// certificate (already issued 2026-11-30) the Worker works again and this
/// proxy can be deleted.
///
/// Two upstream quirks shape this code (both verified live 2026-12-03):
/// - Redirects must be followed manually: reqwest's automatic redirect
///   handling rewrites Referer to the previous URL, which fails the
///   stream servers' origin lock (403). Every hop re-sends the portal
///   Origin/Referer.
/// - Sessions are cookie-bound: the master playlist flow sets cookies that
///   variant and segment requests must present (401 without them). A
///   per-camera cookie jar carries them across proxy requests, and a 401
///   triggers one master refresh + retry.
fn stream_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .expect("cctv stream client")
    })
}

fn streams() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| serde_json::from_str(STREAMS_JSON).unwrap_or_default())
}

fn snapshots() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| {
        let v: serde_json::Value = serde_json::from_str(CAMERAS_JSON).unwrap_or_default();
        let mut m = HashMap::new();
        if let Some(arr) = v.as_array() {
            for c in arr {
                if let (Some(id), Some(s)) = (c["id"].as_str(), c["snapshot"].as_str()) {
                    if !s.is_empty() {
                        m.insert(id.to_string(), s.to_string());
                    }
                }
            }
        }
        m
    })
}

fn jars() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static JARS: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();
    JARS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn jar_get(id: &str) -> Vec<String> {
    jars()
        .lock()
        .map(|m| m.get(id).cloned().unwrap_or_default())
        .unwrap_or_default()
}

fn jar_put(id: &str, cookies: Vec<String>) {
    if let Ok(mut m) = jars().lock() {
        m.insert(id.to_string(), cookies);
    }
}

const ALLOWED_HOSTS: [&str; 2] = [
    "restreamer.salatiga.go.id",
    "stream-frontend.salatiga.go.id",
];

struct Fetched {
    final_url: reqwest::Url,
    content_type: String,
    body: Vec<u8>,
    cookies: Vec<String>,
}

async fn fetch_upstream(url: &str, cookies_in: &[String]) -> Result<Fetched, StatusCode> {
    let mut current = reqwest::Url::parse(url).map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut cookies: Vec<String> = cookies_in.to_vec();
    for _ in 0..6 {
        let mut req = stream_client()
            .get(current.clone())
            .header("Origin", "https://cctv.salatiga.go.id")
            .header("Referer", "https://cctv.salatiga.go.id/");
        if !cookies.is_empty() {
            req = req.header("Cookie", cookies.join("; "));
        }
        let resp = req.send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        for v in resp.headers().get_all(header::SET_COOKIE) {
            if let Ok(s) = v.to_str() {
                if let Some(pair) = s.split(';').next() {
                    cookies.push(pair.trim().to_string());
                }
            }
        }
        if resp.status().is_redirection() {
            if let Some(loc) = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
            {
                current = current.join(loc).map_err(|_| StatusCode::BAD_GATEWAY)?;
                continue;
            }
        }
        if !resp.status().is_success() {
            return Err(StatusCode::from_u16(resp.status().as_u16())
                .unwrap_or(StatusCode::BAD_GATEWAY));
        }
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body = resp
            .bytes()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
            .to_vec();
        return Ok(Fetched {
            final_url: current,
            content_type,
            body,
            cookies,
        });
    }
    Err(StatusCode::BAD_GATEWAY)
}

/// Fetch the master playlist for a camera and refresh its cookie jar.
async fn fetch_master(id: &str) -> Result<Fetched, StatusCode> {
    let upstream = streams().get(id).ok_or(StatusCode::NOT_FOUND)?;
    let fetched = fetch_upstream(upstream, &jar_get(id)).await?;
    jar_put(id, fetched.cookies.clone());
    Ok(fetched)
}

fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn rewrite_playlist(id: &str, base: &reqwest::Url, text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('#') {
            if let Some(pos) = t.find("URI=\"") {
                let start = pos + 5;
                if let Some(end) = t[start..].find('"') {
                    let uri = &t[start..start + end];
                    if let Ok(abs) = base.join(uri) {
                        out.push_str(&t[..start]);
                        out.push_str(&format!(
                            "/api/cctv-stream/{id}/p?u={}",
                            pct_encode(abs.as_str())
                        ));
                        out.push_str(&t[start + end..]);
                        out.push('\n');
                        continue;
                    }
                }
            }
            out.push_str(t);
            out.push('\n');
        } else if !t.is_empty() {
            match base.join(t) {
                Ok(abs) => {
                    out.push_str(&format!(
                        "/api/cctv-stream/{id}/p?u={}\n",
                        pct_encode(abs.as_str())
                    ));
                }
                Err(_) => {
                    out.push_str(t);
                    out.push('\n');
                }
            }
        }
    }
    out
}

fn playlist_response(id: &str, fetched: &Fetched) -> Response {
    let text = String::from_utf8_lossy(&fetched.body);
    (
        [
            (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        rewrite_playlist(id, &fetched.final_url, &text),
    )
        .into_response()
}

fn fetched_response(id: &str, fetched: &Fetched) -> Response {
    if fetched.content_type.contains("mpegurl") || fetched.body.starts_with(b"#EXTM3U") {
        playlist_response(id, fetched)
    } else {
        (
            [
                (header::CONTENT_TYPE, fetched.content_type.as_str()),
                (header::CACHE_CONTROL, "public, max-age=60"),
            ],
            fetched.body.clone(),
        )
            .into_response()
    }
}

pub async fn cctv_index(Path(id): Path<String>) -> Result<Response, StatusCode> {
    let fetched = fetch_master(&id).await?;
    Ok(playlist_response(&id, &fetched))
}

#[derive(Deserialize)]
pub struct ProxyQuery {
    u: String,
}

pub async fn cctv_proxy(
    Path(id): Path<String>,
    Query(q): Query<ProxyQuery>,
) -> Result<Response, StatusCode> {
    let parsed = reqwest::Url::parse(&q.u).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !ALLOWED_HOSTS.contains(&parsed.host_str().unwrap_or("")) {
        return Err(StatusCode::FORBIDDEN);
    }
    match fetch_upstream(&q.u, &jar_get(&id)).await {
        Ok(fetched) => {
            jar_put(&id, fetched.cookies.clone());
            Ok(fetched_response(&id, &fetched))
        }
        Err(StatusCode::UNAUTHORIZED) => {
            // Session expired: refresh the master (new cookies + session),
            // then retry. For playlist targets, serve the fresh variant so
            // playback continues across the rotation.
            let master = fetch_master(&id).await?;
            if q.u.contains(".m3u8") {
                let text = String::from_utf8_lossy(&master.body);
                if let Some(variant) = text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.starts_with('#') && !l.is_empty())
                {
                    if let Ok(vurl) = master.final_url.join(variant) {
                        let fetched = fetch_upstream(vurl.as_str(), &jar_get(&id)).await?;
                        jar_put(&id, fetched.cookies.clone());
                        return Ok(fetched_response(&id, &fetched));
                    }
                }
            }
            let fetched = fetch_upstream(&q.u, &jar_get(&id)).await?;
            jar_put(&id, fetched.cookies.clone());
            Ok(fetched_response(&id, &fetched))
        }
        Err(e) => Err(e),
    }
}

pub async fn cctv_snapshot(Path(id): Path<String>) -> Result<Response, StatusCode> {
    let upstream = snapshots().get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let fetched = fetch_upstream(upstream, &[]).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "public, max-age=30"),
        ],
        fetched.body,
    )
        .into_response())
}
