// BondLang: interfaz. Habla con el backend de Rust vía Tauri (window.__TAURI__).
"use strict";

const T = window.__TAURI__;
const invoke = T ? T.core.invoke : async () => { throw new Error("Abre esta pantalla dentro de la app BondLang."); };
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];

let cfg = null;
let running = false;
let devices = null;
let voices = [];
let transcriptFile = "";
let claudeBubble = null;
const lines = new Map(); // id → elemento

// ---------------- utilidades ----------------
const getPath = (o, p) => p.split(".").reduce((a, k) => (a == null ? a : a[k]), o);
function setPath(o, p, v) {
  const ks = p.split(".");
  const last = ks.pop();
  ks.reduce((a, k) => (a[k] ??= {}), o)[last] = v;
}
function status(msg, isErr = false) {
  const el = $("#status");
  el.textContent = msg;
  el.classList.toggle("err", isErr);
}
function result(el, msg, ok) {
  el.textContent = msg;
  el.className = "result " + (ok ? "ok" : "err");
}
async function busy(btn, fn) {
  btn.disabled = true;
  try { return await fn(); } finally { btn.disabled = false; }
}
let saveTimer;
function saveSoon() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => invoke("save_config", { config: cfg }).catch((e) => status(String(e), true)), 300);
}
const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

// ---------------- configuración ↔ formulario ----------------
function fillForm() {
  for (const el of $$("[data-path]")) {
    const v = getPath(cfg, el.dataset.path);
    if (el.type === "checkbox") el.checked = !!v;
    else if (el.tagName === "SELECT") ensureOption(el, v ?? "");
    else el.value = v ?? "";
  }
  updateOutputs();
}
function ensureOption(sel, v) {
  if (![...sel.options].some((o) => o.value === v)) {
    const o = new Option(v === "" ? "(predeterminado)" : v, v);
    sel.add(o);
  }
  sel.value = v;
}
function updateOutputs() {
  for (const o of $$("output[data-for]")) {
    const v = getPath(cfg, o.dataset.for);
    const path = o.dataset.for;
    o.textContent = path.endsWith("gain") ? Math.round(v * 100) + " %" : path.endsWith("speed") ? v.toFixed(2) + "×" : v;
  }
}
function bindForm() {
  for (const el of $$("[data-path]")) {
    el.addEventListener(el.type === "range" ? "input" : "change", () => {
      let v;
      if (el.type === "checkbox") v = el.checked;
      else if (el.type === "range" || el.type === "number") v = parseFloat(el.value);
      else v = el.value.trim();
      setPath(cfg, el.dataset.path, v);
      for (const twin of $$(`[data-path="${el.dataset.path}"]`)) if (twin !== el && twin.type !== "checkbox") twin.value = el.value;
      // Los idiomas son simétricos: lo que ellos hablan es a lo que se traduce tu voz.
      if (el.dataset.path === "inbound.from_lang") cfg.outbound.to_lang = v;
      if (el.dataset.path === "outbound.from_lang") cfg.inbound.to_lang = v;
      updateOutputs();
      saveSoon();
      if (running && el.type !== "range") showBanner("Cambiaste ajustes: detén e inicia de nuevo para aplicarlos.");
    });
  }
}

// ---------------- dispositivos ----------------
async function loadDevices() {
  devices = await invoke("list_devices");
  const mic = $("#sel-mic"), sink = $("#sel-sink");
  mic.innerHTML = "";
  sink.innerHTML = "";
  mic.add(new Option(`Predeterminado del sistema`, ""));
  sink.add(new Option(`Predeterminada del sistema`, ""));
  for (const d of devices.sources.filter((d) => !d.is_monitor && !d.is_bondlang)) mic.add(new Option(d.description || d.name, d.name));
  for (const d of devices.sinks.filter((d) => !d.is_bondlang)) sink.add(new Option(d.description || d.name, d.name));
  ensureOption(mic, cfg.devices.mic_source);
  ensureOption(sink, cfg.devices.headset_sink);
  // Linux: BondLang crea sus dispositivos. Mac: BlackHole; Windows: VB-CABLE (se instalan aparte).
  const canCreate = devices.can_create_virtual !== false;
  const driver = devices.virtual_driver || "BlackHole";
  $("#map-mic").textContent = devices.mic_label || "BondLang-Microfono";
  $("#map-call").textContent = devices.call_label || "BondLang-Llamada";
  $("#virtual-hint").hidden = !canCreate;
  $("#virtual-mac").hidden = canCreate || driver !== "BlackHole";
  $("#virtual-win").hidden = canCreate || driver !== "VB-CABLE";
  $("#btn-virtual").textContent = canCreate ? "Crear dispositivos" : `Comprobar ${driver}`;
  $("#linux-virtual").hidden = !canCreate;
  $("#streams-box").hidden = devices.can_move_streams === false;
  showVirtual(devices.virtual_ready);
}
function showVirtual(ready) {
  const p = $("#virtual-state");
  const ext = devices && devices.can_create_virtual === false;
  const driver = devices?.virtual_driver || "BlackHole";
  p.textContent = ready ? (ext ? `${driver} listo ✓` : "Listos ✓") : (ext ? `Falta ${driver}` : "No creados");
  p.className = "pill " + (ready ? "ok" : "");
}

async function loadStreams() {
  const ul = $("#streams");
  const list = await invoke("list_streams");
  ul.innerHTML = list.length ? "" : `<li class="hint">Ninguna app está sonando ahora. Pon la llamada y vuelve a mirar.</li>`;
  for (const s of list) {
    const li = document.createElement("li");
    li.innerHTML = `<span title="${esc(s.media)}">${esc(s.app || "App")} · ${esc(s.media)}</span>`;
    const b = document.createElement("button");
    b.className = "btn btn-small";
    b.textContent = s.in_call_sink ? "↩ a audífonos" : "→ BondLang";
    b.onclick = () => busy(b, async () => {
      await invoke("move_stream", { index: s.index, toCall: !s.in_call_sink, headsetSink: cfg.devices.headset_sink });
      await loadStreams();
    }).catch((e) => status(String(e), true));
    li.append(b);
    ul.append(li);
  }
}

// ---------------- motor de voz ----------------
const isLocal = () => cfg.engine !== "voicestudio";
function showEngineBoxes() {
  $("#local-box").hidden = !isLocal();
  // Con VoiceStudio como motor sus voces ya están en la lista: importar es solo para el motor local.
  $("#vs-import").hidden = !isLocal();
  $("#vs-box").hidden = isLocal();
  for (const el of $$(".sel-engine")) el.closest("label").hidden = isLocal();
}
function setPill(ok, text) {
  const pill = $("#server-pill");
  pill.textContent = text;
  pill.className = "pill " + (ok ? "ok" : "err");
}
async function testEngine() {
  return isLocal() ? testLocal() : testServer();
}
async function testServer() {
  try {
    const msg = await invoke("test_server", { server: cfg.server });
    result($("#test-result"), msg, true);
    setPill(true, "VoiceStudio ✓");
    if (/\bcpu\b/i.test(msg)) {
      showBanner("VoiceStudio corre en CPU: la voz clonada puede tardar decenas de segundos por frase. " +
        "Usa el motor local o un VoiceStudio con GPU NVIDIA.");
    }
    await Promise.all([loadVoices(), loadEngines()]);
  } catch (e) {
    result($("#test-result"), String(e), false);
    setPill(false, "VoiceStudio ✗");
  }
}
const fmtMb = (b) => (b / 1048576).toFixed(0);
let modelList = [];
async function loadModels() {
  modelList = await invoke("models_status", { config: cfg });
  const ul = $("#models");
  ul.innerHTML = "";
  for (const m of modelList) {
    const li = document.createElement("li");
    li.id = "model-" + m.id;
    li.className = m.installed ? "ok" : "";
    li.innerHTML = `<span><b>${esc(m.name)}</b> <span class="what">· ${esc(m.purpose)}</span></span>` +
      `<span class="st">${m.installed ? "✓ instalado" : `falta · ${m.size_mb} MB`}</span>`;
    li.title = (m.path ? m.path + " · " : "") + "Licencia: " + m.license;
    ul.append(li);
  }
  const missing = modelList.filter((m) => !m.installed);
  const btn = $("#btn-download");
  btn.hidden = !missing.length;
  btn.textContent = `⬇ Descargar lo que falta (${missing.reduce((a, m) => a + m.size_mb, 0)} MB)`;
  return missing;
}
function onModelProgress(p) {
  const st = $(`#model-${p.id} .st`);
  if (!st) return;
  if (p.error) { st.textContent = "error"; st.parentElement.className = "err"; st.title = p.error; }
  else if (p.installed) { st.textContent = "✓ instalado"; st.parentElement.className = "ok"; }
  else if (p.done >= p.total) st.textContent = "descomprimiendo…";
  else st.textContent = `${fmtMb(p.done)} / ${fmtMb(p.total)} MB · ${Math.floor((p.done / p.total) * 100)} %`;
}
async function downloadModels(btn) {
  const missing = modelList.filter((m) => !m.installed).map((m) => m.id);
  if (!missing.length) return;
  await busy(btn, async () => {
    status("Descargando modelos… puedes seguir usando la app.");
    try {
      await invoke("download_models", { config: cfg, ids: missing });
      status("Modelos listos.");
      await testLocal();
    } catch (e) { status(String(e), true); }
    await loadModels().catch(() => {});
  });
}
async function testLocal() {
  const out = $("#engine-result");
  try {
    const missing = await loadModels();
    if (missing.some((m) => m.id !== "tts-clone")) {
      result(out, "Faltan modelos: descárgalos con el botón de arriba.", false);
      setPill(false, "Motor local: faltan modelos");
      return;
    }
    result(out, "Cargando modelos…", true);
    const msg = await invoke("engine_health", { config: cfg });
    result(out, msg, true);
    setPill(true, "Motor local ✓");
    await loadVoices();
  } catch (e) {
    result(out, String(e), false);
    setPill(false, "Motor local ✗");
  }
}
async function loadVoices() {
  voices = await invoke("list_voices", { config: cfg });
  for (const sel of $$(".sel-voice")) {
    sel.innerHTML = "";
    const groups = { profile: "Perfiles (voces clonadas)", builtin: "Voces del motor" };
    for (const [kind, label] of Object.entries(groups)) {
      const g = document.createElement("optgroup");
      g.label = label;
      for (const v of voices.filter((v) => v.kind === kind)) g.append(new Option(v.name + (v.language && v.language !== "Auto" ? ` (${v.language})` : ""), v.id));
      if (g.children.length) sel.append(g);
    }
    ensureOption(sel, getPath(cfg, sel.dataset.path));
  }
}
async function loadEngines() {
  const engines = await invoke("list_translation_engines", { server: cfg.server });
  for (const sel of $$(".sel-engine")) {
    sel.innerHTML = "";
    sel.add(new Option("El activo en VoiceStudio", ""));
    for (const e of engines) sel.add(new Option(`${e.name}${e.ready ? "" : " — no disponible"}${e.active ? " (activo)" : ""}`, e.id));
    ensureOption(sel, getPath(cfg, sel.dataset.path));
  }
}

async function preview(dir, btn) {
  const d = cfg[dir];
  const text = dir === "outbound"
    ? "Hi! This is how I will sound on the call."
    : "Hola, así vas a escuchar las traducciones de la llamada.";
  status("Generando la voz…");
  await busy(btn, async () => {
    try {
      const ms = await invoke("preview_voice", {
        config: cfg, voice: d.voice, model: d.tts_model, language: d.to_lang, text,
      });
      status(`Primer audio en ${(ms / 1000).toFixed(1)} s`);
    } catch (e) { status(String(e), true); }
  });
}

async function cloneVoice(btn) {
  const out = $("#clone-result");
  await busy(btn, async () => {
    try {
      result(out, "Grabando… lee el texto en voz alta.", true);
      const v = await invoke("record_and_clone", {
        config: cfg,
        seconds: parseFloat($("#clone-secs").value) || 15,
        name: $("#clone-name").value.trim() || "Mi voz",
        refText: $("#clone-script").textContent.replace(/\s+/g, " ").trim(),
      });
      result(out, `Listo: «${v.name}». Ya está elegida como tu voz en inglés.`, true);
      cfg.outbound.voice = v.id;
      saveSoon();
      await loadVoices();
    } catch (e) { result(out, String(e), false); }
  });
}

// ---------------- importar voces de VoiceStudio ----------------
let vsProfiles = [];
async function listVsVoices(btn) {
  const out = $("#vs-result");
  await busy(btn, async () => {
    try {
      vsProfiles = await invoke("list_voicestudio_profiles", { server: cfg.server });
      const sel = $("#vs-voice");
      sel.innerHTML = "";
      for (const p of vsProfiles) {
        sel.add(new Option(p.name + (p.language ? ` · ${p.language}` : "") + (p.has_audio ? "" : " (sin grabación: VoiceStudio leerá una muestra)"), p.id));
      }
      $("#vs-pick").hidden = !vsProfiles.length;
      $("#vs-name").value = vsProfiles[0]?.name || "";
      result(out, vsProfiles.length ? `${vsProfiles.length} voz(es) en VoiceStudio.` : "VoiceStudio no tiene voces guardadas.", true);
    } catch (e) {
      $("#vs-pick").hidden = true;
      result(out, String(e), false);
    }
  });
}
async function importVsVoice(btn) {
  const out = $("#vs-result");
  await busy(btn, async () => {
    try {
      result(out, "Importando…", true);
      const v = await invoke("import_voicestudio_voice", {
        config: cfg,
        profileId: $("#vs-voice").value,
        name: $("#vs-name").value.trim(),
      });
      result(out, `Listo: «${v.name}». Ya está elegida como tu voz en inglés.`, true);
      cfg.outbound.voice = v.id;
      saveSoon();
      await loadVoices();
    } catch (e) { result(out, String(e), false); }
  });
}

// ---------------- llamadas guardadas: reproducir ----------------
let callData = { lines: [] };
let playLang = "es";
let playingAll = false;
let playingIdx = -1;
let playId = 0; // id de la grabación que suena (la reproduce la app, no el visor web)
let playQueue = false;
const endedEarly = new Map(); // fin que llegó antes de saber el id

async function loadCall() {
  const path = $("#claude-transcript").value;
  callData = path ? await invoke("load_call", { folder: cfg.transcript.folder, transcriptPath: path }) : { lines: [] };
  renderCall();
}
// Texto y audio de una frase en el idioma elegido (el original o la traducción).
function lineView(l) {
  const origLang = l.language || (l.dir === "outbound" ? cfg.outbound.from_lang : cfg.inbound.from_lang);
  const isOrig = origLang === playLang;
  return {
    isOrig,
    text: isOrig ? l.original : (l.translated || l.original),
    audio: isOrig ? l.audio_original : l.audio_translated,
  };
}
function renderCall() {
  const ul = $("#call-lines");
  ul.innerHTML = "";
  const lines = callData.lines || [];
  $("#btn-play-all").disabled = !lines.some((l) => lineView(l).audio);
  if (!lines.length) {
    ul.innerHTML = '<li class="empty">Esta llamada no tiene frases con audio guardado.</li>';
    return;
  }
  lines.forEach((l, i) => {
    const v = lineView(l);
    const li = document.createElement("li");
    li.className = "call-line " + l.dir + (i === playingIdx ? " playing" : "");
    li.innerHTML =
      `<button class="play" ${v.audio ? "" : "disabled"} title="${v.audio ? "Escuchar" : "Sin audio guardado en este idioma"}">${i === playingIdx ? "■" : "▶"}</button>` +
      `<div><div class="meta">${esc(l.time)} · ${l.dir === "outbound" ? "Tú" : "Ellos"} · ${v.isOrig ? "original" : "como se oyó traducido"}</div>` +
      `<div class="text">${esc(v.text)}</div></div>`;
    li.querySelector(".play").onclick = () => {
      if (i === playingIdx) return stopPlayback();
      resetPlayUi();
      playLine(i, false);
    };
    ul.append(li);
  });
}
function markPlaying(i) {
  playingIdx = i;
  $$("#call-lines .call-line").forEach((li, k) => {
    li.classList.toggle("playing", k === i);
    const b = li.querySelector(".play");
    if (b && !b.disabled) b.textContent = k === i ? "■" : "▶";
  });
  $$("#call-lines .call-line")[i]?.scrollIntoView({ block: "nearest" });
}
async function playLine(i, queue) {
  const lines = callData.lines || [];
  if (i >= lines.length) return stopPlayback();
  const v = lineView(lines[i]);
  if (!v.audio) return queue ? playLine(i + 1, true) : undefined;
  try {
    markPlaying(i);
    playQueue = queue;
    playId = await invoke("play_recording", {
      folder: cfg.transcript.folder,
      file: v.audio,
      device: cfg.devices.headset_sink || "",
    });
    if (endedEarly.has(playId)) onRecordingEnded({ id: playId, ok: endedEarly.get(playId) });
    endedEarly.clear();
  } catch (e) {
    status(String(e), true);
    stopPlayback();
  }
}
function onRecordingEnded({ id, ok }) {
  if (id !== playId) {
    if (id > playId) endedEarly.set(id, ok);
    return;
  }
  playId = 0;
  if (!ok) {
    status("No pude reproducir ese audio.", true);
    return stopPlayback();
  }
  if (playQueue && playingAll) playLine(playingIdx + 1, true);
  else resetPlayUi();
}
function resetPlayUi() {
  playingAll = false;
  $("#btn-play-all").textContent = "▶ Reproducir todo";
  markPlaying(-1);
}
function stopPlayback() {
  if (playingIdx >= 0 || playId) invoke("stop_recording").catch(() => {});
  playId = 0;
  resetPlayUi();
}
function togglePlayAll() {
  if (playingAll) return stopPlayback();
  resetPlayUi();
  playingAll = true;
  $("#btn-play-all").textContent = "■ Detener";
  playLine(0, true);
}
let callRefresh;
function refreshCallSoon() {
  // Si estás viendo la llamada en curso, se actualiza sola.
  if (!$("#panel-claude").classList.contains("active") || $("#claude-transcript").value !== transcriptFile || playingIdx >= 0) return;
  clearTimeout(callRefresh);
  callRefresh = setTimeout(() => loadCall().catch(() => {}), 800);
}

// ---------------- lector de transcripciones ----------------
let viewerPath = "";
// Markdown sencillo de las transcripciones → HTML (se escapa todo antes de dar formato).
function mdToHtml(md) {
  const inline = (t) => esc(t)
    .replace(/\*\*(.+?)\*\*/g, "<b>$1</b>")
    .replace(/(^|\s)_(.+?)_(?=\s|$|[.,;:])/g, "$1<i>$2</i>");
  const out = [];
  let entry = null;
  const close = () => { if (entry) { out.push(`<div class="entry">${entry.join("")}</div>`); entry = null; } };
  for (const raw of md.split("\n")) {
    const line = raw.trimEnd();
    if (!line) { close(); continue; }
    if (line.startsWith("# ")) { close(); out.push(`<h2>${inline(line.slice(2))}</h2>`); continue; }
    if (line === "---") { close(); out.push("<hr>"); continue; }
    let html;
    if (line.startsWith("> ")) html = `<blockquote>${inline(line.slice(2))}</blockquote>`;
    else {
      html = `<p>${inline(line)}</p>`
        .replace(/<b>(\[[^\]]+\] )Ellos/, '<b class="who-in">$1Ellos')
        .replace(/<b>(\[[^\]]+\] )Tú/, '<b class="who-out">$1Tú');
    }
    (entry ??= []).push(html);
  }
  close();
  return out.join("");
}
async function openViewer(path) {
  if (!path) {
    const list = await invoke("list_transcripts", { folder: cfg.transcript.folder });
    path = list[0]?.path || "";
  }
  if (!path) { status("Todavía no hay transcripciones: inicia una llamada.", true); return; }
  viewerPath = path;
  $("#viewer-file").textContent = path.split("/").pop() + (path === transcriptFile && running ? " · en curso" : "");
  await refreshViewer();
  $("#viewer").hidden = false;
  $("#viewer-close").focus();
}
async function refreshViewer() {
  const md = await invoke("read_transcript", { folder: cfg.transcript.folder, transcriptPath: viewerPath });
  const body = $("#viewer-body");
  const atBottom = body.scrollHeight - body.scrollTop - body.clientHeight < 60;
  body.innerHTML = mdToHtml(md) || '<p class="empty">Vacía.</p>';
  if (!/\*\*\[/.test(md)) body.insertAdjacentHTML("beforeend", '<p class="empty">Aún no hay frases.</p>');
  if (atBottom) body.scrollTop = body.scrollHeight;
}
function closeViewer() { $("#viewer").hidden = true; }
let viewerRefresh;
function refreshViewerSoon() {
  if ($("#viewer").hidden || viewerPath !== transcriptFile) return;
  clearTimeout(viewerRefresh);
  viewerRefresh = setTimeout(() => refreshViewer().catch(() => {}), 500);
}
async function viewerToCalls() {
  const path = viewerPath;
  closeViewer();
  $(".tab[data-tab=claude]").click();
  await loadTranscripts();
  $("#claude-transcript").value = path;
  stopPlayback();
  resetClaude();
  await loadCall();
}

// ---------------- Claude ----------------
async function loadTranscripts() {
  const sel = $("#claude-transcript");
  const prev = sel.value;
  const list = await invoke("list_transcripts", { folder: cfg.transcript.folder });
  sel.innerHTML = "";
  if (!list.length) sel.add(new Option("Aún no hay transcripciones: inicia una llamada", ""));
  for (const t of list) {
    const when = new Date(t.modified * 1000).toLocaleString("es", { dateStyle: "short", timeStyle: "short" });
    const live = t.path === transcriptFile ? "🔴 Llamada actual · " : "";
    sel.add(new Option(`${live}${when} · ${t.name}`, t.path));
  }
  if (prev && list.some((t) => t.path === prev)) sel.value = prev;
}
function bubble(cls, text) {
  const chat = $("#claude-chat");
  chat.querySelector(".hint")?.remove();
  const b = document.createElement("div");
  b.className = "bubble " + cls;
  b.textContent = text;
  chat.append(b);
  b.scrollIntoView({ block: "end" });
  return b;
}
async function askClaude(question) {
  question = question.trim();
  if (!question) return;
  if (!cfg.claude.api_key) {
    $("#claude-settings").open = true;
    bubble("err", "Primero pon tu clave de la API de Anthropic en «Conexión con Claude».");
    return;
  }
  const path = $("#claude-transcript").value;
  if (!path) { bubble("err", "Todavía no hay ninguna transcripción guardada."); return; }
  const btn = $("#btn-ask");
  btn.disabled = true;
  bubble("q", question);
  $("#claude-q").value = "";
  claudeBubble = bubble("a typing", "");
  try {
    const r = await invoke("ask_claude", { config: cfg.claude, transcriptPath: path, question });
    claudeBubble.textContent = r.text;
    $("#claude-usage").textContent =
      `Tokens: ${r.input_tokens} nuevos · ${r.cache_read_tokens} desde caché · ${r.output_tokens} de respuesta`;
  } catch (e) {
    claudeBubble.remove();
    bubble("err", String(e));
  } finally {
    claudeBubble?.classList.remove("typing");
    claudeBubble = null;
    btn.disabled = false;
  }
}
async function resetClaude() {
  await invoke("reset_claude").catch(() => {});
  $("#claude-chat").innerHTML = "";
  $("#claude-usage").textContent = "";
}

// ---------------- iniciar / detener ----------------
async function toggle() {
  const btn = $("#btn-start");
  await busy(btn, async () => {
    try {
      if (running) {
        await invoke("stop_engine");
        setRunning(false);
      } else {
        status("Conectando con VoiceStudio…");
        await invoke("save_config", { config: cfg });
        await invoke("start_engine", { config: cfg });
        setRunning(true);
        $("#banner").classList.add("hidden");
        loadDevices().catch(() => {});
      }
    } catch (e) {
      status(String(e), true);
      setRunning(false);
    }
  });
}
function setRunning(on) {
  running = on;
  const b = $("#btn-start");
  b.textContent = on ? "■ Detener" : "▶ Iniciar traducción";
  b.classList.toggle("running", on);
  if (!on) for (const d of ["inbound", "outbound"]) $("#meter-" + d).style.width = "0";
}
function showBanner(msg) {
  const b = $("#banner");
  b.textContent = msg;
  b.classList.remove("hidden");
}

// ---------------- eventos del motor ----------------
const STAGES = {
  transcribing: "escuchando…",
  translating: "traduciendo…",
  speaking_queued: "en cola",
  synthesizing: "generando voz…",
  playing: "sonando",
  done: "",
  skipped: "ignorado",
  error: "error",
};
function onEvent(ev) {
  switch (ev.type) {
    case "status": status(ev.message); break;
    case "error": status(ev.message, true); break;
    case "stopped": setRunning(false); status("Detenido." + (transcriptFile ? " Transcripción guardada." : "")); break;
    case "transcript_file":
      transcriptFile = ev.path;
      $("#btn-transcript").title = ev.path;
      status("Guardando la transcripción en " + ev.path);
      break;
    case "level": {
      const pct = Math.max(0, Math.min(100, ((ev.db + 60) / 60) * 100));
      const m = $("#meter-" + ev.dir);
      m.style.width = pct + "%";
      m.classList.toggle("speaking", ev.speaking);
      break;
    }
    case "line":
      renderLine(ev);
      if (["done", "skipped", "error"].includes(ev.stage)) { refreshCallSoon(); refreshViewerSoon(); }
      break;
    case "audio": refreshCallSoon(); break;
  }
}
function renderLine(ev) {
  const list = $("#lines-" + ev.dir);
  list.querySelector(".empty")?.remove();
  let li = lines.get(ev.id);
  if (!li) {
    li = document.createElement("li");
    li.className = "line";
    lines.set(ev.id, li);
    list.append(li);
    while (list.children.length > 80) { const first = list.firstElementChild; lines.forEach((v, k) => v === first && lines.delete(k)); first.remove(); }
  }
  const atBottom = list.scrollHeight - list.scrollTop - list.clientHeight < 60;
  li.classList.toggle("skipped", ev.stage === "skipped");
  li.classList.toggle("error", ev.stage === "error");
  const main = ev.translated || (ev.stage === "skipped" ? ev.original : "") || "…";
  const meta = [];
  if (STAGES[ev.stage]) meta.push(`<span class="stage">${STAGES[ev.stage]}</span>`);
  if (ev.language) meta.push(ev.language.toUpperCase());
  if (ev.stt_ms) meta.push(`texto ${(ev.stt_ms / 1000).toFixed(1)} s`);
  if (ev.translate_ms) meta.push(`traducción ${ev.translate_ms} ms`);
  if (ev.first_audio_ms) meta.push(`voz a los ${(ev.first_audio_ms / 1000).toFixed(1)} s`);
  if (ev.note) meta.push(esc(ev.note));
  li.innerHTML = `<div class="tr">${esc(main)}</div>` +
    (ev.translated && ev.original ? `<div class="orig">${esc(ev.original)}</div>` : "") +
    `<div class="meta">${meta.join(" · ")}</div>`;
  if (atBottom) list.scrollTop = list.scrollHeight;
}

// ---------------- arranque ----------------
function bindUi() {
  for (const t of $$(".tab")) {
    t.onclick = () => {
      $$(".tab").forEach((x) => x.classList.toggle("active", x === t));
      $$(".panel").forEach((p) => p.classList.toggle("active", p.id === "panel-" + t.dataset.tab));
    };
  }
  $("#btn-start").onclick = toggle;
  $("#btn-test").onclick = (e) => busy(e.target, testServer);
  $("#btn-engine-test").onclick = (e) => busy(e.target, testLocal);
  $("#btn-download").onclick = (e) => downloadModels(e.target);
  $("#sel-engine-kind").addEventListener("change", () => { showEngineBoxes(); testEngine(); });
  $("#btn-virtual").onclick = (e) => busy(e.target, async () => {
    try {
      devices = await invoke("setup_virtual_devices");
      showVirtual(devices.virtual_ready);
      status(devices.can_create_virtual === false ? `${devices.virtual_driver || "BlackHole"} está instalado.` : "Dispositivos virtuales creados.");
    }
    catch (err) { status(String(err), true); }
  });
  $("#btn-virtual-remove").onclick = (e) => busy(e.target, async () => {
    try { devices = await invoke("remove_virtual_devices"); showVirtual(devices.virtual_ready); status("Dispositivos virtuales quitados."); }
    catch (err) { status(String(err), true); }
  });
  $("#btn-devices").onclick = (e) => busy(e.target, () => loadDevices().catch((err) => status(String(err), true)));
  $("#btn-streams").onclick = (e) => busy(e.target, () => loadStreams().catch((err) => status(String(err), true)));
  $("#btn-reload-voices").onclick = (e) => busy(e.target, () => loadVoices().catch((err) => status(String(err), true)));
  $("#btn-clone").onclick = (e) => cloneVoice(e.target);
  $("#btn-vs-list").onclick = (e) => listVsVoices(e.target);
  $("#btn-vs-import").onclick = (e) => importVsVoice(e.target);
  $("#vs-voice").onchange = () => { $("#vs-name").value = vsProfiles.find((p) => p.id === $("#vs-voice").value)?.name || ""; };
  for (const b of $$("[data-preview]")) b.onclick = () => preview(b.dataset.preview, b);
  $("#btn-transcript").onclick = () => openViewer(transcriptFile).catch((e) => status(String(e), true));
  $("#btn-view-text").onclick = () => openViewer($("#claude-transcript").value).catch((e) => status(String(e), true));
  $("#viewer-close").onclick = closeViewer;
  $("#viewer-calls").onclick = () => viewerToCalls().catch((e) => status(String(e), true));
  $("#viewer").addEventListener("click", (e) => { if (e.target.id === "viewer") closeViewer(); });
  document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("#viewer").hidden) closeViewer(); });
  // La carpeta sí se abre en tu gestor de archivos.
  $("#btn-transcript-folder").onclick = () =>
    invoke("open_transcript", { folder: cfg.transcript.folder, file: null }).catch((e) => status(String(e), true));
  $(".tab[data-tab=claude]").addEventListener("click", () =>
    loadTranscripts().then(loadCall).catch((e) => status(String(e), true)));
  $("#claude-transcript").onchange = () => { stopPlayback(); resetClaude(); loadCall().catch((e) => status(String(e), true)); };
  $("#btn-play-all").onclick = togglePlayAll;
  for (const b of $$("#play-lang button")) {
    b.onclick = () => {
      playLang = b.dataset.lang;
      $$("#play-lang button").forEach((x) => x.classList.toggle("active", x === b));
      stopPlayback();
      renderCall();
    };
  }
  $("#btn-claude-reset").onclick = resetClaude;
  $("#btn-ask").onclick = () => askClaude($("#claude-q").value);
  $("#claude-q").addEventListener("keydown", (e) => {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); askClaude($("#claude-q").value); }
  });
  for (const c of $$(".chip")) {
    c.onclick = () => {
      if (c.dataset.q) return askClaude(c.dataset.q);
      const ta = $("#claude-q");
      ta.value = c.dataset.fill;
      ta.focus();
      ta.setSelectionRange(ta.value.indexOf("["), ta.value.indexOf("]") + 1);
    };
  }
}

const DEFAULT_CFG = {
  engine: "local",
  local: { threads: 2, models_dir: "", tts_steps: 4 },
  server: { url: "http://127.0.0.1:3900", api_key: "", pin: "" },
  devices: { mic_source: "", headset_sink: "", manage_virtual_devices: true },
  inbound: { enabled: true, from_lang: "en", to_lang: "es", only_from_lang: true, voice: "default", tts_model: "", speed: 1.1, translate_provider: "", passthrough_gain: 0.35, duck_gain: 0.12 },
  outbound: { enabled: true, from_lang: "es", to_lang: "en", only_from_lang: false, voice: "default", tts_model: "", speed: 1.0, translate_provider: "", passthrough_gain: 0, duck_gain: 0 },
  vad: { min_level_db: -48, margin_db: 10, start_ms: 100, silence_ms: 550, min_speech_ms: 300, max_utterance_ms: 9000, preroll_ms: 300 },
  transcript: { enabled: true, folder: "", save_audio: true, save_audio_others: false },
  claude: { api_key: "", model: "claude-opus-5-5", effort: "medium", my_name: "" },
};

async function init() {
  bindUi();
  if (!T) {
    cfg = structuredClone(DEFAULT_CFG);
    fillForm();
    bindForm();
    showEngineBoxes();
    showBanner("Vista previa: abre BondLang como app (npm run dev) para que funcione el audio.");
    return;
  }
  cfg = await invoke("get_config");
  fillForm();
  bindForm();
  await T.event.listen("vp-event", (e) => onEvent(e.payload));
  await T.event.listen("model-progress", (e) => onModelProgress(e.payload));
  await T.event.listen("recording-ended", (e) => onRecordingEnded(e.payload));
  await T.event.listen("claude-delta", (e) => {
    if (!claudeBubble) return;
    claudeBubble.textContent += e.payload;
    claudeBubble.scrollIntoView({ block: "end" });
  });
  setRunning(await invoke("engine_running"));
  invoke("transcript_folder", { folder: "" }).then((p) => ($("#transcript-folder").placeholder = p)).catch(() => {});
  loadDevices().catch((e) => status(String(e), true));
  showEngineBoxes();
  if (isLocal()) loadModels().then(() => loadVoices()).catch((e) => status(String(e), true));
  else testServer();
}

init();
