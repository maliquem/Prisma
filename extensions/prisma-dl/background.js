const DEFAULT_PORT = 17890;
const MAX_MEDIA_PER_TAB = 25;
const NATIVE_HOST = "com.prisma.downloads";

const ICON_PATHS = {
  16: "icons/icon16.png",
  32: "icons/icon32.png",
  48: "icons/icon48.png",
  128: "icons/icon128.png",
};

// Armazenado em `chrome.storage.session` (sobrevive à suspensão do service worker MV3).
async function getTabMedia(tabId) {
  if (tabId == null || tabId < 0) return [];
  const key = `tabMedia:${tabId}`;
  const res = await chrome.storage.session.get({ [key]: [] });
  return res[key] || [];
}

async function setTabMedia(tabId, list) {
  const key = `tabMedia:${tabId}`;
  await chrome.storage.session.set({ [key]: list });
  updateBadge(tabId, list.length);
}

async function readBundledConfig() {
  try {
    const r = await fetch(chrome.runtime.getURL("prisma-config.json"));
    if (!r.ok) return null;
    const d = await r.json();
    if (d && typeof d.token === "string" && d.token.length >= 16) {
      return { port: d.port || DEFAULT_PORT, token: d.token };
    }
  } catch {}
  return null;
}

async function readNativeConfig() {
  try {
    if (!chrome.runtime?.sendNativeMessage) return null;
    const resp = await chrome.runtime.sendNativeMessage(NATIVE_HOST, { cmd: "config" });
    if (resp && resp.ok && typeof resp.token === "string" && resp.token.length >= 16) {
      return { port: resp.port || DEFAULT_PORT, token: resp.token };
    }
  } catch {}
  return null;
}

async function getConfig(forcePair = false) {
  const res = await chrome.storage.local.get({
    port: DEFAULT_PORT,
    token: "",
    autoCapture: true,
    showVideoOverlay: true,
    minSizeKb: 256,
    videoQuality: "default",
  });
  if (!res.token || forcePair) {
    const paired = (await readNativeConfig()) || (await readBundledConfig());
    if (paired) {
      res.port = paired.port;
      res.token = paired.token;
      await chrome.storage.local.set({ port: paired.port, token: paired.token });
    }
  }
  return res;
}

async function getCookiesHeader(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    if (!cookies || !cookies.length) return "";
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

async function postBridge(cfg, path, body) {
  const resp = await fetch(`http://127.0.0.1:${cfg.port}${path}`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Prisma-Token": cfg.token,
    },
    body: JSON.stringify(body),
  });
  const data = await resp.json().catch(() => ({}));
  return { resp, data };
}

async function postEnqueue(cfg, body) {
  return postBridge(cfg, "/enqueue", body);
}

async function sendToPrisma(payload) {
  let cfg = await getConfig(false);
  if (!cfg.token) {
    throw new Error("Abra o Prisma e clique em 'Instalar extensão' (ou informe o token).");
  }
  const cookie = payload.cookie || (payload.url?.startsWith("http") ? await getCookiesHeader(payload.url) : "");
  const quality =
    payload.quality || (cfg.videoQuality && cfg.videoQuality !== "default" ? cfg.videoQuality : undefined);
  const body = {
    url: payload.url,
    mirrors: payload.mirrors || [],
    filename: payload.filename || undefined,
    referer: payload.referer || undefined,
    cookie: cookie || undefined,
    user_agent: navigator.userAgent,
    kind: payload.kind || undefined,
    quality,
  };

  let { resp, data } = await postEnqueue(cfg, body);
  if (resp.status === 401) {
    cfg = await getConfig(true);
    if (cfg.token) {
      ({ resp, data } = await postEnqueue(cfg, body));
    }
  }
  if (!resp.ok || !data.ok) {
    throw new Error(data.error || `HTTP ${resp.status}`);
  }
  return data;
}

async function sendBatchToPrisma(items) {
  let cfg = await getConfig(false);
  if (!cfg.token) {
    throw new Error("Abra o Prisma e clique em 'Instalar extensão' (ou informe o token).");
  }
  const qualityDefault = cfg.videoQuality && cfg.videoQuality !== "default" ? cfg.videoQuality : undefined;
  const prepared = [];
  for (const it of (items || []).slice(0, 200)) {
    if (!it?.url) continue;
    const cookie = it.cookie || (it.url.startsWith("http") ? await getCookiesHeader(it.url) : "");
    prepared.push({
      url: it.url,
      mirrors: it.mirrors || [],
      filename: it.filename || undefined,
      referer: it.referer || undefined,
      cookie: cookie || undefined,
      user_agent: navigator.userAgent,
      kind: it.kind || undefined,
      quality: it.quality || qualityDefault,
    });
  }
  if (!prepared.length) {
    throw new Error("Nenhum link selecionado.");
  }
  let { resp, data } = await postBridge(cfg, "/enqueue_batch", { items: prepared });
  if (resp.status === 401) {
    cfg = await getConfig(true);
    if (cfg.token) {
      ({ resp, data } = await postBridge(cfg, "/enqueue_batch", { items: prepared }));
    }
  }
  if (!resp.ok || !data.ok) {
    throw new Error(data.error || `HTTP ${resp.status}`);
  }
  return data;
}

function classifyMedia(url, headers) {
  const lowerUrl = url.split("?")[0].split("#")[0].toLowerCase();
  // Ignora fragmentos de segmento para não poluir a lista quando há .m3u8/.mpd.
  if (/\.(ts|m4s|aac|vtt|srt)$/.test(lowerUrl)) {
    return null;
  }
  let contentType = "";
  let contentLength = 0;
  for (const h of headers || []) {
    const name = h.name.toLowerCase();
    if (name === "content-type") contentType = (h.value || "").toLowerCase();
    if (name === "content-length") contentLength = parseInt(h.value || "0", 10) || 0;
  }

  let kind = null;
  if (lowerUrl.endsWith(".m3u8") || contentType.includes("mpegurl")) {
    kind = "HLS";
  } else if (lowerUrl.endsWith(".mpd") || contentType.includes("dash+xml")) {
    kind = "DASH";
  } else if (
    contentType.startsWith("video/") ||
    contentType.startsWith("audio/") ||
    /\.(mp4|webm|mkv|mov|mp3|m4a|flac)$/.test(lowerUrl)
  ) {
    // Evita pré-carregamentos minúsculos (< 64 KB) quando o servidor informa tamanho.
    if (contentLength > 0 && contentLength < 64 * 1024) return null;
    kind = contentType.startsWith("audio/") ? "AUDIO" : "VIDEO";
  }
  if (!kind) return null;

  const rawName = lowerUrl.split("/").pop() || "midia";
  let decodedName = rawName;
  try {
    decodedName = decodeURIComponent(rawName);
  } catch {}
  return {
    url,
    kind,
    contentType,
    size: contentLength,
    filename: decodedName.slice(0, 90),
    ts: Date.now(),
  };
}

function updateBadge(tabId, count) {
  if (tabId < 0) return;
  const text = count > 0 ? String(count) : "";
  chrome.action.setBadgeText({ tabId, text }).catch(() => {});
  if (text) {
    chrome.action.setBadgeBackgroundColor({ tabId, color: "#2b7de9" }).catch(() => {});
  }
}

chrome.webRequest.onHeadersReceived.addListener(
  async (details) => {
    if (details.tabId < 0 || !details.url.startsWith("http")) return;
    const item = classifyMedia(details.url, details.responseHeaders);
    if (!item) return;

    item.referer = details.initiator || "";
    const list = await getTabMedia(details.tabId);
    if (!list.some((x) => x.url === item.url)) {
      list.unshift(item);
      if (list.length > MAX_MEDIA_PER_TAB) list.pop();
      await setTabMedia(details.tabId, list);
    }
  },
  { urls: ["<all_urls>"], types: ["media", "xmlhttprequest", "other"] },
  ["responseHeaders"]
);

chrome.tabs.onRemoved.addListener((tabId) => {
  chrome.storage.session.remove(`tabMedia:${tabId}`).catch(() => {});
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (changeInfo.status === "loading" && changeInfo.url) {
    chrome.storage.session.remove(`tabMedia:${tabId}`).catch(() => {});
    updateBadge(tabId, 0);
  }
});

// Intercepta downloads comuns do navegador (se autoCapture estiver ligado e Prisma responder OK).
chrome.downloads.onCreated.addListener(async (item) => {
  const url = item.finalUrl || item.url || "";
  if (!url.startsWith("http://") && !url.startsWith("https://")) return;

  const cfg = await getConfig(false);
  if (!cfg.autoCapture || !cfg.token) return;
  if (item.fileSize > 0 && item.fileSize < cfg.minSizeKb * 1024) return;

  try {
    await sendToPrisma({
      url,
      filename: item.filename ? item.filename.split(/[\\/]/).pop() : undefined,
      referer: item.referrer || undefined,
    });
    await chrome.downloads.cancel(item.id);
    await chrome.downloads.erase({ id: item.id });
  } catch {
    // Se o Prisma estiver fechado ou recusar, deixa o navegador baixar normalmente.
  }
});

chrome.runtime.onInstalled.addListener(() => {
  getConfig(true).catch(() => {});
  chrome.action.setIcon({ path: ICON_PATHS }).catch(() => {});
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "prisma-dl-link",
      title: "Baixar com Prisma Downloads",
      contexts: ["link", "video", "audio"],
    });
    chrome.contextMenus.create({
      id: "prisma-dl-page",
      title: "Baixar vídeo desta página (yt-dlp)",
      contexts: ["page"],
    });
  });
});

chrome.runtime.onStartup?.addListener(() => {
  getConfig(true).catch(() => {});
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  try {
    if (info.menuItemId === "prisma-dl-link") {
      const targetUrl = info.linkUrl || info.srcUrl;
      if (targetUrl?.startsWith("blob:") && tab?.url) {
        await sendToPrisma({ url: tab.url, kind: "page", referer: tab.url });
      } else if (targetUrl) {
        await sendToPrisma({ url: targetUrl, referer: tab?.url });
      }
    } else if (info.menuItemId === "prisma-dl-page" && tab?.url) {
      await sendToPrisma({ url: tab.url, kind: "page", referer: tab.url });
    }
  } catch (e) {
    console.warn("Prisma Downloads:", e);
  }
});

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (msg.type === "get_tab_media") {
    const tabId = msg.tabId ?? sender.tab?.id;
    getTabMedia(tabId)
      .then((items) => sendResponse({ items }))
      .catch(() => sendResponse({ items: [] }));
    return true;
  }
  if (msg.type === "get_config") {
    getConfig(Boolean(msg.forcePair))
      .then((cfg) => sendResponse({ ok: true, port: cfg.port, token: cfg.token, autoCapture: cfg.autoCapture, showVideoOverlay: cfg.showVideoOverlay, videoQuality: cfg.videoQuality }))
      .catch(() => sendResponse({ ok: false }));
    return true;
  }
  if (msg.type === "set_overlay_enabled") {
    chrome.storage.local
      .set({ showVideoOverlay: Boolean(msg.enabled) })
      .then(() => sendResponse({ ok: true }))
      .catch(() => sendResponse({ ok: false }));
    return true;
  }
  if (msg.type === "enqueue") {
    sendToPrisma(msg.payload)
      .then((res) => sendResponse({ ok: true, res }))
      .catch((err) => sendResponse({ ok: false, error: err.message }));
    return true;
  }
  if (msg.type === "enqueue_batch") {
    sendBatchToPrisma(msg.items)
      .then((res) => sendResponse({ ok: true, res }))
      .catch((err) => sendResponse({ ok: false, error: err.message }));
    return true;
  }
  return false;
});
