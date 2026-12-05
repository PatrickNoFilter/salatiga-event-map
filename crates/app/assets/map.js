/*
 * MapLibre GL JS <-> Dioxus bridge.
 *
 * The Dioxus app calls these methods through document::eval. This script emits
 * CustomEvents on `window` that Rust listens for:
 *   map-ready        - the map finished loading and layers are installed
 *   event-selected   - detail: event id (string) - a dot was clicked
 *   map-moved        - detail: {west,south,east,north} - viewport changed
 *   map-clicked      - detail: {lat,lng} - user tapped the map (for submission)
 */
window.EventMap = {
  map: null,

  // A minimal raster style built on OpenStreetMap tiles. Attribution is shown.
  // For production replace with a Protomaps .pmtiles file or MapTiler style URL.
  osmStyle() {
    return {
      version: 8,
      // Glyphs are required so the cluster-count symbol layer can render numbers.
      glyphs: "https://demotiles.maplibre.org/font/{fontstack}/{range}.pbf",
      sources: {
        osm: {
          type: "raster",
          tiles: ["https://tile.openstreetmap.org/{z}/{x}/{y}.png"],
          tileSize: 256,
          attribution:
            '&copy; <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a> contributors',
        },
      },
      layers: [{ id: "osm", type: "raster", source: "osm" }],
    };
  },

  init(containerId, center, zoom) {
    if (this.map) return;
    this.map = new maplibregl.Map({
      container: containerId,
      style: this.osmStyle(),
      center: center,
      zoom: zoom,
      attributionControl: true,
    });
    this.map.addControl(new maplibregl.NavigationControl(), "top-right");
    this.map.addControl(new maplibregl.GeolocateControl({
      positionOptions: { enableHighAccuracy: true },
      trackUserLocation: true,
    }), "top-right");

    this.map.on("load", () => {
      this.map.addSource("events", {
        type: "geojson",
        data: { type: "FeatureCollection", features: [] },
        cluster: true,
        clusterRadius: 50,
        clusterMaxZoom: 14,
      });

      // Cluster bubbles
      this.map.addLayer({
        id: "clusters",
        type: "circle",
        source: "events",
        filter: ["has", "point_count"],
        paint: {
          "circle-color": "#1B2A2F",
          "circle-radius": 18,
          "circle-stroke-width": 3,
          "circle-stroke-color": "#fff",
        },
      });
      this.map.addLayer({
        id: "cluster-count",
        type: "symbol",
        source: "events",
        filter: ["has", "point_count"],
        layout: { "text-field": ["get", "point_count_abbreviated"], "text-size": 13 },
        paint: { "text-color": "#fff" },
      });

      // Single event dots, colored by category.
      this.map.addLayer({
        id: "dots",
        type: "circle",
        source: "events",
        filter: ["!", ["has", "point_count"]],
        paint: {
          "circle-radius": 11,
          "circle-stroke-width": 3,
          "circle-stroke-color": "#fff",
          "circle-color": [
            "match", ["get", "category"],
            "music", "#C2410C",
            "food", "#1D4ED8",
            "arts", "#7C3AED",
            "community", "#0F766E",
            "maintenance", "#B45309",
            "expo", "#B91C1C",
            "comedy", "#DB2777",
            "competition", "#0369A1",
            "culture", "#854D0E",
            "party", "#9333EA",
            "sport", "#15803D",
            "workshop", "#0E7490",
            "information", "#475569",
            "#444444",
          ],
        },
      });

      this.map.on("click", "dots", (e) => {
        const id = e.features[0].properties.id;
        window.dispatchEvent(new CustomEvent("event-selected", { detail: id }));
      });
      this.map.on("click", "clusters", (e) => {
        const f = e.features[0];
        this.map.getSource("events")
          .getClusterExpansionZoom(f.properties.cluster_id)
          .then((z) => this.map.easeTo({ center: f.geometry.coordinates, zoom: z }));
      });
      this.map.on("moveend", () => {
        const b = this.map.getBounds();
        window.dispatchEvent(new CustomEvent("map-moved", {
          detail: {
            west: b.getWest(), south: b.getSouth(),
            east: b.getEast(), north: b.getNorth(),
          },
        }));
      });
      // Tap-to-place for the submission form.
      this.map.on("click", (e) => {
        window.dispatchEvent(new CustomEvent("map-clicked", {
          detail: { lat: e.lngLat.lat, lng: e.lngLat.lng },
        }));
      });

      // CCTV layer (Pemkot Salatiga public cameras). Hidden until toggled.
      this.map.addSource("cctv", {
        type: "geojson",
        data: { type: "FeatureCollection", features: [] },
        cluster: true,
        clusterRadius: 50,
        clusterMaxZoom: 14,
      });
      this._addCctvIcon();
      this.map.addLayer({
        id: "cctv-clusters",
        type: "circle",
        source: "cctv",
        filter: ["has", "point_count"],
        layout: { visibility: "none" },
        paint: {
          "circle-color": "#B91C1C",
          "circle-radius": 18,
          "circle-stroke-width": 3,
          "circle-stroke-color": "#fff",
        },
      });
      this.map.addLayer({
        id: "cctv-cluster-count",
        type: "symbol",
        source: "cctv",
        filter: ["has", "point_count"],
        layout: { visibility: "none", "text-field": ["get", "point_count_abbreviated"], "text-size": 13 },
        paint: { "text-color": "#fff" },
      });
      this.map.addLayer({
        id: "cctv-dots",
        type: "circle",
        source: "cctv",
        filter: ["!", ["has", "point_count"]],
        layout: { visibility: "none" },
        paint: {
          "circle-radius": 12,
          "circle-stroke-width": 3,
          "circle-stroke-color": "#fff",
          "circle-color": ["get", "color"],
        },
      });
      this.map.addLayer({
        id: "cctv-icons",
        type: "symbol",
        source: "cctv",
        filter: ["!", ["has", "point_count"]],
        layout: { visibility: "none", "icon-image": "cctv-cam", "icon-size": 0.5, "icon-allow-overlap": true },
      });
      const cctvClick = (e) => {
        const id = e.features[0].properties.id;
        window.dispatchEvent(new CustomEvent("cctv-selected", { detail: id }));
      };
      this.map.on("click", "cctv-dots", cctvClick);
      this.map.on("click", "cctv-icons", cctvClick);
      this.map.on("click", "cctv-clusters", (e) => {
        const f = e.features[0];
        this.map.getSource("cctv")
          .getClusterExpansionZoom(f.properties.cluster_id)
          .then((z) => this.map.easeTo({ center: f.geometry.coordinates, zoom: z }));
      });

      window.dispatchEvent(new CustomEvent("map-ready"));
    });
  },

  setEvents(events) {
    if (!this.map || !this.map.getSource("events")) return;
    const fc = {
      type: "FeatureCollection",
      features: events.map((e) => ({
        type: "Feature",
        geometry: { type: "Point", coordinates: [e.lng, e.lat] },
        properties: { id: e.id, category: e.category, title: e.title },
      })),
    };
    this.map.getSource("events").setData(fc);
  },

  // Draw a small white CCTV-camera glyph for the cctv-icons symbol layer.
  _addCctvIcon() {
    if (!this.map || this.map.hasImage("cctv-cam")) return;
    const s = 48;
    const c = document.createElement("canvas");
    c.width = s; c.height = s;
    const x = c.getContext("2d");
    x.fillStyle = "#ffffff";
    // camera body
    x.beginPath();
    if (x.roundRect) x.roundRect(6, 16, 24, 16, 4); else x.rect(6, 16, 24, 16);
    x.fill();
    // lens cone
    x.beginPath();
    x.moveTo(30, 20); x.lineTo(42, 15); x.lineTo(42, 33); x.lineTo(30, 28);
    x.closePath(); x.fill();
    // mount
    x.fillRect(14, 32, 4, 7);
    x.fillRect(9, 39, 14, 3);
    const img = x.getImageData(0, 0, s, s);
    this.map.addImage("cctv-cam", img, { pixelRatio: 2 });
  },

  setEventsVisible(on) {
    if (!this.map) return;
    const v = on ? "visible" : "none";
    ["clusters", "cluster-count", "dots"].forEach((id) => {
      if (this.map.getLayer(id)) this.map.setLayoutProperty(id, "visibility", v);
    });
  },

  setCctv(cams) {
    if (!this.map || !this.map.getSource("cctv")) return;
    const fc = {
      type: "FeatureCollection",
      features: cams.map((c) => ({
        type: "Feature",
        geometry: { type: "Point", coordinates: [c.lng, c.lat] },
        properties: { id: c.id, name: c.name, group: c.group, color: c.color || "#444444" },
      })),
    };
    this.map.getSource("cctv").setData(fc);
  },

  setCctvVisible(on) {
    if (!this.map) return;
    const v = on ? "visible" : "none";
    ["cctv-clusters", "cctv-cluster-count", "cctv-dots", "cctv-icons"].forEach((id) => {
      if (this.map.getLayer(id)) this.map.setLayoutProperty(id, "visibility", v);
    });
  },

  // Play a camera's HLS stream (via the sem-cctv Worker proxy) into a
  // <video> element. Dispatches cctv-playing / cctv-error for the Rust side.
  playCctv(elId, urls) {
    // urls: one stream URL or an array tried in order (Worker first, API
    // proxy fallback). A fatal error or a 10 s manifest timeout moves to
    // the next URL; cctv-error fires only after the last one fails.
    this.stopCctv();
    const el = document.getElementById(elId);
    if (!el) {
      window.dispatchEvent(new CustomEvent("cctv-error", { detail: "Video player not ready" }));
      return;
    }
    el.setAttribute("playsinline", "");
    const list = Array.isArray(urls) ? urls : [urls];
    const token = (this._cctvToken = (this._cctvToken || 0) + 1);
    const fail = () => {
      el.dataset.cctvState = "idle";
      window.dispatchEvent(new CustomEvent("cctv-error", { detail: "Live stream unavailable right now — the camera may be offline." }));
    };
    const attempt = (i) => {
      if (token !== this._cctvToken) return; // superseded or stopped
      if (i >= list.length) { fail(); return; }
      const url = list[i];
      let settled = false;
      const timer = setTimeout(() => { if (!settled) { settled = true; attempt(i + 1); } }, 10000);
      const ok = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        el.dataset.cctvState = "playing";
        el.play().catch(() => {});
        window.dispatchEvent(new CustomEvent("cctv-playing"));
      };
      const bad = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        attempt(i + 1);
      };
      if (window.Hls && Hls.isSupported()) {
        if (this._hls) { try { this._hls.destroy(); } catch (e) {} this._hls = null; }
        const hls = new Hls({ liveSyncDurationCount: 3, maxBufferLength: 10 });
        this._hls = hls;
        hls.on(Hls.Events.MANIFEST_PARSED, ok);
        hls.on(Hls.Events.ERROR, (_ev, data) => { if (data && data.fatal) bad(); });
        hls.loadSource(url);
        hls.attachMedia(el);
      } else if (el.canPlayType("application/vnd.apple.mpegurl")) {
        el.addEventListener("loadedmetadata", ok, { once: true });
        el.addEventListener("error", bad, { once: true });
        el.src = url;
      } else {
        clearTimeout(timer);
        window.dispatchEvent(new CustomEvent("cctv-error", { detail: "Live video is not supported in this browser — open the official portal instead." }));
      }
    };
    attempt(0);
  },

  // Tap/click on the player: start when idle, pause when playing,
  // resume when paused. Dispatches cctv-playing / cctv-paused.
  toggleCctv(elId, urls) {
    const el = document.getElementById(elId);
    if (!el) { this.playCctv(elId, urls); return; }
    if (el.dataset.cctvState === "playing") {
      el.pause();
      el.dataset.cctvState = "paused";
      window.dispatchEvent(new CustomEvent("cctv-paused"));
    } else if (el.dataset.cctvState === "paused") {
      el.dataset.cctvState = "playing";
      el.play().catch(() => {});
      window.dispatchEvent(new CustomEvent("cctv-playing"));
    } else {
      this.playCctv(elId, urls);
    }
  },

  // Point the CCTV card at the video: reset its scroll to the top after
  // the framework re-renders (the card node is reused between cameras, so
  // a previous scroll position would otherwise hide the player).
  scrollCctvCardTop() {
    const go = () => {
      const c = document.querySelector(".card.cctv");
      if (c) c.scrollTop = 0;
    };
    requestAnimationFrame(() => requestAnimationFrame(go));
    setTimeout(go, 120);
  },

  stopCctv() {
    this._cctvToken = (this._cctvToken || 0) + 1;
    if (this._hls) {
      try { this._hls.destroy(); } catch (e) {}
      this._hls = null;
    }
    const el = document.getElementById("cctv-video");
    if (el) {
      el.dataset.cctvState = "idle";
      try { el.pause(); el.removeAttribute("src"); el.load(); } catch (e) {}
    }
  },

  flyTo(lat, lng, zoom) {
    if (!this.map) return;
    this.map.flyTo({ center: [lng, lat], zoom: zoom || 14, essential: true });
  },

  // Enable/disable the tap-to-place mode used by the submit form.
  setPickMode(enabled) {
    if (!this.map) return;
    if (enabled) this.map.getCanvas().style.cursor = "crosshair";
    else this.map.getCanvas().style.cursor = "";
  },
  // Show the user's current position: a blue dot with a white ring, then
  // fly the map to it. Single fix on tap (no continuous watch). On error
  // (denied / unavailable / timeout / no geolocation API) the message is
  // stored in window.__mapErr so it shows in the Map log panel.
  showUserLocation() {
    if (!this.map) {
      window.__mapErr = "Location: map not ready";
      return;
    }
    if (!navigator.geolocation) {
      window.__mapErr = "Location: geolocation not available in this WebView";
      return;
    }
    navigator.geolocation.getCurrentPosition(
      (p) => {
        const lng = p.coords.longitude;
        const lat = p.coords.latitude;
        try {
          const data = {
            type: "FeatureCollection",
            features: [{
              type: "Feature",
              geometry: { type: "Point", coordinates: [lng, lat] },
              properties: {},
            }],
          };
          const src = this.map.getSource("user-location");
          if (src) src.setData(data);
          else this.map.addSource("user-location", { type: "geojson", data: data });
          if (!this.map.getLayer("user-location-halo")) {
            this.map.addLayer({
              id: "user-location-halo",
              type: "circle",
              source: "user-location",
              paint: {
                "circle-radius": 18,
                "circle-color": "#1D4ED8",
                "circle-opacity": 0.25,
              },
            });
          }
          if (!this.map.getLayer("user-location-dot")) {
            this.map.addLayer({
              id: "user-location-dot",
              type: "circle",
              source: "user-location",
              paint: {
                "circle-radius": 9,
                "circle-color": "#1D4ED8",
                "circle-stroke-width": 3,
                "circle-stroke-color": "#fff",
              },
            });
          }
        } catch (e) {
          window.__mapErr = "Location: " + (e && e.message ? e.message : String(e));
          return;
        }
        this.map.flyTo({ center: [lng, lat], zoom: 15, essential: true });
      },
      (err) => {
        window.__mapErr = "Location: " + (err && err.message ? err.message : ("code " + (err ? err.code : "?")));
      },
      { enableHighAccuracy: true, timeout: 10000 }
    );
  },
};
