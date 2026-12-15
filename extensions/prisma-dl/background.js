const DEFAULT_PORT = 17890;
const MAX_MEDIA_PER_TAB = 25;

// Armazenado em `chrome.storage.session` (sobrevive à suspensão do service worker MV3).
async function getTabMedia(tabId) {
  const key = `tabMedia:${tabId}`;
  const res = await chrome.storage.session.get({ [key]: [] });
  return res[key] || [];
}

async function setTabMedia(tabId, list) {
  const key = `tabMedia:${tabId}`;
  await chrome.storage.session.set({ [key]: list });
  updateBadge(tabId, list.length);
}

async function getConfig() {
  const res = await chrome.storage.local.get({
    port: DEFAULT_PORT,
    token: "",
    autoCapture: true,
    minSizeKb: 256,
    videoQuality: "default",
  });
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

async function sendToPrisma(payload) {
  const cfg = await getConfig();
  if (!cfg.token) {
    throw new Error("Configure o token do Prisma na extensão.");
  }
  const cookie = payload.cookie || (await getCookiesHeader(payload.url));
  const quality = payload.quality || (cfg.videoQuality && cfg.videoQuality !== "default" ? cfg.videoQuality : undefined);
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
  const resp = await fetch(`http://127.0.0.1:${cfg.port}/enqueue`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Prisma-Token": cfg.token,
    },
    body: JSON.stringify(body),
  });
  const data = await resp.json().catch(() => ({}));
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

  const cfg = await getConfig();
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

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  try {
    if (info.menuItemId === "prisma-dl-link") {
      const targetUrl = info.linkUrl || info.srcUrl;
      if (targetUrl) {
        await sendToPrisma({ url: targetUrl, referer: tab?.url });
      }
    } else if (info.menuItemId === "prisma-dl-page" && tab?.url) {
      await sendToPrisma({ url: tab.url, kind: "page", referer: tab.url });
    }
  } catch (e) {
    console.warn("Prisma Downloads:", e);
  }
});

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg.type === "get_tab_media") {
    getTabMedia(msg.tabId)
      .then((items) => sendResponse({ items }))
      .catch(() => sendResponse({ items: [] }));
    return true;
  }
  if (msg.type === "enqueue") {
    sendToPrisma(msg.payload)
      .then((res) => sendResponse({ ok: true, res }))
      .catch((err) => sendResponse({ ok: false, error: err.message }));
    return true;
  }
  return false;
});
