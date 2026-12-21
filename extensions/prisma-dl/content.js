(() => {
  if (window.__prismaDlInjected) return;
  window.__prismaDlInjected = true;

  const QUALITIES = [
    { code: "best", label: "Melhor vídeo", tag: "MAX" },
    { code: "2160", label: "2160p", tag: "4K" },
    { code: "1440", label: "1440p", tag: "2K" },
    { code: "1080", label: "1080p", tag: "FHD" },
    { code: "720", label: "720p", tag: "HD" },
    { code: "480", label: "480p", tag: "SD" },
    { code: "360", label: "360p", tag: "" },
    { code: "audio", label: "Só áudio", tag: "MP3" },
  ];

  let overlayEnabled = true;
  let activeVideo = null;
  let observedVideo = null;
  let isShown = false;
  let menuOpen = false;
  let host = null;
  let shadow = null;
  let fab = null;
  let menu = null;
  let statusEl = null;
  let streamsBox = null;
  let rafId = 0;
  // Coleção viva O(1): permite sair na hora em páginas/iframes sem <video> sem forçar reflow.
  const liveVideos = document.getElementsByTagName("video");
  const videoResizeObs = typeof ResizeObserver === "function"
    ? new ResizeObserver(() => scheduleUpdate())
    : null;

  function isVideoPageHost() {
    const h = location.hostname.toLowerCase();
    return [
      "youtube.com", "youtu.be", "twitch.tv", "vimeo.com", "dailymotion.com",
      "tiktok.com", "instagram.com", "instagr.am", "facebook.com", "fb.watch", "x.com",
      "twitter.com", "reddit.com", "kick.com", "bilibili.com",
    ].some((d) => h === d || h.endsWith("." + d));
  }

  function getOverlayParent() {
    const fsEl = document.fullscreenElement;
    return fsEl && fsEl.tagName !== "VIDEO" ? fsEl : document.documentElement;
  }

  function ensureHost() {
    if (host && host.isConnected) return;
    const parent = getOverlayParent();
    if (!parent) return;

    host = document.createElement("div");
    host.id = "prisma-dl-video-host";
    host.style.cssText = "position:fixed;top:0;left:0;width:0;height:0;z-index:2147483647;pointer-events:none;";
    shadow = host.attachShadow({ mode: "closed" });

    const style = document.createElement("style");
    style.textContent = `
      * { box-sizing: border-box; font-family: "Segoe UI", system-ui, sans-serif; }
      .wrap { position: fixed; pointer-events: auto; display: none; flex-direction: column; align-items: flex-end; gap: 6px; }
      .wrap.show { display: flex; }
      .fab {
        display: inline-flex; align-items: center; gap: 6px;
        padding: 5px 9px 5px 7px; border-radius: 9px;
        background: rgba(21, 26, 35, 0.90); color: #eef2f7;
        border: 1px solid rgba(124, 196, 255, 0.45);
        box-shadow: 0 6px 18px rgba(0, 0, 0, 0.45);
        cursor: pointer; font-size: 11.5px; font-weight: 600; line-height: 1;
        backdrop-filter: blur(8px); transition: transform .12s ease, border-color .12s ease, background .12s ease;
      }
      .fab:hover { background: rgba(27, 34, 46, 0.98); border-color: #7cc4ff; transform: translateY(-1px); }
      .fab svg { width: 15px; height: 15px; flex: 0 0 15px; }
      .menu {
        display: none; width: 226px; padding: 10px; border-radius: 11px;
        background: rgba(20, 25, 34, 0.97); color: #eef2f7;
        border: 1px solid #2b374b; box-shadow: 0 12px 30px rgba(0, 0, 0, 0.58);
        backdrop-filter: blur(10px);
      }
      .menu.open { display: block; }
      .mhead { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
      .mtitle { display: flex; align-items: center; gap: 6px; font-size: 12px; font-weight: 700; color: #eef2f7; }
      .mclose { background: transparent; border: none; color: #93a1b5; font-size: 15px; cursor: pointer; padding: 0 4px; line-height: 1; }
      .mclose:hover { color: #fff; }
      .qgrid { display: grid; grid-template-columns: 1fr 1fr; gap: 5px; }
      .qbtn {
        display: flex; align-items: center; justify-content: space-between; gap: 4px;
        background: #1b222e; color: #eef2f7; border: 1px solid #2a3548;
        border-radius: 7px; padding: 6px 8px; font-size: 11.5px; font-weight: 600;
        cursor: pointer; text-align: left;
      }
      .qbtn:hover { background: #243043; border-color: #64b5f6; }
      .qbtn.audio { grid-column: span 2; background: rgba(100, 181, 246, 0.14); border-color: rgba(100, 181, 246, 0.42); color: #9cd4ff; justify-content: center; }
      .qbtn.audio:hover { background: rgba(100, 181, 246, 0.25); }
      .qtag { font-size: 9.5px; padding: 1px 4px; border-radius: 4px; background: rgba(124, 196, 255, 0.16); color: #7cc4ff; }
      .streams { margin-top: 7px; display: flex; flex-direction: column; gap: 4px; }
      .sbtn {
        width: 100%; background: #141a23; color: #b7c3d4; border: 1px solid #263042;
        border-radius: 6px; padding: 5px 7px; font-size: 10.5px; cursor: pointer;
        white-space: nowrap; overflow: hidden; text-overflow: ellipsis; text-align: left;
      }
      .sbtn:hover { border-color: #64b5f6; color: #eef2f7; }
      .status { margin-top: 7px; font-size: 11px; color: #7cc4ff; min-height: 14px; }
      .status.err { color: #f5b952; }
      .mfoot { margin-top: 8px; padding-top: 7px; border-top: 1px solid #252f40; display: flex; justify-content: center; }
      .hidebtn { background: transparent; border: none; color: #8c9aad; font-size: 10.5px; cursor: pointer; text-decoration: underline; padding: 2px 4px; }
      .hidebtn:hover { color: #eef2f7; }
    `;

    const svgIcon = `<svg viewBox="0 0 64 64" aria-hidden="true"><path d="M32,6 L32,40 L6,56 Z" fill="#a9d9ff"/><path d="M32,6 L58,56 L32,40 Z" fill="#7cc4ff"/><path d="M6,56 L32,40 L58,56 Z" fill="#3f86c4"/></svg>`;

    const wrap = document.createElement("div");
    wrap.className = "wrap";

    fab = document.createElement("button");
    fab.className = "fab";
    fab.type = "button";
    fab.title = "Baixar vídeo com Prisma Downloads";
    fab.innerHTML = `${svgIcon}<span>Baixar</span>`;
    fab.addEventListener("click", (e) => {
      e.stopPropagation();
      e.preventDefault();
      menuOpen = !menuOpen;
      menu.classList.toggle("open", menuOpen);
      if (menuOpen) refreshStreams();
    });

    menu = document.createElement("div");
    menu.className = "menu";
    menu.innerHTML = `
      <div class="mhead">
        <div class="mtitle">${svgIcon}<span>Prisma Downloads</span></div>
        <button class="mclose" type="button" title="Fechar">×</button>
      </div>
      <div class="qgrid"></div>
      <div class="streams"></div>
      <div class="status"></div>
      <div class="mfoot"><button class="hidebtn" type="button">Ocultar ícone sobre vídeos</button></div>
    `;
    menu.querySelector(".mclose").addEventListener("click", (e) => {
      e.stopPropagation();
      closeMenu();
    });
    menu.querySelector(".hidebtn").addEventListener("click", (e) => {
      e.stopPropagation();
      chrome.runtime.sendMessage({ type: "set_overlay_enabled", enabled: false });
      overlayEnabled = false;
      closeMenu();
      updatePosition();
    });

    const qgrid = menu.querySelector(".qgrid");
    for (const q of QUALITIES) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = q.code === "audio" ? "qbtn audio" : "qbtn";
      btn.innerHTML = q.tag
        ? `<span>${q.label}</span><span class="qtag">${q.tag}</span>`
        : `<span>${q.label}</span>`;
      btn.addEventListener("click", (e) => {
        e.stopPropagation();
        enqueueCurrentVideo(q.code);
      });
      qgrid.appendChild(btn);
    }

    streamsBox = menu.querySelector(".streams");
    statusEl = menu.querySelector(".status");

    wrap.appendChild(fab);
    wrap.appendChild(menu);
    shadow.appendChild(style);
    shadow.appendChild(wrap);
    parent.appendChild(host);
  }

  function closeMenu() {
    menuOpen = false;
    if (menu) menu.classList.remove("open");
  }

  function setStatus(msg, isErr = false) {
    if (!statusEl) return;
    statusEl.textContent = msg;
    statusEl.className = isErr ? "status err" : "status";
  }

  function refreshStreams() {
    if (!streamsBox) return;
    streamsBox.innerHTML = "";
    if (isVideoPageHost()) return;
    chrome.runtime.sendMessage({ type: "get_tab_media" }, (res) => {
      const items = res?.items || [];
      for (const it of items.slice(0, 3)) {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "sbtn";
        b.textContent = `Stream (${it.kind}): ${it.filename || it.url}`;
        b.title = it.url;
        b.addEventListener("click", (e) => {
          e.stopPropagation();
          enqueueUrl(it.url, it.kind === "DASH" ? "page" : undefined, it.filename, "best");
        });
        streamsBox.appendChild(b);
      }
    });
  }

  function enqueueUrl(url, kind, filename, quality) {
    setStatus("Enviando ao Prisma…", false);
    chrome.runtime.sendMessage(
      {
        type: "enqueue",
        payload: {
          url,
          kind,
          filename,
          referer: location.href,
          quality,
        },
      },
      (res) => {
        if (res?.ok) {
          setStatus("Adicionado à fila do Prisma!", false);
        } else {
          setStatus(res?.error || "Abra o Prisma Downloads.", true);
        }
      }
    );
  }

  function resolvePageVideoUrl() {
    const h = location.hostname.toLowerCase();
    const isIg = h === "instagram.com" || h.endsWith(".instagram.com") || h === "instagr.am";
    if (isIg && !/^\/(?:p|reels?|tv)\/[^/]+|^\/stories\/[^/]+\/[^/]+/i.test(location.pathname)) {
      const sel = 'a[href*="/p/"], a[href*="/reel/"], a[href*="/reels/"]';
      const link = activeVideo?.closest?.(sel) || activeVideo?.closest?.("article, [role='dialog']")?.querySelector?.(sel);
      if (link?.href) return link.href;
    }
    return location.href;
  }

  function enqueueCurrentVideo(quality) {
    if (isVideoPageHost()) {
      enqueueUrl(resolvePageVideoUrl(), "page", undefined, quality);
      return;
    }
    const src = activeVideo?.currentSrc || activeVideo?.src || "";
    if (src.startsWith("http://") || src.startsWith("https://")) {
      enqueueUrl(src, undefined, undefined, quality);
      return;
    }
    chrome.runtime.sendMessage({ type: "get_tab_media" }, (res) => {
      const items = res?.items || [];
      if (items.length > 0) {
        const best = items.find((x) => x.kind === "HLS" || x.kind === "VIDEO") || items[0];
        let name = best.filename;
        if (document.title && /^(master|index|playlist)(\.m3u8)?$|^videoplayback(\.\w+)?$|^midia$/i.test(name || "")) {
          name = `${document.title.replace(/[\\/:*?"<>|]/g, " ").trim().slice(0, 80)}.mp4`;
        }
        enqueueUrl(best.url, best.kind === "DASH" ? "page" : undefined, name, quality);
      } else {
        enqueueUrl(location.href, "page", undefined, quality);
      }
    });
  }

  function hideOverlay() {
    if (observedVideo && videoResizeObs) {
      videoResizeObs.unobserve(observedVideo);
      observedVideo = null;
    }
    activeVideo = null;
    if (isShown && shadow) {
      const wrap = shadow.querySelector(".wrap");
      if (wrap) wrap.classList.remove("show");
    }
    isShown = false;
  }

  function pickBestVideo() {
    const count = liveVideos.length;
    if (count === 0) return null;
    let best = null;
    let bestArea = 0;
    for (let i = 0; i < count; i++) {
      const v = liveVideos[i];
      const r = v.getBoundingClientRect();
      if (r.width < 180 || r.height < 120) continue;
      if (r.bottom < 0 || r.top > window.innerHeight || r.right < 0 || r.left > window.innerWidth) continue;
      const area = r.width * r.height;
      if (area <= bestArea) continue;
      const cs = getComputedStyle(v);
      if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) continue;
      bestArea = area;
      best = v;
    }
    return best;
  }

  function updatePosition() {
    if (!overlayEnabled || document.hidden || liveVideos.length === 0) {
      hideOverlay();
      return;
    }
    const targetParent = getOverlayParent();
    if (host && host.parentElement !== targetParent) {
      host.remove();
      host = null;
      isShown = false;
    }
    activeVideo = pickBestVideo();
    if (!activeVideo) {
      hideOverlay();
      return;
    }
    if (videoResizeObs && observedVideo !== activeVideo) {
      if (observedVideo) videoResizeObs.unobserve(observedVideo);
      videoResizeObs.observe(activeVideo);
      observedVideo = activeVideo;
    }
    ensureHost();
    if (!shadow) return;
    const wrap = shadow.querySelector(".wrap");
    if (!wrap) return;

    const r = activeVideo.getBoundingClientRect();
    const rightMargin = Math.max(8, window.innerWidth - r.right + 10);
    const topPos = Math.max(8, Math.min(window.innerHeight - 44, r.top + 10));
    wrap.style.top = `${Math.round(topPos)}px`;
    wrap.style.right = `${Math.round(rightMargin)}px`;
    if (!isShown) {
      wrap.classList.add("show");
      isShown = true;
    }
  }

  function scheduleUpdate() {
    if (rafId || !overlayEnabled || document.hidden) return;
    if (liveVideos.length === 0 && !isShown) return;
    rafId = requestAnimationFrame(() => {
      rafId = 0;
      updatePosition();
    });
  }

  chrome.storage.local.get({ showVideoOverlay: true }, (cfg) => {
    overlayEnabled = cfg.showVideoOverlay !== false;
    if (overlayEnabled && !document.hidden && liveVideos.length > 0) {
      updatePosition();
    }
  });

  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && changes.showVideoOverlay) {
      overlayEnabled = changes.showVideoOverlay.newValue !== false;
      if (!overlayEnabled) {
        closeMenu();
        hideOverlay();
      } else {
        scheduleUpdate();
      }
    }
  });

  document.addEventListener("click", (e) => {
    if (menuOpen && host && e.target !== host) closeMenu();
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
    } else if (overlayEnabled && liveVideos.length > 0) {
      scheduleUpdate();
    }
  });
  window.addEventListener("scroll", scheduleUpdate, { passive: true, capture: true });
  window.addEventListener("resize", scheduleUpdate, { passive: true });
  document.addEventListener("fullscreenchange", scheduleUpdate);

  const obs = new MutationObserver(() => {
    if (overlayEnabled && !document.hidden && (liveVideos.length > 0 || isShown)) {
      scheduleUpdate();
    }
  });
  if (document.documentElement) {
    obs.observe(document.documentElement, { childList: true, subtree: true });
  }
  function collectPageLinks() {
    const seen = new Set();
    const out = [];
    const extRe = /\.(zip|rar|7z|tar|gz|xz|iso|img|exe|msi|apk|pdf|epub|mp4|mkv|webm|mov|mp3|flac|m4a|wav|ogg|torrent|m3u8)(\?|#|$)/i;
    for (const a of document.querySelectorAll("a[href]")) {
      const href = (a.href || "").trim();
      if (!href || seen.has(href)) continue;
      const isMagnet = /^magnet:\?/i.test(href);
      const isHttp = /^https?:\/\//i.test(href);
      if (!isMagnet && (!isHttp || !extRe.test(href))) continue;
      seen.add(href);
      let label = (a.textContent || "").trim().replace(/\s+/g, " ");
      if (!label) {
        if (isMagnet) {
          const m = /[?&]dn=([^&]+)/i.exec(href);
          try {
            label = m ? decodeURIComponent(m[1].replace(/\+/g, " ")) : "Magnet torrent";
          } catch {
            label = "Magnet torrent";
          }
        } else {
          try {
            label = decodeURIComponent(href.split("?")[0].split("/").pop() || href);
          } catch {
            label = href;
          }
        }
      }
      out.push({
        url: href,
        label: label.slice(0, 90),
        kind: isMagnet ? "MAGNET" : href.toLowerCase().includes(".torrent") ? "TORRENT" : "LINK",
      });
      if (out.length >= 100) break;
    }
    return out;
  }

  chrome.runtime?.onMessage?.addListener((msg, _sender, sendResponse) => {
    if (window !== window.top) return;
    if (msg?.type === "get_page_video_url") {
      sendResponse({ url: resolvePageVideoUrl() });
    } else if (msg?.type === "collect_page_links") {
      sendResponse({ links: collectPageLinks() });
    }
  });
})();
