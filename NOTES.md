# Event Map Notes
Stack: Rust workspace (shared, api, app). Dioxus (web + Android), Axum, sqlx, Postgres+PostGIS, MapLibre GL JS, hls.js (CCTV).
City: Salatiga, Jawa Tengah, Indonesia (Kota Salatiga + Kabupaten Semarang) | Map center: [110.5076, -7.3307] | Tiles: OpenStreetMap raster
Versions: Rust 1.96 (Render builder; dioxus-cli deps need it), Dioxus 0.7.10, Axum 0.8, sqlx 0.8, MapLibre GL JS 4.7.1, hls.js 1.5.13 (bundled in public/assets)
Current release: **v0.4.0** (Android versionCode 7) — GitHub Release with APK; website auto-deploys from `main`.

## Done
- [x] M1 database (PostGIS + seed events; migration 0003 adds the `archived` status)
- [x] M2 API (GET /api/events with filters, GET /api/events/{id}, POST submit, admin approve/reject/cancel, GET /api/cctv)
- [x] M3 web map + dots (MapLibre, clustering, category colors for 14 categories)
- [x] M4 detail card + filters (Today/weekend/category/Free + map-area, responsive)
- [x] M5 submit + admin (validation, rate limit, bearer token, constant-time compare)
- [x] M6 Android (release APK pipeline, custom icon, My location, Map log diagnostics)
- [x] M7 polish (loading/empty/error states, WIB times, escaping via Dioxus, a11y focus)
- [x] M8 deploy (Render primary + Altare fallback, Neon DB, CI on push)
- [x] Auto-archive: events archive at 00:00 WIB the day after their last day (never deleted)
- [x] Two-source Android API fallback (Render first, Altare second; 5xx/connection-error only)
- [x] CCTV layer: 36 Pemkot cameras, clustered pins, camera list, in-app HLS live video via Cloudflare Worker proxy
- [x] Events / Camera layer buttons (independent toggles; Camera on switches the list to cameras)

## Build status
- `cargo build -p api` OK; `dx build --platform web --release` OK; Android release APK builds (see README)
- API smoke tests pass (`crates/api/tests/smoke.sh`)
- Live: https://salatiga-event-map.onrender.com (Render free tier; sleeps after 15 min idle, ~1 min wake)

## Decisions
- Categories: free-form string; 14 have badge/dot colors (music, food, arts, community, maintenance, expo, comedy, competition, culture, party, sport, workshop, information, other), fallback gray `#444`. A category with no color rule once rendered white-on-white — the `.badge` default background now prevents that.
- Coordinates: Salatiga city center ~ lat -7.3307, lng 110.5076 (decimal degrees, WGS84); schema columns are `lat`/`lng`
- Status flow: pending -> approved (visible) or rejected / cancelled; approved -> archived automatically after the last day
- No edit endpoint: corrections go cancel + re-post + approve
- Database: Neon direct host only (strip `-pooler`, keep `sslmode=require`); the API does not run migrations on startup
- Admin token read from ADMIN_TOKEN env var; kept in browser memory only; never in git
- CCTV: camera list is baked into the API (`crates/api/src/cctv_cameras.json`, served by `GET /api/cctv`); streams are origin-locked to cctv.salatiga.go.id, so a Cloudflare Worker proxies HLS with portal headers (host allowlist, no open proxy). The portal publishes lat/lng as strings — the baked list stores numbers, and the app's decoder accepts either. Portal LIVE/OFFLINE badges are unreliable and are not copied.
- Android: Dioxus serves its own index.html, so head assets are injected via `with_custom_head`; web bundle is copied flattened into the APK assets; `MainActivity` needs the AppCompat theme; dx emits versionCode 1 (patch the staged gradle file). reqwest on wasm32 has no per-attempt timeout — fallback triggers on errors/5xx.
- Tiles use tile.openstreetmap.org with attribution shown. For heavier traffic, self-host Protomaps .pmtiles or use MapTiler with a key.

## Current problem
- Altare sandbox node jp-tyo01 down since 2026-11-28 (platform outage); Render carries the site. When Altare returns: restart services (`deploy/start.sh`, kill the old API on port 8080 first), verify `/api/health` and the auto-archive backlog, check disk usage.

## Next step
- Keep the event list current (new events arrive as pending via POST /api/events and are approved in the Admin panel).
- Optional: a failover front door (Cloudflare Worker in front of both hosts) so the website gets the same automatic fallback the app already has.
