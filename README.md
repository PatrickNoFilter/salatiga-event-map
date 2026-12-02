# Salatiga Event Map

**Live: https://salatiga-event-map.onrender.com** · Android: [GitHub Releases](https://github.com/PatrickNoFilter/salatiga-event-map/releases)

A city event map for **Salatiga, Jawa Tengah, Indonesia** (Kota Salatiga + Kabupaten Semarang). One Rust codebase renders as a web app (WASM) and an Android app (WebView), backed by an Axum REST API and a PostgreSQL + PostGIS database. The map canvas is MapLibre GL JS, called from Rust. The map also carries a live CCTV layer with the city's 36 public traffic cameras.

## Live deployment

Two hosts serve the same app and API from the same database, so either one can answer:

- **Render (primary)** — free-tier Docker web service (`render.yaml`, `deploy/render.Dockerfile`, Singapore). Every push to `main` auto-deploys. The free tier sleeps after 15 minutes idle; the first request wakes it in about a minute. `DATABASE_URL` and `ADMIN_TOKEN` live in the service's environment settings, never in git.
- **Altare (fallback)** — sandbox `salatiga-event-map` (Tokyo jp-tyo01) at https://salatiga-event-map.go.altare.global, serving via `deploy/serve.py` on port 25336, proxying `/api/*` to the Axum API on `127.0.0.1:8080`. The Altare node has been down since 2026-11-28; the Android app falls back to it automatically once it returns.
- **Database** — **Neon** (PostgreSQL 18, Singapore, Free plan), shared by both hosts. Use the direct connection string (no `-pooler`, `sslmode=require`); sqlx supports neither PgBouncer transaction pooling nor `channel_binding`. On Altare it lives in `/root/.sem-env`, never in git.
- **CCTV video proxy** — camera streams are origin-locked to the Pemkot portal, so a Cloudflare Worker (`sem-cctv.salatigaeventmap.workers.dev`) proxies the HLS playlists/segments with the portal's headers and rewrites playlist URLs. Video bandwidth rides Cloudflare's free tier; neither map host carries it.
- The frontend uses the page's own origin as its API base on the web, so no rebuild is needed per domain. The Android build bakes in both host URLs (see Android below).
- CI (`.github/workflows/ci.yml`) builds the API and the Dioxus WASM frontend on every push to `main`. Built WASM is never committed.
- Stylesheet notes: the stylesheet URL is versioned (`/assets/style.css?v=N` in `crates/app/index.html` and in the Android `with_custom_head` string in `crates/app/src/main.rs` — bump both on every stylesheet change). The WASM loader filename carries a content hash, so app rebuilds are fetched fresh automatically. There are two tracked copies of the stylesheet (`crates/app/assets/style.css` and `crates/app/public/assets/style.css`) — dx bundles the `public/` one; keep both in sync.

Altare restart (secrets in `/root/.sem-env`, never in git):

```bash
cd /root/salatiga-event-map
git pull
cargo build --release -p api
dx build --release --platform web --package app
# kill any old API process first — deploy/start.sh does not stop it,
# and the new API panics with "Address already in use" on port 8080
bash deploy/start.sh
```

## Stack

| Layer | Technology |
|---|---|
| Frontend | Dioxus 0.7.10 (web + Android WebView) |
| Map | MapLibre GL JS 4.7.1 (bundled locally, OSM raster tiles) |
| Video | hls.js 1.5.13 (bundled) for the CCTV layer |
| API | Axum 0.8, sqlx 0.8, tower-http, tower_governor |
| Database | PostgreSQL 18 + PostGIS (Neon, live) / PostgreSQL 16 + PostGIS 3.4 (dev compose) |
| Deploy | Render free tier (Docker) + Altare sandbox; Docker Compose + Caddy files kept for self-hosting |

City center: `lng 110.5076, lat -7.3307`.

## Quick start (development)

```bash
# 1. Start the database
docker compose up -d

# 2. Apply migrations + seed sample events
docker cp migrations/0001_init.sql event-map-db-1:/tmp/0001_init.sql
docker cp migrations/0002_seed.sql event-map-db-1:/tmp/0002_seed.sql
docker cp migrations/0003_add_archived_status.sql event-map-db-1:/tmp/0003_add_archived_status.sql
docker compose exec -T db psql -U eventmap -d eventmap -f /tmp/0001_init.sql
docker compose exec -T db psql -U eventmap -d eventmap -f /tmp/0002_seed.sql
docker compose exec -T db psql -U eventmap -d eventmap -f /tmp/0003_add_archived_status.sql

# 3. Run the API (needs DATABASE_URL and ADMIN_TOKEN in the environment)
cargo run -p api

# 4. Run the web app (from crates/app)
cd crates/app && dx serve --platform web
```

Open the URL printed by `dx serve`. The map centers on Salatiga with colored dots; zoom in to split clusters, click a dot for details.

> Migration note: for a real project use `sqlx migrate run --source migrations` (install `sqlx-cli` once). The manual `psql` commands above are a quick path for the demo; `0001` is idempotent, `0002` inserts duplicates if re-run. The API does not run migrations on startup.

## Features

- **Map** with clustering, per-category colors, OSM attribution, pan/zoom, and a "moveend" query that refetches only visible events (debounced 300 ms).
- **Layer buttons**: **Events** toggles event pins + list; **📹 Camera** toggles the CCTV layer. With Camera on, the list switches to the camera list (grouped ATCS / Jl. Diponegoro / Kompleks Sukowati); tapping a camera flies to it and opens its card.
- **CCTV layer**: 36 official Pemkot Salatiga cameras (Dishub ATCS + Diskominfo, from cctv.salatiga.go.id) as clustered pins with group colors. The camera card shows a live snapshot, **▶ Watch live** in-app video (hls.js through the Cloudflare Worker proxy), a link to the official portal, and Directions. The portal's own LIVE/OFFLINE badges are unreliable, so the card's snapshot and player state tell the truth instead.
- **Detail card** with every event field, Directions (Google Maps), Tickets, and Share (copy link).
- **Filters**: All / Today / This weekend, category chips, Free only, plus map-area bounds. Times shown in WIB (UTC+7).
- **Auto-archive**: an event stays visible through the end of its last WIB day, then moves to `archived` at 00:00 WIB the next morning (on the next public list fetch). Archived rows stay in the database as a record, browsable via the admin list.
- **Submission form**: tap the map to place a pin; validates on the server; new events become `pending`.
- **Admin panel** (`⚙`): token kept in memory only; approve/reject/cancel pending events. Token compared in constant time. There is no edit endpoint — corrections go cancel + re-post.
- **My location** (`◎`): browser/Android Geolocation API drops a blue dot and centers the map on the user.
- **Map log**: a built-in diagnostic panel (Log button) reporting map/library state, with copy-to-clipboard — the fastest way to debug the Android WebView.
- **Two data sources (Android)**: the app tries the Render host first and falls back to Altare on connection errors or 5xx (4xx is never retried, so a POST can't double-submit), remembering the last host that answered.
- **Responsive**: on phones the list stacks under the map (map 55dvh, list below, page scrolls); detail card and panels are fixed bottom sheets; 44 px touch targets.
- **Maintenance notices**: category `maintenance` (amber badge) always sorts after all real events, so notices like a PLN outage sit at the bottom of the list.
- **Dates**: events with no time show the date only — no fake 00:00.

### Categories

`category` is a free-form string; these have badge/dot colors (anything else falls back to gray `#444`):

| Category | Color | Category | Color |
|---|---|---|---|
| music | `#C2410C` | expo | `#B91C1C` |
| food | `#1D4ED8` | comedy | `#DB2777` |
| arts | `#7C3AED` | competition | `#0369A1` |
| community | `#0F766E` | culture | `#854D0E` |
| maintenance | `#B45309` | party | `#9333EA` |
| sport | `#15803D` | workshop | `#0E7490` |
| information | `#475569` | other | `#444` |

## API

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/health` | Health check |
| GET | `/api/events` | Approved events; filters `west,south,east,north,category,free_only,from,to`. Runs the auto-archive update first |
| GET | `/api/events/{id}` | One approved event |
| POST | `/api/events` | Submit (becomes `pending`); rate-limited per IP. `address` and `price_text` are required |
| GET | `/api/cctv` | The 36 Pemkot cameras (static list baked into the API binary, `crates/api/src/cctv_cameras.json`) |
| GET | `/api/admin/events?status=pending` | List by status (`pending`, `approved`, `rejected`, `cancelled`, `archived`; Bearer token) |
| POST | `/api/admin/events/{id}/approve` | Approve (Bearer token) |
| POST | `/api/admin/events/{id}/reject` | Reject (Bearer token) |
| POST | `/api/admin/events/{id}/cancel` | Cancel (Bearer token) |

Schema notes: coordinate columns are `lat`/`lng`; `venue_name`, `address`, and `price_text` are required; `contact`/`organizer` default to `''` (never NULL); `geom` is generated — never insert it.

## Testing

```bash
# With API running and ADMIN_TOKEN set in the environment
bash crates/api/tests/smoke.sh
```

## Android

Release APKs are published on [GitHub Releases](https://github.com/PatrickNoFilter/salatiga-event-map/releases) (current: v0.4.0). The app is `id.salatiga.eventmap`, arm64, release-mode code with debug signing. If you still run v0.1.1 or older, uninstall it first (the signing key changed in v0.2.0); v0.2.0 and newer install over directly.

Build prerequisites: Android SDK (build-tools 34.0.0, NDK 26.1), JDK 17, dioxus-cli 0.7.10, and the Rust targets `aarch64-linux-android` + `wasm32-unknown-unknown`. The build bakes both API hosts in at compile time:

```bash
export EVENT_API_BASE_URL=https://salatiga-event-map.onrender.com
export EVENT_API_BASE_URL_FALLBACK=https://salatiga-event-map.go.altare.global
dx build --platform web --package app --release
dx build --platform android --package app --target aarch64-linux-android --release
```

Then, in the staged Android project (`target/dx/app/release/android/app/`):

1. Copy the web bundle **flattened** into `app/src/main/assets/` (`public/index.html` + `public/assets/*` directly — a nested `assets/assets/` makes every asset 404 in the WebView).
2. Install the launcher icon from `app-icon/` (density PNGs replace `mipmap-*/ic_launcher.webp`; background `#0047A7`; set `android:icon`/`android:roundIcon` in the staged manifest).
3. Delete the staged `jniLibs/x86_64` (dx stages the host arch too; the APK must be arm64-only).
4. Patch the staged `app/build.gradle.kts` `versionCode` — dx does not derive it from the Cargo version and emits 1.
5. `./gradlew assembleRelease`, copy `app-release-unsigned.apk` to `app-release.apk`, sign with `apksigner`.

Two Android specifics worth knowing:

- Dioxus serves its own built-in `index.html` on Android, not `crates/app/index.html`, so `main.rs` launches via `LaunchBuilder` + `with_custom_head(...)` to inject the MapLibre/style/map.js/hls tags. Without it the app renders the list but no map.
- `MainActivity` extends `AppCompatActivity`, so the manifest must carry `android:theme="@style/Theme.AppCompat.NoActionBar"` or the app force-closes at launch.

The manifest in `android/AndroidManifest.xml` declares INTERNET + location permissions. For emulator development, point `EVENT_API_BASE_URL` at `http://10.0.2.2:8080` (the emulator cannot reach `localhost`) and use `dx serve --platform android`.

## Production (self-hosting)

1. Copy `.env.example` to `.env`, set strong `POSTGRES_PASSWORD` and `ADMIN_TOKEN`.
2. Edit `deploy/Caddyfile` with your real domain and restrict CORS in `crates/api/src/main.rs`.
3. `dx build --release --platform web` and place output in `target/dx/app/release/web/public/`.
4. `docker compose -f docker-compose.prod.yml up -d --build`.
5. Apply migrations with `sqlx migrate run` and schedule `deploy/backup.sh` in cron. Test a restore once.

## Project layout

```
salatiga-event-map/
├─ Cargo.toml                 # workspace: shared, api, app
├─ render.yaml                # Render Blueprint (primary host)
├─ docker-compose.yml         # dev database
├─ docker-compose.prod.yml    # production stack (self-hosting)
├─ .env.example
├─ NOTES.md
├─ migrations/                # 0001_init, 0002_seed, 0003_add_archived_status
├─ android/AndroidManifest.xml
├─ app-icon/                  # launcher icon density PNGs (+ app-icon-master.webp)
├─ deploy/                    # render.Dockerfile, render-start.sh, serve.py, start.sh (Altare),
│                             # Caddyfile, api.Dockerfile, backup.sh (self-hosting)
├─ crates/
│  ├─ shared/                 # Event / NewEvent / EventQuery types
│  ├─ api/                    # Axum server, smoke tests
│  │  └─ src/                 # main.rs, cctv.rs, cctv_cameras.json
│  └─ app/                    # Dioxus web + Android
│     ├─ index.html           # web entry (versioned stylesheet)
│     ├─ public/assets/       # map.js (bridge), style.css, maplibre-gl.*, hls.min.js
│     └─ src/main.rs
```

## Attribution

Map data © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright). CCTV cameras, snapshots, and streams: **CCTV Pemkot Salatiga — Dishub / Diskominfo Kota Salatiga** (cctv.salatiga.go.id), shown with attribution in the app.
