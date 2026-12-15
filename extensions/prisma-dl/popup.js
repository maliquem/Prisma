const $ = (id) => document.getElementById(id);

function fmtSize(b) {
  if (!b || b <= 0) return "";
  if (b >= 1 << 30) return `${(b / (1 << 30)).toFixed(1)} GB`;
  if (b >= 1 << 20) return `${(b / (1 << 20)).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(b / 1024))} KB`;
}

function fmtSpeed(bps) {
  if (!bps || bps < 1024) return "";
  if (bps >= 1 << 20) return `${(bps / (1 << 20)).toFixed(1)} MB/s`;
  return `${Math.round(bps / 1024)} KB/s`;
}

function setMsg(text, isErr = false) {
  const el = $("msg");
  el.textContent = text;
  el.style.color = isErr ? "#f5b952" : "#64b5f6";
}

async function pingAndJobs() {
  const cfg = await chrome.storage.local.get({ port: 17890, token: "", autoCapture: true });
  const pill = $("status-pill");
  if (!cfg.token) {
    pill.textContent = "Sem token";
    pill.className = "pill warn";
    return;
  }
  try {
    const r = await fetch(`http://127.0.0.1:${cfg.port}/ping`, {
      headers: { "X-Prisma-Token": cfg.token },
    });
    const d = await r.json();
    if (r.ok && d.ok) {
      pill.textContent = d.ytdlp ? "Prisma OK · yt-dlp" : "Prisma OK";
      pill.className = "pill ok";
    } else {
      pill.textContent = "Token inválido";
      pill.className = "pill warn";
      return;
    }

    const jr = await fetch(`http://127.0.0.1:${cfg.port}/jobs`, {
      headers: { "X-Prisma-Token": cfg.token },
    });
    const jd = await jr.json();
    renderJobs(jd.jobs || []);
  } catch {
    pill.textContent = "Prisma fechado";
    pill.className = "pill warn";
  }
}

function renderJobs(jobs) {
  const box = $("jobs-list");
  if (!jobs.length) {
    box.className = "list empty";
    box.textContent = "Sem tarefas na fila.";
    return;
  }
  box.className = "list";
  box.innerHTML = "";
  for (const j of jobs.slice(0, 6)) {
    const row = document.createElement("div");
    row.className = "item";
    const pct = j.total > 0 ? `${Math.round((j.done / j.total) * 100)}%` : fmtSize(j.done);
    const spd = fmtSpeed(j.speed_bps);
    const conns = j.conns > 0 ? ` · ×${j.conns}` : "";
    const info = document.createElement("div");
    info.className = "item-info";
    info.innerHTML = `<div class="item-name"></div><div class="item-sub"></div>`;
    info.querySelector(".item-name").textContent = j.filename;
    info.querySelector(".item-sub").textContent = `${j.state} · ${pct}${spd ? " · " + spd : ""}${conns}`;
    row.appendChild(info);
    box.appendChild(row);
  }
}

function renderMedia(items, tabUrl) {
  const box = $("media-list");
  if (!items.length) {
    box.className = "list empty";
    box.textContent = "Nenhum player/stream detectado ainda. Dê play no vídeo se necessário.";
    return;
  }
  box.className = "list";
  box.innerHTML = "";
  for (const it of items) {
    const row = document.createElement("div");
    row.className = "item";
    const info = document.createElement("div");
    info.className = "item-info";
    const nameEl = document.createElement("div");
    nameEl.className = "item-name";
    nameEl.textContent = it.filename || it.url;
    const subEl = document.createElement("div");
    subEl.className = "item-sub";
    const tag = document.createElement("span");
    tag.className = "tag";
    tag.textContent = it.kind;
    subEl.appendChild(tag);
    subEl.appendChild(document.createTextNode(fmtSize(it.size) || it.contentType || "stream"));
    info.appendChild(nameEl);
    info.appendChild(subEl);

    const btn = document.createElement("button");
    btn.className = "btn primary";
    btn.textContent = "Baixar";
    btn.onclick = async () => {
      btn.disabled = true;
      chrome.runtime.sendMessage(
        {
          type: "enqueue",
          payload: {
            url: it.url,
            filename: it.filename,
            referer: it.referer || tabUrl,
            kind: it.kind === "DASH" ? "page" : undefined,
          },
        },
        (res) => {
          btn.disabled = false;
          if (res?.ok) {
            setMsg("Enviado para o Prisma!");
            pingAndJobs();
          } else {
            setMsg(res?.error || "Falha ao enviar.", true);
          }
        }
      );
    };
    row.appendChild(info);
    row.appendChild(btn);
    box.appendChild(row);
  }
}

async function init() {
  const cfg = await chrome.storage.local.get({ token: "", autoCapture: true, videoQuality: "default" });
  $("token").value = cfg.token;
  $("auto-capture").checked = cfg.autoCapture;
  $("video-quality").value = cfg.videoQuality;

  $("save-token").onclick = async () => {
    await chrome.storage.local.set({ token: $("token").value.trim() });
    setMsg("Token salvo.");
    pingAndJobs();
  };

  $("auto-capture").onchange = async (e) => {
    await chrome.storage.local.set({ autoCapture: e.target.checked });
  };

  $("video-quality").onchange = async (e) => {
    await chrome.storage.local.set({ videoQuality: e.target.value });
  };

  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  $("dl-page").onclick = () => {
    if (!tab?.url) return;
    const q = $("video-quality").value;
    chrome.runtime.sendMessage(
      {
        type: "enqueue",
        payload: {
          url: tab.url,
          kind: "page",
          referer: tab.url,
          quality: q && q !== "default" ? q : undefined,
        },
      },
      (res) => {
        if (res?.ok) {
          setMsg("Página enviada para yt-dlp no Prisma!");
          pingAndJobs();
        } else {
          setMsg(res?.error || "Falha ao enviar.", true);
        }
      }
    );
  };

  if (tab?.id != null) {
    chrome.runtime.sendMessage({ type: "get_tab_media", tabId: tab.id }, (res) => {
      renderMedia(res?.items || [], tab.url);
    });
  }

  pingAndJobs();
  setInterval(pingAndJobs, 1200);
}

init();
