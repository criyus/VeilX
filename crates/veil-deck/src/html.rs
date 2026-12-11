/// Embedded single-file mobile dark-mode PC Deck web application.
pub const DECK_INDEX_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no" />
  <meta name="theme-color" content="#0b0d12" />
  <title>VeilX PC Deck</title>
  <style>
    :root {
      --bg: #0b0d12;
      --card: #141821;
      --border: #262c3b;
      --text: #eef2ff;
      --muted: #8b95ab;
      --accent: #3b82f6;
      --ok: #22c55e;
      --err: #ef4444;
    }
    * { box-sizing: border-box; -webkit-tap-highlight-color: transparent; }
    html, body {
      margin: 0; padding: 0; height: 100%; background: var(--bg); color: var(--text);
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      overscroll-behavior: none;
    }
    .app {
      display: flex; flex-direction: column; min-height: 100%; max-width: 560px;
      margin: 0 auto; padding: 12px; gap: 10px;
    }
    header {
      display: flex; align-items: center; justify-content: space-between;
      padding: 8px 12px; background: var(--card); border: 1px solid var(--border);
      border-radius: 14px;
    }
    .title { font-weight: 700; font-size: 15px; letter-spacing: 0.2px; }
    .badge {
      font-size: 12px; padding: 3px 9px; border-radius: 999px;
      background: #1e2433; color: var(--muted); border: 1px solid var(--border);
    }
    .badge.ok { color: var(--ok); border-color: rgba(34,197,94,0.4); }
    .badge.err { color: var(--err); border-color: rgba(239,68,68,0.4); }
    .trackpad {
      flex: 1 1 280px; min-height: 250px; background: radial-gradient(circle at top, #181e2b, #11151d);
      border: 1px solid var(--border); border-radius: 18px;
      display: flex; align-items: center; justify-content: center; text-align: center;
      color: var(--muted); font-size: 13px; padding: 16px; touch-action: none; user-select: none;
    }
    .row { display: grid; gap: 8px; }
    .row.two { grid-template-columns: 1fr 1fr; }
    .row.six { grid-template-columns: repeat(3, 1fr); }
    button, a.btn {
      appearance: none; border: 1px solid var(--border); background: var(--card);
      color: var(--text); border-radius: 12px; padding: 12px 10px; font-size: 14px;
      font-weight: 600; cursor: pointer; text-align: center; text-decoration: none;
      user-select: none;
    }
    button:active, a.btn:active { background: #1e2636; transform: scale(0.98); }
    button.primary { border-color: rgba(59,130,246,0.45); background: #152136; }
    .panel {
      background: var(--card); border: 1px solid var(--border); border-radius: 14px; padding: 10px 12px;
    }
    .panel-head {
      display: flex; justify-content: space-between; align-items: center;
      margin-bottom: 8px; font-size: 13px; font-weight: 600; color: var(--muted);
    }
    .shelf-list { display: flex; flex-direction: column; gap: 6px; }
    .shelf-item {
      display: flex; align-items: center; justify-content: space-between; gap: 8px;
      padding: 8px 10px; background: #0f131b; border: 1px solid var(--border); border-radius: 10px;
    }
    .shelf-meta { min-width: 0; }
    .shelf-name { font-size: 13px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .shelf-size { font-size: 11px; color: var(--muted); }
    .dl { padding: 7px 11px; font-size: 12px; border-radius: 8px; border-color: rgba(59,130,246,0.5); color: #93c5fd; }
    .empty { font-size: 12px; color: var(--muted); padding: 4px 0; }
  </style>
</head>
<body>
  <div class="app">
    <header>
      <div class="title">VeilX PC Deck</div>
      <div id="status" class="badge">Connecting...</div>
    </header>

    <div id="pad" class="trackpad">
      1-finger drag: Move cursor &bull; Tap: Click<br/>2-finger swipe: Scroll
    </div>

    <div class="row two">
      <button id="btn-left" class="primary">Left Click</button>
      <button id="btn-right">Right Click</button>
    </div>

    <div class="row six">
      <button data-media="previous">&#9198; Prev</button>
      <button data-media="play_pause" class="primary">&#9199; Play/Pause</button>
      <button data-media="next">&#9197; Next</button>
      <button data-media="volume_down">&#128265; Vol -</button>
      <button data-media="volume_mute">&#128263; Mute</button>
      <button data-media="volume_up">&#128266; Vol +</button>
    </div>

    <section class="panel">
      <div class="panel-head">
        <span>Shelf Files</span>
        <button id="refresh-shelf" style="padding:4px 10px;font-size:12px;">Refresh</button>
      </div>
      <div id="shelf" class="shelf-list"><div class="empty">Loading shelf...</div></div>
    </section>
  </div>

  <script>
    (function () {
      const params = new URLSearchParams(window.location.search);
      const token = params.get("token") || "";
      const statusEl = document.getElementById("status");
      const padEl = document.getElementById("pad");
      const shelfEl = document.getElementById("shelf");

      let ws = null;
      let reconnectTimer = null;

      function setStatus(text, cls) {
        statusEl.textContent = text;
        statusEl.className = "badge " + (cls || "");
      }

      function connectWs() {
        const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
        const wsUrl = proto + "//" + window.location.host + "/ws?token=" + encodeURIComponent(token);
        ws = new WebSocket(wsUrl);
        ws.onopen = () => setStatus("Connected", "ok");
        ws.onclose = () => {
          setStatus("Disconnected", "err");
          clearTimeout(reconnectTimer);
          reconnectTimer = setTimeout(connectWs, 1500);
        };
        ws.onerror = () => setStatus("Error", "err");
      }

      function sendEvent(payload) {
        if (ws && ws.readyState === WebSocket.OPEN) {
          ws.send(JSON.stringify(payload));
        }
      }

      function bindClickButton(el, buttonName) {
        let down = false;
        const press = (e) => {
          e.preventDefault();
          if (!down) { down = true; sendEvent({ mouse_click: { button: buttonName, pressed: true } }); }
        };
        const release = (e) => {
          e.preventDefault();
          if (down) { down = false; sendEvent({ mouse_click: { button: buttonName, pressed: false } }); }
        };
        el.addEventListener("pointerdown", press);
        el.addEventListener("pointerup", release);
        el.addEventListener("pointercancel", release);
      }

      bindClickButton(document.getElementById("btn-left"), "left");
      bindClickButton(document.getElementById("btn-right"), "right");

      document.querySelectorAll("[data-media]").forEach((btn) => {
        btn.addEventListener("click", () => {
          sendEvent({ media_key: btn.getAttribute("data-media") });
        });
      });

      // Touch trackpad state
      let lastTouch = null;
      let lastTwoFingerY = null;
      let touchStartTime = 0;
      let movedDist = 0;

      padEl.addEventListener("touchstart", (e) => {
        e.preventDefault();
        if (e.touches.length === 1) {
          const t = e.touches[0];
          lastTouch = { x: t.clientX, y: t.clientY };
          lastTwoFingerY = null;
          touchStartTime = Date.now();
          movedDist = 0;
        } else if (e.touches.length === 2) {
          lastTwoFingerY = (e.touches[0].clientY + e.touches[1].clientY) / 2;
          lastTouch = null;
        }
      }, { passive: false });

      padEl.addEventListener("touchmove", (e) => {
        e.preventDefault();
        if (e.touches.length === 1 && lastTouch) {
          const t = e.touches[0];
          const rawDx = t.clientX - lastTouch.x;
          const rawDy = t.clientY - lastTouch.y;
          const dx = Math.round(rawDx * 1.6);
          const dy = Math.round(rawDy * 1.6);
          movedDist += Math.hypot(rawDx, rawDy);
          if (dx !== 0 || dy !== 0) {
            sendEvent({ mouse_move: { dx, dy } });
            lastTouch = { x: t.clientX, y: t.clientY };
          }
        } else if (e.touches.length === 2 && lastTwoFingerY !== null) {
          const midY = (e.touches[0].clientY + e.touches[1].clientY) / 2;
          const dy = midY - lastTwoFingerY;
          const delta = Math.round(-dy * 4);
          if (delta !== 0) {
            sendEvent({ mouse_scroll: { delta } });
            lastTwoFingerY = midY;
          }
        }
      }, { passive: false });

      padEl.addEventListener("touchend", (e) => {
        e.preventDefault();
        if (e.touches.length === 0 && movedDist < 8 && (Date.now() - touchStartTime) < 260) {
          sendEvent({ mouse_click: { button: "left", pressed: true } });
          sendEvent({ mouse_click: { button: "left", pressed: false } });
        }
        if (e.touches.length === 0) {
          lastTouch = null;
          lastTwoFingerY = null;
        }
      }, { passive: false });

      // Mouse fallback for desktop browser verification
      let mouseDragging = false;
      let lastMouse = null;
      padEl.addEventListener("mousedown", (e) => {
        mouseDragging = true;
        lastMouse = { x: e.clientX, y: e.clientY };
      });
      window.addEventListener("mousemove", (e) => {
        if (!mouseDragging || !lastMouse) return;
        const dx = Math.round((e.clientX - lastMouse.x) * 1.4);
        const dy = Math.round((e.clientY - lastMouse.y) * 1.4);
        if (dx !== 0 || dy !== 0) {
          sendEvent({ mouse_move: { dx, dy } });
          lastMouse = { x: e.clientX, y: e.clientY };
        }
      });
      window.addEventListener("mouseup", () => { mouseDragging = false; lastMouse = null; });

      function formatSize(bytes) {
        if (bytes < 1024) return bytes + " B";
        if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KB";
        return (bytes / (1024 * 1024)).toFixed(2) + " MB";
      }

      async function loadShelf() {
        try {
          const resp = await fetch("/api/shelf?token=" + encodeURIComponent(token));
          if (!resp.ok) {
            shelfEl.innerHTML = '<div class="empty">Unauthorized or unavailable</div>';
            return;
          }
          const items = await resp.json();
          if (!items.length) {
            shelfEl.innerHTML = '<div class="empty">No files on the shelf yet.</div>';
            return;
          }
          shelfEl.innerHTML = "";
          for (const item of items) {
            const row = document.createElement("div");
            row.className = "shelf-item";
            const meta = document.createElement("div");
            meta.className = "shelf-meta";
            const name = document.createElement("div");
            name.className = "shelf-name";
            name.textContent = item.file_name;
            const size = document.createElement("div");
            size.className = "shelf-size";
            size.textContent = item.is_dir ? "Directory" : formatSize(item.size_bytes);
            meta.appendChild(name);
            meta.appendChild(size);
            row.appendChild(meta);
            if (!item.is_dir) {
              const link = document.createElement("a");
              link.className = "btn dl";
              link.textContent = "Download";
              link.href = "/api/shelf/" + item.id + "/download?token=" + encodeURIComponent(token);
              row.appendChild(link);
            }
            shelfEl.appendChild(row);
          }
        } catch (_err) {
          shelfEl.innerHTML = '<div class="empty">Failed to load shelf</div>';
        }
      }

      document.getElementById("refresh-shelf").addEventListener("click", loadShelf);
      connectWs();
      loadShelf();
    })();
  </script>
</body>
</html>
"##;
