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

function getSelectedQuality() {
  const active = document.querySelector(".qopt.active");
  return active ? active.dataset.q : "best";
}

function setSelectedQuality(q) {
  for (const b of document.querySelectorAll(".qopt")) {
    b.classList.toggle("active", b.dataset.q === q);
  }
}

async function resolveConfig(forcePair = false) {
  const resp = await new Promise((resolve) => {
    chrome.runtime.sendMessage({ type: "get_config", forcePair }, resolve);
  });
  if (resp?.ok) return resp;
  return chrome.storage.local.get({
    port: 17890,
    token: "",
    autoCapture: true,
    showVideoOverlay: true,
    videoQuality: "best",
  });
}

async function pingAndJobs() {
  let cfg = await resolveConfig(false);
  const pill = $("status-pill");
  if (!cfg.token) {
    cfg = await resolveConfig(true);
  }
  if (!cfg.token) {
    pill.textContent = "Sem pareamento";
    pill.className = "pill warn";
    $("advanced-box").open = true;
    return;
  }
  if (document.activeElement !== $("token")) {
    $("token").value = cfg.token;
  }
  try {
    let r = await fetch(`http://127.0.0.1:${cfg.port}/ping`, {
      headers: { "X-Prisma-Token": cfg.token },
    });
    if (r.status === 401) {
      cfg = await resolveConfig(true);
      r = await fetch(`http://127.0.0.1:${cfg.port}/ping`, {
        headers: { "X-Prisma-Token": cfg.token },
      });
    }
    const d = await r.json();
    if (r.ok && d.ok) {
      pill.textContent = d.ytdlp ? "Prisma OK · yt-dlp" : "Prisma OK";
      pill.className = "pill ok";
    } else {
      pill.textContent = "Token inválido";
      pill.className = "pill warn";
      $("advanced-box").open = true;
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

function enqueue(payload, onDone) {
  chrome.runtime.sendMessage({ type: "enqueue", payload }, (res) => {
    if (res?.ok) {
      setMsg("Enviado para o Prisma!");
      pingAndJobs();
    } else {
      setMsg(res?.error || "Falha ao enviar.", true);
    }
    onDone?.();
  });
}

function preferredStreamName(it, tabTitle) {
  const n = it.filename || "";
  if (tabTitle && /^(master|index|playlist)(\.m3u8)?$|^videoplayback(\.\w+)?$|^midia$/i.test(n)) {
    const clean = tabTitle.replace(/[\\/:*?"<>|]/g, " ").trim().slice(0, 80);
    if (clean) return `${clean}${it.kind === "AUDIO" ? ".mp3" : ".mp4"}`;
  }
  return n || undefined;
}

function renderMedia(items, tabUrl, tabTitle) {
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
    btn.onclick = () => {
      btn.disabled = true;
      const q = getSelectedQuality();
      enqueue(
        {
          url: it.url,
          filename: preferredStreamName(it, tabTitle),
          referer: it.referer || tabUrl,
          kind: it.kind === "DASH" ? "page" : undefined,
          quality: q && q !== "default" ? q : undefined,
        },
        () => (btn.disabled = false)
      );
    };

    const audioBtn = document.createElement("button");
    audioBtn.className = "btn";
    audioBtn.textContent = "Áudio";
    audioBtn.title = "Baixar só áudio (MP3)";
    audioBtn.onclick = () => {
      audioBtn.disabled = true;
      enqueue(
        {
          url: it.url,
          filename: preferredStreamName(it, tabTitle),
          referer: it.referer || tabUrl,
          kind: it.kind === "DASH" ? "page" : undefined,
          quality: "audio",
        },
        () => (audioBtn.disabled = false)
      );
    };

    row.appendChild(info);
    row.appendChild(audioBtn);
    row.appendChild(btn);
    box.appendChild(row);
  }
}

function renderBatchLinks(links, tabUrl) {
  const box = $("batch-list");
  const sendBtn = $("batch-send");
  const toggleBtn = $("batch-toggle-all");
  if (!links.length) {
    box.className = "list empty";
    box.textContent = "Nenhum link de arquivo ou magnet encontrado nesta página.";
    sendBtn.disabled = true;
    sendBtn.textContent = "Baixar lote (0)";
    return;
  }
  box.className = "list";
  box.innerHTML = "";
  const checks = [];

  function syncBtn() {
    const count = checks.filter((c) => c.checked).length;
    sendBtn.textContent = `Baixar lote (${count})`;
    sendBtn.disabled = count === 0;
  }

  for (const lk of links) {
    const row = document.createElement("div");
    row.className = "item";
    const lbl = document.createElement("label");
    lbl.className = "batch-check";
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.dataset.url = lk.url;
    cb.dataset.kind = lk.kind;
    cb.onchange = syncBtn;
    checks.push(cb);

    const info = document.createElement("div");
    info.className = "item-info";
    const nameEl = document.createElement("div");
    nameEl.className = "item-name";
    nameEl.textContent = lk.label || lk.url;
    const subEl = document.createElement("div");
    subEl.className = "item-sub";
    const tag = document.createElement("span");
    tag.className = "tag";
    tag.textContent = lk.kind || "LINK";
    subEl.appendChild(tag);
    subEl.appendChild(document.createTextNode(lk.url.slice(0, 64)));
    info.appendChild(nameEl);
    info.appendChild(subEl);

    lbl.appendChild(cb);
    lbl.appendChild(info);
    row.appendChild(lbl);
    box.appendChild(row);
  }

  toggleBtn.onclick = () => {
    const allChecked = checks.every((c) => c.checked);
    for (const c of checks) c.checked = !allChecked;
    syncBtn();
  };

  sendBtn.onclick = () => {
    const selected = checks
      .filter((c) => c.checked)
      .map((c) => ({
        url: c.dataset.url,
        referer: tabUrl,
      }));
    if (!selected.length) return;
    sendBtn.disabled = true;
    chrome.runtime.sendMessage({ type: "enqueue_batch", items: selected }, (res) => {
      if (res?.ok) {
        setMsg(`${res.res?.count ?? selected.length} downloads enviados em lote!`);
        for (const c of checks) c.checked = false;
        pingAndJobs();
      } else {
        setMsg(res?.error || "Falha ao enviar lote.", true);
      }
      syncBtn();
    });
  };
  syncBtn();
}

async function init() {
  const cfg = await resolveConfig(true);
  $("token").value = cfg.token || "";
  $("auto-capture").checked = cfg.autoCapture !== false;
  $("video-overlay").checked = cfg.showVideoOverlay !== false;
  setSelectedQuality(cfg.videoQuality && cfg.videoQuality !== "default" ? cfg.videoQuality : "best");

  $("save-token").onclick = async () => {
    await chrome.storage.local.set({ token: $("token").value.trim() });
    setMsg("Token salvo.");
    pingAndJobs();
  };

  $("auto-capture").onchange = async (e) => {
    await chrome.storage.local.set({ autoCapture: e.target.checked });
  };

  $("video-overlay").onchange = async (e) => {
    await chrome.storage.local.set({ showVideoOverlay: e.target.checked });
  };

  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  for (const btn of document.querySelectorAll(".qopt")) {
    btn.onclick = async () => {
      const q = btn.dataset.q;
      setSelectedQuality(q);
      await chrome.storage.local.set({ videoQuality: q });
      if (!tab?.url) return;
      const pageUrl = await new Promise((resolve) => {
        if (tab.id == null) return resolve(tab.url);
        chrome.tabs.sendMessage(tab.id, { type: "get_page_video_url" }, { frameId: 0 }, (res) => {
          void chrome.runtime.lastError;
          resolve(res?.url || tab.url);
        });
      });
      enqueue({
        url: pageUrl,
        kind: "page",
        referer: tab.url,
        quality: q,
      });
    };
  }

  if (tab?.id != null) {
    chrome.runtime.sendMessage({ type: "get_tab_media", tabId: tab.id }, (res) => {
      renderMedia(res?.items || [], tab.url, tab.title);
    });
    chrome.tabs.sendMessage(tab.id, { type: "collect_page_links" }, { frameId: 0 }, (res) => {
      void chrome.runtime.lastError;
      renderBatchLinks(res?.links || [], tab.url);
    });
  }

  pingAndJobs();
  setInterval(pingAndJobs, 1200);
}

init();
