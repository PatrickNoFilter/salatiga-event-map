use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDateTime, NaiveTime, TimeZone, Utc};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use shared::{Event, NewEvent};
use std::sync::Mutex;

/// API origins, in try order. In the browser we use the page's own origin so
/// the site works from any host (localhost, Tailscale IP, or a real domain)
/// with no rebuild. The env vars are only for non-browser builds (e.g. the
/// Android shell): EVENT_API_BASE_URL is the primary, and
/// EVENT_API_BASE_URL_FALLBACK is tried when the primary does not answer
/// (connection error or 5xx). A 4xx is a real answer and is never retried.
fn api_bases() -> Vec<String> {
    let mut bases: Vec<String> = Vec::new();
    // A build-time API URL wins when set (Android): in the Android WebView
    // the page origin is the asset-loader domain, not the live site.
    if let Some(v) = option_env!("EVENT_API_BASE_URL") {
        if !v.is_empty() {
            bases.push(v.to_string());
        }
    }
    if let Some(v) = option_env!("EVENT_API_BASE_URL_FALLBACK") {
        if !v.is_empty() && !bases.contains(&v.to_string()) {
            bases.push(v.to_string());
        }
    }
    if bases.is_empty() {
        #[cfg(target_arch = "wasm32")]
        {
            if let Some(win) = web_sys::window() {
                if let Ok(origin) = win.location().origin() {
                    if !origin.is_empty() {
                        bases.push(origin);
                    }
                }
            }
        }
    }
    if bases.is_empty() {
        bases.push("http://localhost:8080".to_string());
    }
    bases
}

fn api_base() -> String {
    api_bases().into_iter().next().unwrap()
}

/// The base that answered most recently. Tried first next time, so the app
/// sticks to the live host instead of re-probing a dead one on every call.
static LAST_GOOD_BASE: Mutex<Option<String>> = Mutex::new(None);

fn api_client() -> reqwest::Client {
    // Note: reqwest on wasm32 has no ClientBuilder::timeout, so there is no
    // per-attempt timeout here. Fallback still triggers on connection errors
    // and 5xx; a dead Altare answers 502 (after ~13-20s), which falls back.
    reqwest::Client::new()
}

fn ordered_bases() -> Vec<String> {
    let mut bases = api_bases();
    if let Ok(guard) = LAST_GOOD_BASE.lock() {
        if let Some(last) = guard.as_ref() {
            if let Some(pos) = bases.iter().position(|b| b == last) {
                let good = bases.remove(pos);
                bases.insert(0, good);
            }
        }
    }
    bases
}

fn remember_good_base(base: &str) {
    if let Ok(mut guard) = LAST_GOOD_BASE.lock() {
        *guard = Some(base.to_string());
    }
}

/// This build's version, from Cargo.toml. Shown in the header and compared
/// against the latest GitHub release for the in-app update check.
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.trim().trim_start_matches('v').split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u32 = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Ask GitHub for the latest release; if its tag is newer than this build
/// and it carries an .apk asset, return (version, download URL). Any
/// failure (offline, rate limit, no asset) is silent: no banner, no error.
async fn check_for_update() -> Option<(String, String)> {
    let resp = api_client()
        .get("https://api.github.com/repos/PatrickNoFilter/salatiga-event-map/releases/latest")
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "salatiga-event-map-app")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let data: serde_json::Value = resp.json().await.ok()?;
    let tag = data.get("tag_name")?.as_str()?;
    let latest = parse_version(tag)?;
    let current = parse_version(APP_VERSION)?;
    if latest <= current {
        return None;
    }
    let url = data
        .get("assets")?
        .as_array()?
        .iter()
        .filter_map(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
        .find(|u| u.ends_with(".apk"))?
        .to_string();
    Some((tag.trim_start_matches('v').to_string(), url))
}

/// One request, tried against each base in order. Falls back only on a
/// connection error or 5xx; a 2xx or 4xx is returned as-is. A 5xx means the
/// request never reached the API, so retrying a POST on the other host
/// cannot double-submit.
async fn api_send<F>(build: F) -> Result<reqwest::Response, String>
where
    F: Fn(reqwest::Client, String) -> reqwest::RequestBuilder,
{
    let mut last_err = String::from("no API base configured");
    for base in ordered_bases() {
        match build(api_client(), base.clone()).send().await {
            Ok(resp) => {
                if resp.status().is_success() || resp.status().is_client_error() {
                    remember_good_base(&base);
                    return Ok(resp);
                }
                last_err = format!("API returned {}", resp.status());
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(last_err)
}

const CITY_CENTER: [f64; 2] = [110.5076, -7.3307];
const WIB: i32 = 7 * 3600; // Asia/Jakarta, UTC+7, no DST

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
struct Bounds {
    west: f64,
    south: f64,
    east: f64,
    north: f64,
}

fn fmt_wib(dt: &DateTime<Utc>) -> String {
    let offset = FixedOffset::east_opt(WIB).unwrap();
    let local = dt.with_timezone(&offset);
    // Date-only events are stored at 00:00 (start) / 23:59 (end) — show just
    // the date, not a made-up time.
    if local.time() == NaiveTime::from_hms_opt(0, 0, 0).unwrap()
        || local.time() == NaiveTime::from_hms_opt(23, 59, 0).unwrap()
    {
        local.format("%a, %d %b %Y").to_string()
    } else {
        local.format("%a, %d %b %Y %H:%M").to_string()
    }
}

fn fmt_range(event: &Event) -> String {
    let offset = FixedOffset::east_opt(WIB).unwrap();
    let start = event.starts_at.with_timezone(&offset);
    let Some(end_utc) = event.ends_at else {
        return fmt_wib(&event.starts_at);
    };
    let end = end_utc.with_timezone(&offset);
    if end.date_naive() == start.date_naive() {
        return fmt_wib(&event.starts_at);
    }
    let date_only = |t: NaiveTime| {
        t == NaiveTime::from_hms_opt(0, 0, 0).unwrap()
            || t == NaiveTime::from_hms_opt(23, 59, 0).unwrap()
    };
    if date_only(start.time()) && date_only(end.time()) {
        if start.format("%Y").to_string() == end.format("%Y").to_string() {
            format!(
                "{} \u{2013} {}",
                start.format("%a, %d %b"),
                end.format("%a, %d %b %Y")
            )
        } else {
            format!(
                "{} \u{2013} {}",
                start.format("%a, %d %b %Y"),
                end.format("%a, %d %b %Y")
            )
        }
    } else {
        format!(
            "{} \u{2013} {}",
            fmt_wib(&event.starts_at),
            fmt_wib(&end_utc)
        )
    }
}

fn parse_local_datetime(value: &str) -> Option<DateTime<Utc>> {
    // <input type="datetime-local"> values are interpreted as city local time (WIB).
    let naive = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M").ok()?;
    let offset = FixedOffset::east_opt(WIB).unwrap();
    offset
        .from_local_datetime(&naive)
        .single()
        .map(|dt| dt.with_timezone(&Utc))
}

fn build_query(
    category: Option<String>,
    free_only: bool,
    preset: &str,
    bounds: Option<Bounds>,
) -> Vec<(String, String)> {
    let mut params: Vec<(String, String)> = Vec::new();
    if let Some(c) = category {
        params.push(("category".into(), c));
    }
    if free_only {
        params.push(("free_only".into(), "true".into()));
    }
    if let Some(b) = bounds {
        params.push(("west".into(), b.west.to_string()));
        params.push(("south".into(), b.south.to_string()));
        params.push(("east".into(), b.east.to_string()));
        params.push(("north".into(), b.north.to_string()));
    }

    let now = Utc::now();
    let wib = FixedOffset::east_opt(WIB).unwrap();
    let now_wib = now.with_timezone(&wib);
    let (from, to) = match preset {
        "today" => {
            let d = now_wib.date_naive();
            let start = wib.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).unwrap();
            let end = wib.from_local_datetime(&d.and_hms_opt(23, 59, 59).unwrap()).unwrap();
            (Some(start.with_timezone(&Utc)), Some(end.with_timezone(&Utc)))
        }
        "weekend" => {
            let weekday = now_wib.weekday().num_days_from_monday();
            let until_sat = (5 + 7 - weekday) % 7;
            let sat = now_wib.date_naive() + Duration::days(until_sat as i64);
            let sun = sat + Duration::days(1);
            let start = wib.from_local_datetime(&sat.and_hms_opt(0, 0, 0).unwrap()).unwrap();
            let end = wib.from_local_datetime(&sun.and_hms_opt(23, 59, 59).unwrap()).unwrap();
            (Some(start.with_timezone(&Utc)), Some(end.with_timezone(&Utc)))
        }
        _ => (None, None),
    };
    if let Some(f) = from {
        params.push(("from".into(), f.to_rfc3339()));
    }
    if let Some(t) = to {
        params.push(("to".into(), t.to_rfc3339()));
    }
    params
}

/// Cloudflare Worker that proxies the Pemkot CCTV HLS streams (the stream
/// servers only answer requests carrying the portal's Origin/Referer, which
/// a browser cannot fake). Video bandwidth rides Cloudflare, not Render.
/// Primary stream source; if it fails (e.g. Pemkot's TLS certificate
/// expired 2026-12-03), playback falls back to the API's own
/// /api/cctv-stream proxy on the API host.
const CCTV_WORKER_BASE: &str = "https://sem-cctv.salatigaeventmap.workers.dev";
const CCTV_PORTAL_URL: &str = "https://cctv.salatiga.go.id";

/// Deserialize an f64 that may arrive as a JSON number or a string
/// (the Pemkot portal publishes coordinates as strings, sometimes padded).
fn de_f64<'de, D>(d: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumOrStr {
        Num(f64),
        Str(String),
    }
    match NumOrStr::deserialize(d)? {
        NumOrStr::Num(n) => Ok(n),
        NumOrStr::Str(s) => s.trim().parse::<f64>().map_err(serde::de::Error::custom),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Camera {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    location: String,
    #[serde(deserialize_with = "de_f64", default)]
    lat: f64,
    #[serde(deserialize_with = "de_f64", default)]
    lng: f64,
    #[serde(default)]
    group: String,
    #[serde(default)]
    operator: String,
    #[serde(default)]
    snapshot: String,
    #[serde(default)]
    color: String,
}

async fn fetch_cctv() -> Result<Vec<Camera>, String> {
    let resp = api_send(|c, b| c.get(format!("{b}/api/cctv"))).await?;
    if !resp.status().is_success() {
        return Err(format!("API returned {}", resp.status()));
    }
    resp.json::<Vec<Camera>>().await.map_err(|e| e.to_string())
}

async fn fetch_events(params: Vec<(String, String)>) -> Result<Vec<Event>, String> {
    let resp = api_send(|c, b| c.get(format!("{b}/api/events")).query(&params)).await?;
    if !resp.status().is_success() {
        return Err(format!("API returned {}", resp.status()));
    }
    resp.json::<Vec<Event>>().await.map_err(|e| e.to_string())
}

async fn eval_script(script: String) {
    let _ = document::eval(&script).await;
}

fn main() {
    // On Android, Dioxus serves its own minimal built-in index.html, NOT
    // crates/app/index.html (that file is only used for the web build). So the
    // map CSS/JS links in index.html never load on Android: maplibregl and
    // EventMap stay MISSING and #map has no height (log 2026-11-26 10:00).
    // Inject those tags into the built-in index head via the mobile config.
    // On web this branch is not compiled; the web build uses index.html.
    #[cfg(target_os = "android")]
    {
        dioxus::LaunchBuilder::new()
            .with_cfg(dioxus::mobile::Config::new().with_custom_head(
                r#"<link href="/assets/maplibre-gl.css" rel="stylesheet" /><script src="/assets/maplibre-gl.js"></script><script src="/assets/hls.min.js"></script><link rel="stylesheet" href="/assets/style.css?v=21" /><script src="/assets/map.js"></script>"#.to_string(),
            ))
            .launch(App);
    }
    #[cfg(not(target_os = "android"))]
    {
        dioxus::launch(App);
    }
}

#[component]
fn App() -> Element {
    // Data + UI state
    let mut events = use_signal(Vec::<Event>::new);
    let mut selected_id = use_signal(|| None::<String>);
    let mut loading = use_signal(|| true);
    let mut api_error = use_signal(|| None::<String>);
    let mut free_only = use_signal(|| false);
    // Layer mode: "all" (events + CCTV, the default), "events" or "cctv".
    let mut mode = use_signal(|| "all".to_string());
    let mut query = use_signal(String::new);
    let mut font_scale = use_signal(|| 1.0f64);
    let mut font_loaded = use_signal(|| false);
    let mut preset = use_signal(|| "all".to_string());
    let mut bounds = use_signal(|| None::<Bounds>);
    let mut map_ready = use_signal(|| false);
    let mut show_submit = use_signal(|| false);
    let mut show_admin = use_signal(|| false);
    let mut picked = use_signal(|| None::<(f64, f64)>);
    let mut pick_mode = use_signal(|| false);
    let mut move_token = use_signal(|| 0u64);
    let mut toast = use_signal(|| None::<String>);
    let mut log_text = use_signal(String::new);
    let mut show_log = use_signal(|| false);
    // CCTV layer state
    let mut cameras = use_signal(Vec::<Camera>::new);
    let mut cctv_loaded = use_signal(|| false);
    let mut selected_cam = use_signal(|| None::<String>);
    let mut cctv_playing = use_signal(|| false);
    let mut cctv_paused = use_signal(|| false);
    let mut cctv_loading = use_signal(|| false);
    let mut cctv_error = use_signal(|| None::<String>);
    let mut cctv_nonce = use_signal(|| 0u64);
    // Self-update: (newer version, APK download URL) once GitHub answers.
    let mut update_info = use_signal(|| None::<(String, String)>);
    let mut update_dismissed = use_signal(|| false);
    // Mobile APK menu: all header buttons + chips live behind ☰.
    let mut show_menu = use_signal(|| false);

    // Count this open (web or app) for the admin visitor stats.
    use_effect(move || {
        spawn(async move {
            let source = if cfg!(target_os = "android") { "app" } else { "web" };
            let _ = api_send(|c, b| {
                c.post(format!("{b}/api/visit"))
                    .json(&serde_json::json!({ "source": source, "path": "/" }))
            })
            .await;
        });
    });

    // Android only: check GitHub for a newer release once at startup.
    // The web build is always current, so it never checks.
    use_effect(move || {
        if cfg!(target_os = "android") {
            spawn(async move {
                if let Some(info) = check_for_update().await {
                    update_info.set(Some(info));
                }
            });
        }
    });

    // Initialise the map after mount. Retry until map.js is available.
    use_effect(move || {
        spawn(async move {
            let apk = if cfg!(target_os = "android") { "document.documentElement.classList.add('apk');" } else { "" };
            let init = format!(
                r#"(function(){{ {apk} var fs = parseFloat(localStorage.getItem('sem_fs') || '1'); if (fs >= 0.8 && fs <= 1.4) document.documentElement.style.setProperty('--fs', fs); const go = () => {{ if (window.EventMap) window.EventMap.init("map", [{},{}], 12); else setTimeout(go, 60); }}; go(); }})();"#,
                CITY_CENTER[0], CITY_CENTER[1]
            );
            eval_script(init).await;
        });
    });

    // Listen for browser events coming from map.js and route them into signals.
    use_effect(move || {
        spawn(async move {
            let mut eval = document::eval(
                r#"
                window.addEventListener("map-ready", () => dioxus.send({kind:"ready"}));
                window.addEventListener("event-selected", (e) => dioxus.send({kind:"select", id:String(e.detail)}));
                window.addEventListener("map-moved", (e) => dioxus.send({kind:"moved", bounds:e.detail}));
                window.addEventListener("map-clicked", (e) => dioxus.send({kind:"clicked", point:e.detail}));
                window.addEventListener("cctv-selected", (e) => dioxus.send({kind:"cctv-select", id:String(e.detail)}));
                window.addEventListener("cctv-playing", () => dioxus.send({kind:"cctv-playing"}));
                window.addEventListener("cctv-paused", () => dioxus.send({kind:"cctv-paused"}));
                window.addEventListener("cctv-error", (e) => dioxus.send({kind:"cctv-error", message:String(e.detail || "Stream unavailable")}));
                dioxus.send({kind:"font", v:parseFloat(localStorage.getItem('sem_fs') || '1')});
                "#,
            );
            loop {
                let msg: serde_json::Value = match eval.recv().await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                match msg.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
                    "ready" => map_ready.set(true),
                    "select" => {
                        if let Some(id) = msg.get("id").and_then(|v| v.as_str()) {
                            selected_id.set(Some(id.to_string()));
                            selected_cam.set(None);
                            cctv_playing.set(false);
                            cctv_paused.set(false);
                            cctv_loading.set(false);
                            cctv_error.set(None);
                            spawn(async move {
                                eval_script("window.EventMap.stopCctv();".into()).await;
                            });
                        }
                    }
                    "cctv-select" => {
                        if let Some(id) = msg.get("id").and_then(|v| v.as_str()) {
                            selected_id.set(None);
                            selected_cam.set(Some(id.to_string()));
                            cctv_playing.set(false);
                            cctv_paused.set(false);
                            cctv_loading.set(false);
                            cctv_error.set(None);
                            cctv_nonce.set(Utc::now().timestamp() as u64);
                            spawn(async move {
                                eval_script("window.EventMap.stopCctv(); window.EventMap.scrollCctvCardTop();".into()).await;
                            });
                        }
                    }
                    "font" => {
                        if let Some(v) = msg.get("v").and_then(|v| v.as_f64()) {
                            if (0.8..=1.4).contains(&v) {
                                font_scale.set(v);
                            }
                        }
                        font_loaded.set(true);
                    }
                    "cctv-playing" => {
                        cctv_loading.set(false);
                        cctv_playing.set(true);
                        cctv_paused.set(false);
                        cctv_error.set(None);
                    }
                    "cctv-paused" => {
                        cctv_loading.set(false);
                        cctv_playing.set(false);
                        cctv_paused.set(true);
                    }
                    "cctv-error" => {
                        cctv_loading.set(false);
                        cctv_playing.set(false);
                        cctv_paused.set(false);
                        let m = msg.get("message").and_then(|v| v.as_str()).unwrap_or("Stream unavailable").to_string();
                        cctv_error.set(Some(m));
                    }
                    "clicked" => {
                        if *pick_mode.peek() {
                            if let (Some(lat), Some(lng)) = (
                                msg.get("point").and_then(|p| p.get("lat")).and_then(|v| v.as_f64()),
                                msg.get("point").and_then(|p| p.get("lng")).and_then(|v| v.as_f64()),
                            ) {
                                picked.set(Some((lat, lng)));
                            }
                        }
                    }
                    "moved" => {
                        if let (Some(w), Some(s), Some(e), Some(n)) = (
                            msg.get("bounds").and_then(|b| b.get("west")).and_then(|v| v.as_f64()),
                            msg.get("bounds").and_then(|b| b.get("south")).and_then(|v| v.as_f64()),
                            msg.get("bounds").and_then(|b| b.get("east")).and_then(|v| v.as_f64()),
                            msg.get("bounds").and_then(|b| b.get("north")).and_then(|v| v.as_f64()),
                        ) {
                            let token = {
                                let t = *move_token.peek() + 1;
                                move_token.set(t);
                                t
                            };
                            spawn(async move {
                                #[cfg(target_arch = "wasm32")]
                                gloo_timers::future::TimeoutFuture::new(300).await;
                                // Native targets are not a shipping platform for this app;
                                // skip the debounce delay there.
                                if *move_token.peek() == token {
                                    bounds.set(Some(Bounds { west: w, south: s, east: e, north: n }));
                                }
                            });
                        }
                    }
                    _ => {}
                }
            }
        });
    });

    // Refetch when filters or the viewport change.
    use_effect(move || {
        let free = free_only();
        let p = preset();
        let b = bounds();
        spawn(async move {
            loading.set(true);
            let params = build_query(None, free, &p, b);
            match fetch_events(params).await {
                Ok(mut list) => {
                    api_error.set(None);
                    // Maintenance notices always sort last, then by start time.
                    list.sort_by(|a, b| {
                        (a.category == "maintenance")
                            .cmp(&(b.category == "maintenance"))
                            .then(a.starts_at.cmp(&b.starts_at))
                    });
                    events.set(list);
                }
                Err(e) => api_error.set(Some(format!("Cannot load events: {e}"))),
            }
            loading.set(false);
        });
    });

    // Push the (search-filtered) events into MapLibre once the map is ready.
    use_effect(move || {
        let ready = map_ready();
        let q = query();
        let list: Vec<Event> = events().into_iter().filter(|e| event_matches(e, &q)).collect();
        if ready {
            spawn(async move {
                match serde_json::to_string(&list) {
                    Ok(json) => {
                        let script = format!("window.EventMap.setEvents({json});");
                        eval_script(script).await;
                    }
                    Err(_) => {}
                }
            });
        }
    });

    // Cameras load at startup: events and CCTV are both shown by default.
    use_effect(move || {
        spawn(async move {
            match fetch_cctv().await {
                Ok(list) => {
                    cameras.set(list);
                    cctv_loaded.set(true);
                }
                Err(e) => toast.set(Some(format!("Cannot load cameras: {e}"))),
            }
        });
    });

    // Push the (search-filtered) camera list into MapLibre.
    use_effect(move || {
        let ready = map_ready();
        let cams = cameras();
        let q = query();
        if ready && !cams.is_empty() {
            let shown: Vec<Camera> = cams.into_iter().filter(|c| cam_matches(c, &q)).collect();
            spawn(async move {
                if let Ok(json) = serde_json::to_string(&shown) {
                    eval_script(format!("window.EventMap.setCctv({json});")).await;
                }
            });
        }
    });

    // Layer visibility follows the mode: all / events only / cctv only.
    use_effect(move || {
        let m = mode();
        let ready = map_ready();
        if ready {
            let ev = m != "cctv";
            let cam = m != "events";
            spawn(async move {
                eval_script(format!("window.EventMap.setEventsVisible({ev}); window.EventMap.setCctvVisible({cam});")).await;
            });
        }
    });

    // Font size: apply the scale and persist it (after the stored value
    // has been read back, so the mount-time default cannot overwrite it).
    use_effect(move || {
        let fs = font_scale();
        if !font_loaded() {
            return;
        }
        spawn(async move {
            eval_script(format!("document.documentElement.style.setProperty('--fs', {fs}); localStorage.setItem('sem_fs', '{fs}');")).await;
        });
    });

    let selected_event = {
        let id = selected_id();
        events().into_iter().find(|e| Some(e.id.to_string()) == id)
    };
    let selected_camera = {
        let id = selected_cam();
        cameras().into_iter().find(|c| Some(c.id.clone()) == id)
    };

    let mut set_mode = move |m: String| {
        if m == "cctv" {
            selected_id.set(None);
        }
        if m == "events" {
            selected_cam.set(None);
            cctv_playing.set(false);
            cctv_loading.set(false);
            cctv_error.set(None);
            spawn(async move {
                eval_script("window.EventMap.stopCctv();".into()).await;
            });
        }
        mode.set(m);
    };

    let close_camera = move |_| {
        selected_cam.set(None);
        cctv_playing.set(false);
        cctv_paused.set(false);
        cctv_loading.set(false);
        cctv_error.set(None);
        spawn(async move {
            eval_script("window.EventMap.stopCctv();".into()).await;
        });
    };

    // Tap/click on the player toggles play/pause (map.js toggleCctv
    // starts the stream when idle, pauses when playing, resumes when paused).
    let toggle_camera = move |cam_id: String| {
        if !cctv_playing() {
            cctv_error.set(None);
            cctv_loading.set(true);
        }
        spawn(async move {
            let worker = format!("{CCTV_WORKER_BASE}/cctv/{cam_id}/index.m3u8");
            let proxy = format!("{}/api/cctv-stream/{cam_id}/index.m3u8", api_base());
            eval_script(format!(
                "window.EventMap.toggleCctv('cctv-video', ['{worker}', '{proxy}']);"
            ))
            .await;
        });
    };

    let on_pick = move |id: String| {
        let coords = events
            .peek()
            .iter()
            .find(|e| e.id.to_string() == id)
            .map(|e| (e.lat, e.lng));
        selected_id.set(Some(id));
        if let Some((lat, lng)) = coords {
            spawn(async move {
                eval_script(format!("window.EventMap.flyTo({lat},{lng},14);")).await;
            });
        }
    };
    let on_pick_cam = move |id: String| {
        let coords = cameras
            .peek()
            .iter()
            .find(|c| c.id == id)
            .map(|c| (c.lat, c.lng));
        selected_cam.set(Some(id));
        cctv_playing.set(false);
        cctv_paused.set(false);
        cctv_loading.set(false);
        cctv_error.set(None);
        cctv_nonce.set(Utc::now().timestamp() as u64);
        spawn(async move {
            eval_script("window.EventMap.scrollCctvCardTop();".into()).await;
        });
        if let Some((lat, lng)) = coords {
            spawn(async move {
                eval_script(format!("window.EventMap.flyTo({lat},{lng},16);")).await;
            });
        }
    };
    let mut open_submit = move |_| {
        picked.set(None);
        pick_mode.set(true);
        show_submit.set(true);
        spawn(async move { eval_script("window.EventMap.setPickMode(true);".into()).await; });
    };
    let close_submit = move |_| {
        show_submit.set(false);
        pick_mode.set(false);
        spawn(async move { eval_script("window.EventMap.setPickMode(false);".into()).await; });
    };

    // Gather the map diagnostic into log_text and show the log panel.
    // The panel has a Copy log button so the text can be pasted to chat.
    let mut collect_log = move |_| {
        log_text.set("Collecting map log…".into());
        show_log.set(true);
        spawn(async move {
            let mut eval = document::eval(
                r#"(function(){ var lines=[]; lines.push('url: '+location.href); lines.push('origin: '+location.origin); lines.push('maplibregl: '+(typeof maplibregl==='undefined'?'MISSING':'ok')); lines.push('EventMap: '+(typeof window.EventMap==='undefined'?'MISSING':'ok')); var m=document.getElementById('map'); if(!m){lines.push('#map: NO ELEMENT');} else { var r=m.getBoundingClientRect(); var cs=getComputedStyle(m); lines.push('#map: h='+Math.round(r.height)+'px w='+Math.round(r.width)+'px offsetH='+m.offsetHeight+' cssH='+cs.height+' cssMinH='+cs.minHeight); } lines.push('EventMap.map: '+(window.EventMap&&window.EventMap.map?'created':'null')); var c=m?m.querySelector('canvas'):null; lines.push('canvas: '+(c?('yes '+c.width+'x'+c.height):'none')); lines.push('mapLoaded: '+(window.EventMap&&window.EventMap.map&&window.EventMap.map.loaded?window.EventMap.map.loaded():'n/a')); lines.push('err: '+(window.__mapErr||'none')); lines.push('events: '+document.querySelectorAll('.list-item').length); lines.push('Hls: '+(typeof Hls==='undefined'?'MISSING':'ok')); lines.push('cctv source: '+(window.EventMap&&window.EventMap.map&&window.EventMap.map.getSource('cctv')?'yes':'no')); dioxus.send(lines.join('\n')); })();"#,
            );
            if let Ok(v) = eval.recv::<serde_json::Value>().await {
                if let Some(s) = v.as_str() {
                    log_text.set(s.to_string());
                }
            }
        });
    };

    rsx! {
        div { id: "map" }

        if show_menu() {
            div { class: "menu-backdrop", onclick: move |_| show_menu.set(false) }
        }

        div { class: "topbar",
            div { class: "row",
                div { class: "brand", "Salatiga Event Map", span { class: "sub", " — Discover what's on in the city" }, span { class: "ver", " v{APP_VERSION}" } }
                div { class: "spacer" }
                button { class: "icon-btn menu-btn", title: "Menu", onclick: move |_| show_menu.set(!show_menu()), "☰" }
            }
            div { class: if show_menu() { "menu-wrap open" } else { "menu-wrap" },
            div { class: "row menu-buttons",
                button { class: "icon-btn", title: "Smaller text", onclick: move |_| font_scale.set((font_scale() - 0.1).max(0.8)), "A−" }
                button { class: "icon-btn", title: "Bigger text", onclick: move |_| font_scale.set((font_scale() + 0.1).min(1.4)), "A+" }
                button { class: "icon-btn", title: "Submit an event", onclick: move |e| { show_menu.set(false); open_submit(e); }, "+" }
                button { class: "icon-btn", title: "Admin", onclick: move |_| { show_menu.set(false); show_admin.set(true); }, "⚙" }
                button { class: "icon-btn", title: "My location", onclick: move |_| {
                    show_menu.set(false);
                    spawn(async move {
                        eval_script("window.EventMap.showUserLocation();".into()).await;
                    });
                }, "◎" }
                button { class: "icon-btn", title: "Map log", onclick: move |e| { show_menu.set(false); collect_log(e); }, "Log" }
            }
            div { class: "chips",
                button { class: chip_class(mode() == "all"), onclick: move |_| set_mode("all".into()), "All" }
                button { class: chip_class(mode() == "events"), onclick: move |_| set_mode("events".into()), "Events" }
                button { class: if mode() == "cctv" { "chip cctv active" } else { "chip cctv" }, onclick: move |_| set_mode("cctv".into()), "📹 CCTV" }
                button { class: chip_class(preset() == "today"), onclick: move |_| preset.set(if preset() == "today" { "all".into() } else { "today".into() }), "Today" }
                button { class: chip_class(preset() == "weekend"), onclick: move |_| preset.set(if preset() == "weekend" { "all".into() } else { "weekend".into() }), "This weekend" }
                button { class: chip_class(free_only()), onclick: move |_| free_only.set(!free_only()), "Free" }
            }
            }
            div { class: "search-row",
                input {
                    class: "search",
                    r#type: "search",
                    placeholder: "Search events, cameras, streets…",
                    value: "{query}",
                    oninput: move |e| query.set(e.value()),
                }
                if !query().is_empty() {
                    button { class: "search-clear", title: "Clear search", onclick: move |_| query.set(String::new()), "×" }
                }
            }
        }

        if !update_dismissed() {
            if let Some((ver, url)) = update_info() {
                div { class: "update-banner",
                    span { "Update v{ver} available" }
                    button { class: "update-btn", onclick: move |_| {
                        let url = url.clone();
                        spawn(async move {
                            // Hand the APK to the system browser/downloader;
                            // Android then offers to install it.
                            eval_script(format!("window.open('{url}', '_blank');")).await;
                        });
                    }, "Update now" }
                    button { class: "update-later", onclick: move |_| update_dismissed.set(true), "Later" }
                }
            }
        }

        if mode() != "cctv" && loading() && events().is_empty() {
            div { class: "state-box", "Loading events…" }
        }
        if mode() != "cctv" && !loading() && events().is_empty() && api_error().is_none() {
            div { class: "state-box", "No events here. Try zooming out." }
        }
        if let Some(err) = api_error() {
            div { class: "state-box", "{err}" }
        }
        if let Some(msg) = toast() {
            div { class: "state-box", "{msg}" }
        }

        if mode() == "cctv" {
            CctvList { cameras: cameras().into_iter().filter(|c| cam_matches(c, &query())).collect(), on_pick: on_pick_cam }
        } else if mode() == "events" {
            EventList { events: events().into_iter().filter(|e| event_matches(e, &query())).collect(), on_pick }
        } else {
            div { class: "sidebar",
                h2 { "Events ({events().iter().filter(|e| event_matches(e, &query())).count()})" }
                div { class: "list",
                    for ev in events().into_iter().filter(|e| event_matches(e, &query())) {
                        EventRow { event: ev, on_pick }
                    }
                    h2 { class: "sub", "Cameras ({cameras().iter().filter(|c| cam_matches(c, &query())).count()})" }
                    for cam in sorted_cameras(cameras().into_iter().filter(|c| cam_matches(c, &query())).collect()) {
                        CctvRow { camera: cam, on_pick: on_pick_cam }
                    }
                }
            }
        }

        if let Some(ev) = selected_event {
            DetailCard { event: ev, onclose: move |_| selected_id.set(None) }
        }

        if let Some(cam) = selected_camera {
            CctvCard {
                camera: cam,
                playing: cctv_playing(),
                paused: cctv_paused(),
                loading: cctv_loading(),
                error: cctv_error(),
                nonce: cctv_nonce(),
                onclose: close_camera,
                ontoggle: toggle_camera,
            }
        }

        if show_submit() {
            SubmitPanel {
                picked: picked(),
                onclose: close_submit,
                submitted: move |msg: String| {
                    show_submit.set(false);
                    pick_mode.set(false);
                    toast.set(Some(msg));
                    spawn(async move {
                        eval_script("window.EventMap.setPickMode(false);".into()).await;
                    });
                },
            }
        }

        if show_admin() {
            AdminPanel { onclose: move |_| show_admin.set(false) }
        }

        if show_log() {
            div { class: "panel", onclick: move |_| show_log.set(false),
                div { class: "panel-inner", onclick: move |e| e.stop_propagation(),
                    div { style: "display:flex; justify-content:space-between; align-items:center;",
                        h2 { "Map log" }
                        button { class: "close", onclick: move |_| show_log.set(false), "×" }
                    }
                    pre { style: "white-space:pre-wrap; word-break:break-word; font:12px monospace; background:#111; color:#0f0; padding:10px; border-radius:8px; max-height:50vh; overflow:auto;", "{log_text()}" }
                    div { class: "actions",
                        button {
                            class: "btn primary",
                            onclick: move |_| {
                                let text = log_text();
                                spawn(async move {
                                    if let Ok(json) = serde_json::to_string(&text) {
                                        eval_script(format!("(function(t){{ if(navigator.clipboard&&navigator.clipboard.writeText){{ navigator.clipboard.writeText(t).catch(function(){{ var ta=document.createElement('textarea'); ta.value=t; document.body.appendChild(ta); ta.select(); try{{document.execCommand('copy');}}catch(e){{}} document.body.removeChild(ta); }}); }} else {{ var ta=document.createElement('textarea'); ta.value=t; document.body.appendChild(ta); ta.select(); try{{document.execCommand('copy');}}catch(e){{}} document.body.removeChild(ta); }} }})({json});")).await;
                                    }
                                });
                                toast.set(Some("Log copied to clipboard.".into()));
                            },
                            "Copy log"
                        }
                        button { class: "btn", onclick: collect_log, "Refresh" }
                        button { class: "btn", onclick: move |_| show_log.set(false), "Close" }
                    }
                }
            }
        }
    }
}

/// Search match: every word of the query must appear in the event's
/// title, venue, address (street names), organizer or tags.
fn event_matches(e: &Event, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!("{} {} {} {} {}", e.title, e.venue_name, e.address, e.organizer, e.tags.join(" ")).to_lowercase();
    q.split_whitespace().all(|w| hay.contains(w))
}

/// Search match for cameras: name, location (street), group, operator.
fn cam_matches(c: &Camera, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!("{} {} {} {}", c.name, c.location, c.group, c.operator).to_lowercase();
    q.split_whitespace().all(|w| hay.contains(w))
}

/// Camera order: Jl. Diponegoro (yellow), ATCS (blue), Kompleks Sukowati
/// (green), then any other group in first-appearance order; then by name.
fn sorted_cameras(cameras: Vec<Camera>) -> Vec<Camera> {
    let mut groups: Vec<String> = ["Jl. Diponegoro", "ATCS", "Kompleks Sukowati"]
        .iter()
        .map(|g| g.to_string())
        .collect();
    for c in &cameras {
        if !groups.contains(&c.group) {
            groups.push(c.group.clone());
        }
    }
    let mut sorted = cameras;
    sorted.sort_by(|a, b| {
        let ga = groups.iter().position(|g| g == &a.group).unwrap_or(usize::MAX);
        let gb = groups.iter().position(|g| g == &b.group).unwrap_or(usize::MAX);
        ga.cmp(&gb).then_with(|| a.name.cmp(&b.name))
    });
    sorted
}

fn chip_class(active: bool) -> String {
    if active { "chip active".to_string() } else { "chip".to_string() }
}

#[component]
fn EventList(events: Vec<Event>, on_pick: EventHandler<String>) -> Element {
    rsx! {
        div { class: "sidebar",
            h2 { "Events ({events.len()})" }
            div { class: "list",
                for ev in events.iter() {
                    EventRow { event: ev.clone(), on_pick }
                }
            }
        }
    }
}

#[component]
fn EventRow(event: Event, on_pick: EventHandler<String>) -> Element {
    let event_id = event.id.to_string();
    rsx! {
        button {
            key: "{event.id}",
            class: "list-item",
            onclick: move |_| on_pick.call(event_id.clone()),
            div { class: "t", "{event.title}" }
            div { class: "m", "{fmt_range(&event)} · {event.venue_name}" }
        }
    }
}

#[component]
fn CctvList(cameras: Vec<Camera>, on_pick: EventHandler<String>) -> Element {
    let sorted = sorted_cameras(cameras);
    rsx! {
        div { class: "sidebar",
            h2 { "Cameras ({sorted.len()})" }
            div { class: "list",
                for cam in sorted.iter() {
                    CctvRow { camera: cam.clone(), on_pick }
                }
            }
        }
    }
}

#[component]
fn CctvRow(camera: Camera, on_pick: EventHandler<String>) -> Element {
    let cam_id = camera.id.clone();
    rsx! {
        button {
            key: "{camera.id}",
            class: "list-item",
            onclick: move |_| on_pick.call(cam_id.clone()),
            div { class: "t", "📹 {camera.name}" }
            div { class: "m",
                span { class: "badge", style: "background:{camera.color};", "{camera.group}" }
                " · {camera.location} · {camera.operator}"
            }
        }
    }
}

#[component]
fn DetailCard(event: Event, onclose: EventHandler<()>) -> Element {
    let id = event.id.to_string();
    let share_base = option_env!("PUBLIC_WEB_URL").filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(api_base);
    let share_url = format!("{share_base}/#event-{id}");
    rsx! {
        div { class: "card",
            div { style: "display:flex; justify-content:flex-end;",
                button { class: "close", title: "Close", onclick: move |_| onclose.call(()), "×" }
            }
            if let Some(url) = &event.image_url {
                img { src: "{url}", alt: "{event.title}" }
            }
            h1 { "{event.title}" }
            div { class: "meta", "🕒 {fmt_wib(&event.starts_at)}" }
            if let Some(end) = event.ends_at {
                div { class: "meta", "Until {fmt_wib(&end)}" }
            }
            div { class: "meta", "📍 {event.venue_name} — {event.address}" }
            div { class: "meta", "🎟 {event.price_text}" }
            div { class: "meta", "👤 {event.organizer} · {event.contact}" }
            div { class: "desc", "{event.description}" }
            div { class: "tags",
                for tag in event.tags.iter() {
                    span { class: "tag", "#{tag}" }
                }
            }
            div { class: "actions",
                a {
                    class: "btn primary",
                    href: "https://www.google.com/maps/dir/?api=1&destination={event.lat},{event.lng}",
                    target: "_blank",
                    "Directions"
                }
                if let Some(url) = &event.ticket_url {
                    a { class: "btn", href: "{url}", target: "_blank", "Tickets" }
                }
                button {
                    class: "btn",
                    onclick: move |_| {
                        let url = share_url.clone();
                        spawn(async move {
                            eval_script(format!("navigator.clipboard.writeText('{url}');")).await;
                        });
                    },
                    "Share"
                }
            }
        }
    }
}

#[component]
fn CctvCard(
    camera: Camera,
    playing: bool,
    paused: bool,
    loading: bool,
    error: Option<String>,
    nonce: u64,
    onclose: EventHandler<()>,
    ontoggle: EventHandler<String>,
) -> Element {
    let cam_id = camera.id.clone();
    // Snapshot: direct from the portal first; if that fails (expired TLS
    // cert), fall back to the API proxy snapshot for this camera.
    let mut snap_fb_for = use_signal(String::new);
    let snap_url = if snap_fb_for() == camera.id {
        format!(
            "{}/api/cctv-stream/{}/snapshot.jpg?v={}",
            api_base(),
            camera.id,
            nonce
        )
    } else {
        format!("{}?v={}", camera.snapshot, nonce)
    };
    rsx! {
        div { class: "card cctv", key: "{camera.id}",
            // Player only: tap/click toggles play/pause. The snapshot shows
            // until the stream starts; a play badge marks the tappable state.
            div { class: "cctv-player", title: "Tap to play / pause", onclick: move |_| ontoggle.call(cam_id.clone()),
                video {
                    id: "cctv-video",
                    class: if playing || loading || paused { "cctv-video" } else { "cctv-video hidden" },
                    muted: true,
                }
                if !playing && !loading && !paused && !camera.snapshot.is_empty() {
                    img {
                        src: "{snap_url}",
                        alt: "{camera.name}",
                        onerror: {
                            let cid = camera.id.clone();
                            move |_| snap_fb_for.set(cid.clone())
                        },
                    }
                }
                if !playing {
                    div { class: "cctv-play-overlay", span { "▶" } }
                }
                button {
                    class: "close cctv-close",
                    title: "Close",
                    onclick: move |e| { e.stop_propagation(); onclose.call(()); },
                    "×"
                }
            }
            // Place information under the player.
            div { class: "cctv-info",
                span { class: "badge", style: "background:{camera.color};", "📹 {camera.group}" }
                h1 { "{camera.name}" }
                div { class: "meta", "📍 {camera.location}" }
                div { class: "meta", "👤 {camera.operator}" }
                if loading {
                    div { class: "meta", "Connecting to live stream…" }
                }
                if let Some(err) = error {
                    div { class: "cctv-error", "{err}" }
                }
                div { class: "actions",
                    a { class: "btn", href: "{CCTV_PORTAL_URL}", target: "_blank", "Official portal" }
                    a {
                        class: "btn",
                        href: "https://www.google.com/maps/dir/?api=1&destination={camera.lat},{camera.lng}",
                        target: "_blank",
                        "Directions"
                    }
                }
                div { class: "cctv-attr", "CCTV Pemkot Salatiga — Dishub / Diskominfo Kota Salatiga" }
            }
        }
    }
}

#[component]
fn SubmitPanel(
    picked: Option<(f64, f64)>,
    onclose: EventHandler<()>,
    submitted: EventHandler<String>,
) -> Element {
    let mut title = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut category = use_signal(|| "community".to_string());
    let mut starts = use_signal(String::new);
    let mut ends = use_signal(String::new);
    let mut venue = use_signal(String::new);
    let mut address = use_signal(String::new);
    let mut price = use_signal(|| "Free".to_string());
    let mut is_free = use_signal(|| true);
    let mut organizer = use_signal(String::new);
    let mut contact = use_signal(String::new);
    let mut ticket = use_signal(String::new);
    let mut tags = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut sending = use_signal(|| false);

    let (lat, lng) = picked.unwrap_or((CITY_CENTER[1], CITY_CENTER[0]));

    let submit = move |_| {
        let starts_at = match parse_local_datetime(&starts()) {
            Some(dt) => dt,
            None => {
                error.set(Some("Please enter a valid start date/time.".into()));
                return;
            }
        };
        let ends_at = if ends().trim().is_empty() {
            None
        } else {
            parse_local_datetime(&ends())
        };
        let payload = NewEvent {
            title: title(),
            description: description(),
            category: category(),
            starts_at,
            ends_at,
            venue_name: venue(),
            address: address(),
            lat,
            lng,
            price_text: price(),
            is_free: is_free(),
            organizer: organizer(),
            contact: contact(),
            ticket_url: if ticket().trim().is_empty() { None } else { Some(ticket()) },
            tags: tags()
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(10)
                .collect(),
        };
        spawn(async move {
            sending.set(true);
            let result = api_send(|c, b| c.post(format!("{b}/api/events")).json(&payload)).await;
            sending.set(false);
            match result {
                Ok(resp) if resp.status().is_success() => {
                    submitted.call("Submitted! It will appear on the map after approval.".into());
                }
                Ok(resp) => error.set(Some(format!("Server rejected the event ({})", resp.status()))),
                Err(e) => error.set(Some(e.to_string())),
            }
        });
    };

    rsx! {
        div { class: "panel", onclick: move |_| onclose.call(()),
            div { class: "panel-inner", onclick: move |e| e.stop_propagation(),
                div { style: "display:flex; justify-content:space-between; align-items:center;",
                    h2 { "Submit an event" }
                    button { class: "close", onclick: move |_| onclose.call(()), "×" }
                }
                p { class: "hint", "Tap the map to choose the location (lat {lat:.5}, lng {lng:.5})." }
                div { class: "form-grid",
                    div { class: "field full",
                        label { "Title" }
                        input { r#type: "text", value: "{title}", oninput: move |e| title.set(e.value()) }
                    }
                    div { class: "field full",
                        label { "Description" }
                        textarea { value: "{description}", oninput: move |e| description.set(e.value()) }
                    }
                    div { class: "field",
                        label { "Category" }
                        select { value: "{category}", onchange: move |e| category.set(e.value()),
                            option { value: "music", "music" }
                            option { value: "food", "food" }
                            option { value: "arts", "arts" }
                            option { value: "community", "community" }
                        }
                    }
                    div { class: "field",
                        label { "Price" }
                        input { r#type: "text", value: "{price}", oninput: move |e| price.set(e.value()) }
                    }
                    div { class: "field",
                        label { "Starts (WIB)" }
                        input { r#type: "datetime-local", value: "{starts}", oninput: move |e| starts.set(e.value()) }
                    }
                    div { class: "field",
                        label { "Ends (WIB)" }
                        input { r#type: "datetime-local", value: "{ends}", oninput: move |e| ends.set(e.value()) }
                    }
                    div { class: "field full",
                        label { "Venue" }
                        input { r#type: "text", value: "{venue}", oninput: move |e| venue.set(e.value()) }
                    }
                    div { class: "field full",
                        label { "Address" }
                        input { r#type: "text", value: "{address}", oninput: move |e| address.set(e.value()) }
                    }
                    div { class: "field",
                        label { "Organizer" }
                        input { r#type: "text", value: "{organizer}", oninput: move |e| organizer.set(e.value()) }
                    }
                    div { class: "field",
                        label { "Contact" }
                        input { r#type: "text", value: "{contact}", oninput: move |e| contact.set(e.value()) }
                    }
                    div { class: "field full",
                        label { "Ticket URL (https://)" }
                        input { r#type: "url", value: "{ticket}", oninput: move |e| ticket.set(e.value()) }
                    }
                    div { class: "field full",
                        label { "Tags (comma separated)" }
                        input { r#type: "text", value: "{tags}", oninput: move |e| tags.set(e.value()) }
                    }
                    div { class: "field",
                        label { "Free entry" }
                        input { r#type: "checkbox", checked: is_free(), onchange: move |e| is_free.set(e.checked()) }
                    }
                }
                if let Some(err) = error() {
                    div { class: "error", "{err}" }
                }
                div { class: "actions",
                    button { class: "btn primary", disabled: sending(), onclick: submit,
                        if sending() { "Sending…" } else { "Submit for approval" }
                    }
                    button { class: "btn", onclick: move |_| onclose.call(()), "Cancel" }
                }
            }
        }
    }
}

#[derive(Deserialize, Clone, Default)]
struct StatsWindow {
    visits: i64,
    people: i64,
    #[allow(dead_code)]
    raw: i64,
}

#[derive(Deserialize, Clone, Default)]
struct StatsWindows {
    today: StatsWindow,
    days7: StatsWindow,
    days30: StatsWindow,
    all: StatsWindow,
}

#[derive(Deserialize, Clone)]
struct SourceStat {
    source: String,
    visits: i64,
    people: i64,
}

#[derive(Deserialize, Clone)]
struct DayStat {
    date: String,
    visits: i64,
    people: i64,
}

#[derive(Deserialize, Clone)]
struct PathStat {
    path: String,
    visits: i64,
}

#[derive(Deserialize, Clone)]
struct RecentVisit {
    time: String,
    ip: String,
    source: String,
    path: String,
    ua: String,
}

#[derive(Deserialize, Clone, Default)]
struct Stats {
    windows: StatsWindows,
    by_source: Vec<SourceStat>,
    daily: Vec<DayStat>,
    #[allow(dead_code)]
    top_paths: Vec<PathStat>,
    recent: Vec<RecentVisit>,
}

#[component]
fn AdminPanel(onclose: EventHandler<()>) -> Element {
    let mut token = use_signal(String::new);
    let mut list = use_signal(Vec::<Event>::new);
    let mut stats = use_signal(|| None::<Stats>);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);

    let load = move |_| {
        let t = token();
        spawn(async move {
            busy.set(true);
            let resp = api_send(|c, b| {
                c.get(format!("{b}/api/admin/events"))
                    .query(&[("status", "pending")])
                    .bearer_auth(&t)
            })
            .await;
            busy.set(false);
            match resp {
                Ok(r) if r.status().is_success() => {
                    match r.json::<Vec<Event>>().await {
                        Ok(items) => { list.set(items); error.set(None); }
                        Err(e) => error.set(Some(e.to_string())),
                    }
                }
                Ok(r) => error.set(Some(format!("Unauthorized or server error ({})", r.status()))),
                Err(e) => error.set(Some(e.to_string())),
            }
        });
    };

    let load_stats = move |_| {
        let t = token();
        spawn(async move {
            busy.set(true);
            let resp = api_send(|c, b| {
                c.get(format!("{b}/api/admin/stats")).bearer_auth(&t)
            })
            .await;
            busy.set(false);
            match resp {
                Ok(r) if r.status().is_success() => {
                    match r.json::<Stats>().await {
                        Ok(s) => { stats.set(Some(s)); error.set(None); }
                        Err(e) => error.set(Some(e.to_string())),
                    }
                }
                Ok(r) => error.set(Some(format!("Unauthorized or server error ({})", r.status()))),
                Err(e) => error.set(Some(e.to_string())),
            }
        });
    };

    let decide = move |(id, action): (String, String)| {
        let t = token();
        spawn(async move {
            let resp = api_send(|c, b| {
                c.post(format!("{b}/api/admin/events/{id}/{action}"))
                    .bearer_auth(&t)
            })
            .await;
            match resp {
                Ok(r) if r.status().is_success() => {
                    list.set(list().into_iter().filter(|e| e.id.to_string() != id).collect());
                }
                Ok(r) => error.set(Some(format!("Action failed ({})", r.status()))),
                Err(e) => error.set(Some(e.to_string())),
            }
        });
    };

    rsx! {
        div { class: "panel", onclick: move |_| onclose.call(()),
            div { class: "panel-inner", onclick: move |e| e.stop_propagation(),
                div { style: "display:flex; justify-content:space-between; align-items:center;",
                    h2 { "Admin — pending events" }
                    button { class: "close", onclick: move |_| onclose.call(()), "×" }
                }
                p { class: "hint", "Token is kept in memory only and never stored." }
                div { class: "form-grid",
                    div { class: "field full",
                        label { "Admin token" }
                        input { r#type: "password", value: "{token}", oninput: move |e| token.set(e.value()) }
                    }
                }
                div { class: "actions",
                    button { class: "btn primary", onclick: load, disabled: busy(), "Load pending" }
                    button { class: "btn", onclick: load_stats, disabled: busy(), "Load visitor stats" }
                }
                if let Some(err) = error() {
                    div { class: "error", "{err}" }
                }
                for ev in list().iter() {
                    AdminRow { event: ev.clone(), decide }
                }
                if let Some(s) = stats() {
                    div { class: "admin-stats",
                        h3 { "Visitors" }
                        p { class: "m", "Today: {s.windows.today.visits} visits · {s.windows.today.people} unique IPs" }
                        p { class: "m", "7 days: {s.windows.days7.visits} visits · {s.windows.days7.people} unique IPs" }
                        p { class: "m", "30 days: {s.windows.days30.visits} visits · {s.windows.days30.people} unique IPs" }
                        p { class: "m", "All time: {s.windows.all.visits} visits · {s.windows.all.people} unique IPs" }
                        for src in s.by_source.iter() {
                            p { class: "m", "{src.source}: {src.visits} visits · {src.people} unique IPs (30 days)" }
                        }
                        h3 { "Daily (last 14 days)" }
                        for d in s.daily.iter().take(14) {
                            p { class: "m", "{d.date}: {d.visits} visits · {d.people} unique IPs" }
                        }
                        h3 { "Recent visitors" }
                        for v in s.recent.iter() {
                            div { class: "admin-row",
                                div { class: "t", "{v.ip} · {v.source}" }
                                div { class: "m", "{v.time} WIB · {v.path}" }
                                div { class: "m", "{v.ua}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn AdminRow(event: Event, decide: EventHandler<(String, String)>) -> Element {
    let approve_id = event.id.to_string();
    let reject_id = event.id.to_string();
    rsx! {
        div { class: "admin-row",
            div { class: "t", "{event.title}" }
            div { class: "m", "{fmt_range(&event)} · {event.venue_name}" }
            div { class: "actions",
                button {
                    class: "btn primary",
                    onclick: move |_| decide.call((approve_id.clone(), "approve".to_string())),
                    "Approve"
                }
                button {
                    class: "btn",
                    onclick: move |_| decide.call((reject_id.clone(), "reject".to_string())),
                    "Reject"
                }
            }
        }
    }
}
