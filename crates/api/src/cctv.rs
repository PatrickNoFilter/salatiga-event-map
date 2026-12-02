use axum::{http::header, response::IntoResponse};

/// Public CCTV camera list (Pemkot Salatiga, via cctv.salatiga.go.id).
/// Static data baked in at build time; the live video itself is proxied by
/// the sem-cctv Cloudflare Worker so video bandwidth never touches this host.
const CAMERAS_JSON: &str = include_str!("cctv_cameras.json");

pub async fn list_cctv() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        CAMERAS_JSON,
    )
}
