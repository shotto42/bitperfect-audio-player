import { node, text } from "./dom.js";
import { mountPluginInterface, pluginCategory, pluginDisplayName } from "./plugin-interface.js";

const $ = (id) => document.getElementById(id);
const tau = window.__TAURI__;
const icons = {
  plus: '<path d="M12 5v14M5 12h14"/>',
  sliders: '<path d="M4 7h3m4 0h9M4 17h9m4 0h3"/><circle cx="9" cy="7" r="2"/><circle cx="15" cy="17" r="2"/>',
  speaker: '<path d="M4 9v6h4l5 4V5L8 9H4zm12 0a4 4 0 0 1 0 6m2-8a7 7 0 0 1 0 10"/>',
  signal: '<path d="M3 12h4l3-7 4 14 3-7h4"/>',
  back: '<path d="M19 12H5m7-7-7 7 7 7"/>',
  refresh: '<path d="M20 5v5h-5M4 19v-5h5m-4.4-3a7.7 7.7 0 0 1 13-4.7L20 9M4 15l2.4 2.7a7.7 7.7 0 0 0 13-4.7"/>',
  chevron: '<path d="m6 9 6 6 6-6"/>',
  trash: '<path d="M4 7h16M9 7V4h6v3m3 0-1 13H7L6 7m4 4v5m4-5v5"/>',
  music: '<path d="M9 18V6l11-2v12M9 9l11-2"/><ellipse cx="6" cy="18" rx="3" ry="2"/><ellipse cx="17" cy="16" rx="3" ry="2"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>',
  close: '<path d="m6 6 12 12M18 6 6 18"/>',
  previous: '<path d="M5 5h2v14H5zM19 5 8 12l11 7z" fill="currentColor" stroke="none"/>',
  next: '<path d="M17 5h2v14h-2zM5 5l11 7-11 7z" fill="currentColor" stroke="none"/>',
  play: '<path d="M9 5.2v13.6a.8.8 0 0 0 1.2.7l10-6.8a.8.8 0 0 0 0-1.4l-10-6.8a.8.8 0 0 0-1.2.7Z" fill="currentColor" stroke="none"/>',
  pause: '<rect x="7" y="5" width="4" height="14" rx="1" fill="currentColor" stroke="none"/><rect x="14" y="5" width="4" height="14" rx="1" fill="currentColor" stroke="none"/>',
  stop: '<rect x="6" y="6" width="12" height="12" rx="1.5" fill="currentColor" stroke="none"/>',
  grip: '<path d="M9 5h.01M15 5h.01M9 12h.01M15 12h.01M9 19h.01M15 19h.01" stroke-width="2.8"/>',
};

function icon(element, name) {
  if (element.dataset.drawnIcon === name) return;
  element.querySelector(":scope > svg")?.remove();
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.65");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  svg.innerHTML = icons[name];
  element.prepend(svg);
  element.dataset.drawnIcon = name;
}

for (const element of document.querySelectorAll("[data-icon]")) icon(element, element.dataset.icon);

function iconButton(name, label, className = "") {
  const button = node("button", `icon-button ${className}`);
  button.type = "button";
  button.setAttribute("aria-label", label);
  button.title = label;
  icon(button, name);
  return button;
}

function invoke(command, args) {
  if (!tau) return Promise.reject("Open Bitstream as a desktop app to use audio files and plugins.");
  return tau.core.invoke(command, args);
}

function notify(message) {
  if (!message) return;
  text($("notice-text"), String(message));
  $("notification").hidden = false;
}

function report(action) {
  return action.catch((error) => notify(error));
}

const pcmRate = $("dsd-pcm-rate");
const savedPcmRate = localStorage.getItem("dsdPcmRate");
const savedBackend = localStorage.getItem("pcmBackend");
if (Array.from(pcmRate.options).some((option) => option.value === savedPcmRate)) {
  pcmRate.value = savedPcmRate;
}

const state = {
  tracks: [],
  rows: new Map(),
  current: null,
  request: 0,
  consumedEnd: null,
  snapshot: { status: "idle", position: 0, plugins: [] },
  device: localStorage.getItem("audioOutput") || "",
  asioDevice: localStorage.getItem("asioDevice") || "",
  mixerDevice: localStorage.getItem("audioMixerOutput") || "",
  pcmBackend: ["asio", "mixer"].includes(savedBackend) ? savedBackend : "system",
  dsdMode: localStorage.getItem("dsdMode") || "pcm",
  dsdPcmRate: pcmRate.value,
  notice: null,
  importing: Promise.resolve(),
  nextTrackId: 0,
};

function clock(seconds) {
  if (!Number.isFinite(seconds)) return "—";
  const total = Math.max(0, Math.floor(seconds));
  const minutes = Math.floor(total / 60);
  const remainder = String(total % 60).padStart(2, "0");
  if (minutes < 60) return `${minutes}:${remainder}`;
  return `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, "0")}:${remainder}`;
}

function rate(hz) {
  return `${hz / 1000} kHz`;
}

function formatName(track) {
  return track.filename.toLowerCase().endsWith(".m4a") ? `M4A · ${track.codec}` : track.codec;
}

function queueIndex() {
  return state.tracks.findIndex((track) => track.id === state.current?.id);
}

function artist(track) {
  return track?.artist || track?.album || "";
}

function selectTrack(track) {
  if (state.current?.id === track?.id) return;
  state.current = track;
  $("cover").hidden = true;
  $("cover").removeAttribute("src");
  const title = $("track-title");
  text(title, track?.title || "Nothing playing");
  title.classList.toggle("has-track", Boolean(track));
  text($("track-artist"), track ? (track.artist || track.filename) : "Add a track to get started");
  text($("track-album"), track?.album || "");
  $("track-album").hidden = !track?.album;
  text($("track-codec"), track ? formatName(track) : "—");
  text($("track-rate"), track ? rate(track.sampleRate) : "—");
  text($("track-depth"), track?.bitDepth ? `${track.bitDepth}-bit` : "—");
  $("track-format").title = track ? `${track.channels} ${track.channels === 1 ? "channel" : "channels"}` : "";
  text($("footer-title"), track?.title || "No track selected");
  text($("footer-artist"), artist(track));
  if (track) {
    invoke("track_artwork", { path: track.path }).then((source) => {
      if (state.current?.id !== track.id || !source) return;
      $("cover").src = source;
      $("cover").hidden = false;
    }).catch(() => { /* Keep the default artwork. */ });
  }
  updateSelection();
}

function updateSelection() {
  for (const [id, row] of state.rows) {
    const active = id === state.current?.id;
    row.classList.toggle("active", active);
    if (active) row.querySelector(".queue-track").setAttribute("aria-current", "true");
    else row.querySelector(".queue-track").removeAttribute("aria-current");
  }
}

function createRow(track) {
  const row = node("li", "queue-item");
  row.dataset.id = track.id;
  const grip = iconButton("grip", "Reorder track (Up or Down)", "grip");
  grip.addEventListener("pointerdown", (event) => beginReorder(event, track.id, grip));
  grip.addEventListener("keydown", (event) => {
    const offset = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
    if (!offset) return;
    event.preventDefault();
    const from = state.tracks.findIndex((item) => item.id === track.id);
    moveTrack(from, from + offset);
    grip.focus();
  });
  const title = node("button", "queue-track");
  title.type = "button";
  title.title = track.filename;
  title.append(node("strong", null, track.title), node("span", null, artist(track) || track.filename));
  title.addEventListener("click", () => startTrack(track));
  const name = formatName(track);
  const depth = track.bitDepth ? ` · ${track.bitDepth}-bit` : "";
  const resolution = `${rate(track.sampleRate)}${depth}`;
  const format = node("span", "queue-format");
  format.append(node("span", null, name), node("span", null, resolution));
  format.title = `${name} · ${resolution} · ${track.channels} ch`;
  const remove = iconButton("close", `Remove ${track.title}`, "queue-remove");
  remove.addEventListener("click", () => removeTrack(track.id));
  row.append(grip, title, format, node("span", "queue-time", clock(track.duration ?? NaN)), remove);
  return row;
}

function renderQueue() {
  const tracks = state.tracks;
  const list = $("queue-list");
  const activeIds = new Set(tracks.map((track) => track.id));
  for (const [id, row] of state.rows) {
    if (!activeIds.has(id)) {
      row.remove();
      state.rows.delete(id);
    }
  }
  tracks.forEach((track, index) => {
    if (!state.rows.has(track.id)) state.rows.set(track.id, createRow(track));
    const row = state.rows.get(track.id);
    if (list.children[index] !== row) list.insertBefore(row, list.children[index] || null);
  });
  $("empty-queue").hidden = tracks.length > 0;
  $("queue-scroll").hidden = tracks.length === 0;
  $("clear-queue").disabled = tracks.length === 0;
  const seconds = tracks.reduce((sum, track) => sum + (track.duration || 0), 0);
  text($("queue-count"), `${tracks.length} ${tracks.length === 1 ? "track" : "tracks"}${seconds > 0 ? ` · ${clock(seconds)}` : ""}`);
  updateSelection();
  renderTransport();
}

function removeTrack(id) {
  if (state.current?.id === id) {
    if (state.snapshot.status !== "idle") control("stop");
    state.snapshot = { ...state.snapshot, status: "idle", position: 0 };
    selectTrack(null);
  }
  state.tracks = state.tracks.filter((track) => track.id !== id);
  renderQueue();
}

function moveTrack(from, to) {
  if (from === to || from < 0 || to < 0 || to >= state.tracks.length) return;
  const [track] = state.tracks.splice(from, 1);
  state.tracks.splice(to, 0, track);
  renderQueue();
}

function beginReorder(event, id, grip) {
  if (event.button !== 0 || state.tracks.length < 2) return;
  event.preventDefault();
  grip.focus();
  grip.setPointerCapture(event.pointerId);
  const row = state.rows.get(id);
  const bounds = $("queue-scroll");
  let destination = null;
  let after = false;
  let lastPointer = null;
  let scrollFrame = 0;
  row.classList.add("dragging");

  function updateDestination() {
    if (!lastPointer) return;
    const target = document.elementFromPoint(lastPointer.x, lastPointer.y)?.closest(".queue-item");
    if (destination) destination.classList.remove("destination-after", "destination-before");
    destination = target && target !== row ? target : null;
    if (destination) {
      const rect = destination.getBoundingClientRect();
      after = lastPointer.y >= (rect.top + rect.bottom) / 2;
      destination.classList.add(after ? "destination-after" : "destination-before");
    }
  }

  function autoScroll() {
    if (lastPointer) {
      const area = bounds.getBoundingClientRect();
      if (lastPointer.y < area.top + 44) bounds.scrollTop -= 9;
      if (lastPointer.y > area.bottom - 34) bounds.scrollTop += 9;
      updateDestination();
    }
    scrollFrame = requestAnimationFrame(autoScroll);
  }

  function move(pointer) {
    lastPointer = { x: pointer.clientX, y: pointer.clientY };
    updateDestination();
  }

  function finish(pointer) {
    cancelAnimationFrame(scrollFrame);
    row.classList.remove("dragging");
    destination?.classList.remove("destination-after", "destination-before");
    grip.removeEventListener("pointermove", move);
    grip.removeEventListener("pointerup", finish);
    grip.removeEventListener("lostpointercapture", finish);
    if (!destination || pointer.type !== "pointerup") return;
    const from = state.tracks.findIndex((track) => track.id === id);
    const before = state.tracks.findIndex((track) => track.id === Number(destination.dataset.id));
    const insertion = before + Number(after);
    moveTrack(from, insertion - Number(from < insertion));
    grip.focus();
  }

  grip.addEventListener("pointermove", move);
  grip.addEventListener("pointerup", finish);
  grip.addEventListener("lostpointercapture", finish);
  scrollFrame = requestAnimationFrame(autoScroll);
}

function ingest(paths) {
  if (!paths.length) return;
  state.importing = state.importing.then(async () => {
    let result;
    text($("queue-count"), "Scanning for audio…");
    try {
      result = await invoke("inspect_files", { paths });
      for (const track of result.tracks) {
        state.tracks.push({ ...track, id: ++state.nextTrackId });
      }
    } finally {
      renderQueue();
    }
    if (result.errors.length) notify(result.errors.join("\n"));
  }).catch((error) => notify(error));
}

async function pick() {
  try {
    ingest(await invoke("pick_files"));
  } catch (error) {
    notify(error);
  }
}

function startTrack(track) {
  if (!track) return;
  const requestId = ++state.request;
  state.snapshot = { ...state.snapshot, status: "opening", position: 0, route: null, error: null };
  selectTrack(track);
  renderTransport();
  invoke("play_track", {
    requestId, path: track.path, device: { id: selectedOutput(), pcmBackend: state.pcmBackend },
    dsdMode: state.dsdMode, asioDevice: state.asioDevice,
    dsdPcmRate: state.dsdPcmRate,
  }).catch((error) => {
    if (state.request !== requestId) return;
    state.snapshot = { ...state.snapshot, status: "error", error: String(error) };
    renderTransport();
    notify(error);
  });
}

function control(type, args = {}) {
  return report(invoke("playback_control", { requestId: state.request, action: { type, ...args } }));
}

function togglePlay() {
  const { status } = state.snapshot;
  if (status === "playing") control("pause");
  else if (status === "paused") control("resume");
  else if (status !== "opening") startTrack(state.current || state.tracks[0]);
}

function renderSignal(snapshot) {
  const route = state.current ? snapshot.route : null;
  let label = "Output idle";
  let mode = "idle";
  let detail = "";
  if (state.current && snapshot.status === "opening") label = "Opening audio output";
  if (state.current && snapshot.status === "error") {
    label = "Output error";
    mode = "error";
    detail = snapshot.error;
  }
  if (route) {
    const prefix = snapshot.status === "paused" ? "Paused · " : snapshot.status === "ended" ? "Last played · " : "";
    if (route.dsd?.mode === "native") {
      mode = "direct";
      label = prefix + "Native DSD";
      detail = `${route.dsd.rate / 1_000_000} MHz · Plugins bypassed`;
    } else if (route.dsd?.mode === "dop") {
      mode = "dop";
      label = prefix + "DoP";
      detail = `${rate(route.dsd.rate)} carrier · Verify DSD lock on your DAC · Plugins bypassed`;
    } else {
      mode = !route.direct ? "fallback" : snapshot.effectActive ? "effect" : "direct";
      const effect = snapshot.effectActive ? "DSP is processing the PCM signal." : "";
      const asio = route.backend === "ASIO";
      const mixer = !route.direct && !route.reason && !asio;
      if (route.dsd) {
        const conversion = asio ? " · ASIO conversion" : mixer ? " · OS mixer" : " · OS fallback";
        label = prefix + `DSD → PCM${!route.direct ? conversion : snapshot.effectActive ? " · DSP active" : ""}`;
        if (route.reason) mode = "fallback";
        const depth = asio && !route.direct ? "" : " / 24-bit PCM";
        detail = [`${rate(route.dsd.rate)}${depth}`, route.reason, effect].filter(Boolean).join(" · ");
      } else {
        const fallback = asio ? "ASIO PCM conversion" : mixer ? "OS audio mixer" : "OS audio fallback";
        label = prefix + { fallback, effect: "DSP active", direct: "Bit-perfect" }[mode];
        detail = route.reason || effect;
      }
    }
  }
  $("signal").dataset.mode = mode;
  $("signal").title = route?.device || "";
  text($("signal-label"), label);
  text($("signal-backend"), route?.backend || "");
  const detailElement = $("signal-detail");
  text(detailElement, detail || "");
  detailElement.hidden = !detail;
}

let seeking = false;

function renderTransport() {
  const { status, position } = state.snapshot;
  const current = state.current;
  const index = queueIndex();
  const duration = current?.duration || 0;
  const seek = $("seek");
  seek.disabled = !duration || !["playing", "paused", "ended"].includes(status);
  if (!seeking) {
    seek.max = duration || 1;
    seek.value = current ? Math.min(position, duration || position) : 0;
    text($("elapsed"), clock(current ? position : 0));
  }
  text($("duration"), current ? clock(current.duration ?? NaN) : "0:00");
  $("play").disabled = !state.tracks.length || status === "opening";
  $("play").setAttribute("aria-label", status === "playing" ? "Pause" : "Play");
  icon($("play"), status === "playing" ? "pause" : "play");
  $("previous").disabled = index < 0;
  $("next").disabled = index < 0 || index >= state.tracks.length - 1;
  $("stop").disabled = !current || status === "idle";
  renderSignal(state.snapshot);
}

async function refreshDevices(showError = true) {
  const [endpoints, drivers, mixerEndpoints] = await Promise.allSettled([
    invoke("audio_devices"), invoke("asio_devices"), invoke("mixer_devices"),
  ]);
  const system = $("system-devices");
  const asio = $("asio-devices");
  if (drivers.status === "fulfilled") {
    const options = (drivers.value ?? []).map(({ id, name }) => new Option(
      name.endsWith(" ASIO") ? name : `${name} · ASIO`, `asio:${id}`,
    ));
    if (drivers.value === null && state.pcmBackend === "asio") state.pcmBackend = "system";
    if (state.pcmBackend === "asio" && !options.some((option) => option.value === `asio:${state.asioDevice}`)) {
      options.push(new Option("Previous ASIO device · unavailable", `asio:${state.asioDevice}`));
    }
    asio.replaceChildren(...options);
    asio.hidden = !options.length;
  } else if (showError) notify(drivers.reason);
  if (mixerEndpoints.status === "fulfilled") {
    system.label = mixerEndpoints.value.directBackend;
    $("dsd-mode").querySelector('[value="dop"]').disabled = !mixerEndpoints.value.dopAvailable;
    renderEndpointOptions("mixer-devices", "mixer", mixerEndpoints.value.devices, state.mixerDevice, " · OS mixer");
  } else if (showError) notify(mixerEndpoints.reason);
  if (endpoints.status === "fulfilled") {
    const suffix = system.label === "System audio" ? "" : ` · ${system.label}`;
    renderEndpointOptions("system-devices", "system", endpoints.value, state.device, suffix);
  } else if (showError) notify(endpoints.reason);
  $("device").value = `${state.pcmBackend}:${state.pcmBackend === "asio" ? state.asioDevice : selectedOutput()}`;
  renderOutputOptions();
}

function renderEndpointOptions(group, backend, devices, selected, suffix) {
  const options = devices.map(({ id, name }) => new Option(`${name}${suffix}`, `${backend}:${id}`));
  if (selected && !devices.some(({ id }) => id === selected)) {
    options.push(new Option(`Previous output device · unavailable${suffix}`, `${backend}:${selected}`));
  }
  $(group).replaceChildren(new Option(`System default${suffix}`, `${backend}:`), ...options);
}

function selectedOutput() {
  return state.pcmBackend === "mixer" ? state.mixerDevice : state.device;
}

const pluginState = { available: [], active: [], directory: null, errors: [], previewId: null };
const availableRows = new Map();
const activeRows = new Map();

function pluginControl(type, params) {
  return report(invoke("plugin_control", { action: { type, ...params } }));
}

function createPluginEntry(plugin, active) {
  const row = node("li", active ? "plugin-entry chain-entry" : "plugin-entry");
  row.dataset.pluginId = plugin.id;
  row.dataset.effect = plugin.effect;
  icon(row, "grip");
  const title = node("button", "plugin-entry-body");
  title.type = "button";
  const heading = node("span", "plugin-entry-name");
  const number = node("span", "plugin-instance-number");
  heading.append(node("strong", null, plugin.name), number);
  const kind = node("span", "plugin-kind", pluginCategory(plugin));
  title.append(heading, kind);
  title.addEventListener("click", (event) => {
    if (event.detail === 0) openPlugin(plugin.id, active);
  });
  row.addEventListener("dblclick", (event) => {
    if (!event.target.closest(".plugin-entry-action")) openPlugin(plugin.id, active);
  });
  if (active) {
    title.setAttribute("aria-keyshortcuts", "Alt+ArrowUp Alt+ArrowDown");
    title.addEventListener("keydown", (event) => {
      if (!event.altKey || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
      event.preventDefault();
      const position = pluginState.active.findIndex((entry) => entry.id === plugin.id);
      if (event.key === "ArrowUp" && position > 0) {
        pluginControl("move", { id: plugin.id, before: pluginState.active[position - 1].id });
      } else if (event.key === "ArrowDown" && position < pluginState.active.length - 1) {
        pluginControl("move", { id: plugin.id, before: pluginState.active[position + 2]?.id ?? null });
      }
    });
  }
  const action = active
    ? iconButton("close", `Remove ${plugin.name} from the chain`, "plugin-entry-action")
    : iconButton("plus", `Activate ${plugin.name}`, "plugin-entry-action");
  action.addEventListener("click", () => {
    if (active) pluginControl("remove", { id: plugin.id });
    else pluginControl("activate", { id: plugin.id, before: null });
  });
  row.append(title, action);
  row.addEventListener("pointerdown", (event) => beginPluginDrag(event, row, plugin.id, heading.textContent, active));
  return { row, kind, title, action, number };
}

function renderPluginEntries(list, rows, plugins, active) {
  const ids = new Set(plugins.map((plugin) => plugin.id));
  for (const [id, entry] of rows) {
    if (!ids.has(id)) {
      entry.row.remove();
      rows.delete(id);
    }
  }
  const focused = list.contains(document.activeElement) ? document.activeElement : null;
  plugins.forEach((plugin, index) => {
    if (!rows.has(plugin.id)) rows.set(plugin.id, createPluginEntry(plugin, active));
    const { row, kind, title, action, number } = rows.get(plugin.id);
    const name = pluginDisplayName(plugin);
    const tooltip = `Double-click to open ${name}`;
    if (title.title !== tooltip) {
      title.title = tooltip;
      const label = active ? `Remove ${name} from the chain` : `Activate ${name}`;
      action.title = label;
      action.setAttribute("aria-label", label);
    }
    text(number, plugin.instanceNumber == null ? "" : ` #${plugin.instanceNumber}`);
    text(kind, plugin.error ? `${pluginCategory(plugin)} · Bypassed` : pluginCategory(plugin));
    row.dataset.bypassed = Boolean(plugin.error);
    if (list.children[index] !== row) list.insertBefore(row, list.children[index] || null);
  });
  if (focused && document.activeElement !== focused) focused.focus({ preventScroll: true });
}

function beginPluginDrag(event, row, id, name, active) {
  if (event.button !== 0 || event.target.closest(".plugin-entry-action")) return;
  const chain = $("chain-scroll");
  const pointer = event.pointerId;
  const origin = { x: event.clientX, y: event.clientY };
  const listeners = new AbortController();
  let position = origin;
  let preview = null;
  let target = null;
  let scrollFrame = 0;

  function updateTarget() {
    const overChain = chain.contains(document.elementFromPoint(position.x, position.y));
    const insertion = overChain && [...$("active-plugins").children].find((entry) => {
      const rect = entry.getBoundingClientRect();
      return entry !== row && position.y < rect.top + rect.height / 2;
    });
    const next = overChain ? (insertion || $("chain-output")) : null;
    if (target !== next) {
      target?.classList.remove("chain-insertion");
      target = next;
      target?.classList.add("chain-insertion");
    }
    chain.dataset.dropping = overChain;
  }

  function scroll() {
    if (target) {
      const bounds = chain.getBoundingClientRect();
      if (position.y < bounds.top + 26) chain.scrollTop -= 8;
      else if (position.y > bounds.bottom - 26) chain.scrollTop += 8;
      updateTarget();
    }
    scrollFrame = requestAnimationFrame(scroll);
  }

  function move(next) {
    if (next.pointerId !== pointer) return;
    position = { x: next.clientX, y: next.clientY };
    if (!preview) {
      if (Math.hypot(position.x - origin.x, position.y - origin.y) < 5) return;
      preview = node("div", "plugin-drag-preview", name);
      preview.setAttribute("aria-hidden", "true");
      document.body.append(preview);
      row.classList.add("plugin-source");
      scrollFrame = requestAnimationFrame(scroll);
    }
    next.preventDefault();
    preview.style.transform = `translate(${position.x + 12}px, ${position.y + 12}px)`;
    updateTarget();
  }

  function finish(end) {
    if (end.type !== "blur" && end.pointerId !== pointer) return;
    if (preview && end.type === "pointerup") {
      position = { x: end.clientX, y: end.clientY };
      updateTarget();
      if (target) {
        const before = target.dataset.pluginId ? Number(target.dataset.pluginId) : null;
        pluginControl(active ? "move" : "activate", { id, before });
      }
    }
    listeners.abort();
    cancelAnimationFrame(scrollFrame);
    preview?.remove();
    row.classList.remove("plugin-source");
    target?.classList.remove("chain-insertion");
    delete chain.dataset.dropping;
  }

  for (const type of ["pointerup", "pointercancel", "blur"]) {
    window.addEventListener(type, finish, { signal: listeners.signal });
  }
  window.addEventListener("pointermove", move, { signal: listeners.signal });
}

function openPlugin(id, active) {
  if (active) {
    report(invoke("open_plugin_window", { id }));
    return;
  }
  const plugin = pluginState.available.find((entry) => entry.id === id);
  if (!plugin || $("plugin-dialog").open) return;
  text($("plugin-dialog-title"), plugin.name);
  text($("plugin-dialog-kind"), pluginCategory(plugin));
  mountPluginInterface($("plugin-interface"), $("plugin-error"), plugin);
  pluginState.previewId = id;
  $("plugin-dialog").showModal();
}

function renderPlugins(snapshot) {
  pluginState.available = snapshot.availablePlugins;
  pluginState.active = snapshot.plugins;
  pluginState.directory = snapshot.pluginDirectory;
  pluginState.errors = snapshot.pluginCatalogErrors;
  $("plugin-count").hidden = !$("plugin-view").hidden || !pluginState.active.length;
  text($("plugin-count"), String(pluginState.active.length));
  if ($("plugin-view").hidden) return;
  renderPluginWorkspace(snapshot);
}

function renderPluginWorkspace(snapshot) {
  const directory = $("plugin-directory");
  directory.hidden = !pluginState.directory;
  directory.title = pluginState.directory || "";
  text(directory, pluginState.directory || "");
  const errors = $("plugin-catalog-errors");
  errors.hidden = !pluginState.errors.length;
  text(errors, pluginState.errors.join("\n"));
  $("plugin-empty").hidden = !pluginState.directory || pluginState.available.length !== 0 || !errors.hidden;
  $("chain-empty").hidden = pluginState.active.length !== 0;
  $("chain-scroll").dataset.playing = snapshot.status === "playing"
    && (!snapshot.route?.dsd || snapshot.route.dsd.mode === "pcm");
  renderPluginEntries($("available-plugins"), availableRows, pluginState.available, false);
  renderPluginEntries($("active-plugins"), activeRows, pluginState.active, true);

  if ($("plugin-dialog").open && !pluginState.available.some((plugin) => plugin.id === pluginState.previewId)) {
    $("plugin-dialog").close();
  }
}

function showPlugins(show) {
  if (show === !$("plugin-view").hidden) return;
  $("player-view").hidden = show;
  $("plugin-view").hidden = !show;
  $("add-files").hidden = show;
  $("plugin-count").hidden = show || !pluginState.active.length;
  text($("view-toggle-label"), show ? "Back to player" : "Plugins");
  icon($("plugins-button"), show ? "back" : "sliders");
  if (show) {
    $("plugins-title").focus();
    renderPluginWorkspace(state.snapshot);
  } else {
    $("plugin-dialog").close();
    $("plugins-button").focus();
  }
}

async function pollPlayer() {
  try {
    const snapshot = await invoke("playback_state");
    renderPlugins(snapshot);
    if (snapshot.notice && snapshot.notice[0] !== state.notice) {
      state.notice = snapshot.notice[0];
      notify(snapshot.notice[1]);
    }
    if (snapshot.requestId === state.request) {
      state.snapshot = snapshot;
      renderTransport();
      if (state.current && snapshot.status === "ended" && state.consumedEnd !== snapshot.requestId) {
        state.consumedEnd = snapshot.requestId;
        const following = state.tracks[queueIndex() + 1];
        if (following) startTrack(following);
        else control("releaseOutput");
      }
    }
  } catch (error) {
    notify(error);
  } finally {
    setTimeout(pollPlayer, 110);
  }
}

$("add-files").addEventListener("click", () => pick());
$("browse-files").addEventListener("click", () => pick());
$("plugins-button").addEventListener("click", () => showPlugins($("plugin-view").hidden));
$("activate-preview").addEventListener("click", () => {
  if (pluginState.previewId === null) return;
  pluginControl("activate", { id: pluginState.previewId, before: null });
  $("plugin-dialog").close();
});
$("plugin-dialog").addEventListener("close", () => {
  if (!$("plugin-dialog").open) pluginState.previewId = null;
});
$("dismiss-notice").addEventListener("click", () => { $("notification").hidden = true; });
$("cover").addEventListener("error", () => { $("cover").hidden = true; });
$("clear-queue").addEventListener("click", () => {
  if (state.current) control("stop");
  state.snapshot = { ...state.snapshot, status: "idle", position: 0 };
  state.tracks = [];
  selectTrack(null);
  renderQueue();
});
$("refresh-devices").addEventListener("click", () => refreshDevices());
$("device").addEventListener("change", (event) => {
  const value = event.target.value;
  if (!value) return;
  const separator = value.indexOf(":");
  const id = value.slice(separator + 1);
  state.pcmBackend = value.slice(0, separator);
  if (state.pcmBackend === "asio") {
    state.asioDevice = id;
    localStorage.setItem("asioDevice", id);
  } else if (state.pcmBackend === "mixer") {
    state.mixerDevice = id;
    localStorage.setItem("audioMixerOutput", id);
  } else {
    state.device = id;
    localStorage.setItem("audioOutput", id);
  }
  renderOutputOptions();
  localStorage.setItem("pcmBackend", state.pcmBackend);
  saveDsdMode();
  updateOutput();
});
if (!["pcm", "dop", "native"].includes(state.dsdMode)) state.dsdMode = "pcm";
// Older versions stored the PCM backend and native DSD device independently.
if (state.pcmBackend !== "mixer") {
  if (state.dsdMode === "native" && state.asioDevice) state.pcmBackend = "asio";
  if (state.dsdMode === "dop" || !state.asioDevice) state.pcmBackend = "system";
}
renderOutputOptions();

function renderOutputOptions() {
  const asio = state.pcmBackend === "asio";
  const system = state.pcmBackend === "system";
  const mode = $("dsd-mode");
  mode.querySelector('[value="native"]').hidden = !asio;
  const dop = mode.querySelector('[value="dop"]');
  dop.hidden = !system || !state.device || dop.disabled;
  if (system) {
    state.dsdMode = !dop.hidden && localStorage.getItem(`dsdMode:${state.device}`) === "dop" ? "dop" : "pcm";
  } else if (mode.querySelector(`[value="${state.dsdMode}"]`)?.hidden !== false) {
    state.dsdMode = "pcm";
  }
  mode.value = state.dsdMode;
  $("asio-settings").hidden = !asio;
  $("dsd-pcm-output").hidden = state.dsdMode !== "pcm";
}

function saveDsdMode() {
  localStorage.setItem("dsdMode", state.dsdMode === "dop" ? "pcm" : state.dsdMode);
}

function updateOutput() {
  if (state.current) control("outputSettings", {
    mode: state.dsdMode,
    device: selectedOutput(),
    asioDevice: state.asioDevice,
    pcmRate: state.dsdPcmRate,
    pcmBackend: state.pcmBackend,
  });
}

$("dsd-mode").addEventListener("change", (event) => {
  state.dsdMode = event.target.value;
  if (state.pcmBackend === "system" && state.device) {
    const key = `dsdMode:${state.device}`;
    if (state.dsdMode === "dop") localStorage.setItem(key, "dop");
    else localStorage.removeItem(key);
  }
  renderOutputOptions();
  saveDsdMode();
  updateOutput();
});
pcmRate.addEventListener("change", (event) => {
  state.dsdPcmRate = event.target.value;
  localStorage.setItem("dsdPcmRate", state.dsdPcmRate);
  updateOutput();
});
$("asio-settings").addEventListener("click", () => {
  report(invoke("asio_settings", { device: state.asioDevice }));
});
$("play").addEventListener("click", togglePlay);
$("stop").addEventListener("click", () => control("stop"));
$("next").addEventListener("click", () => startTrack(state.tracks[queueIndex() + 1]));
$("previous").addEventListener("click", () => {
  const index = queueIndex();
  if (index >= 0) startTrack(state.tracks[state.snapshot.position > 3 ? index : Math.max(0, index - 1)]);
});
$("seek").addEventListener("input", (event) => {
  seeking = true;
  text($("elapsed"), clock(Number(event.target.value)));
});
$("seek").addEventListener("change", (event) => {
  seeking = false;
  control("seek", { seconds: Number(event.target.value) });
});
$("seek").addEventListener("pointercancel", () => { seeking = false; });
document.addEventListener("keydown", (event) => {
  if ($("plugin-dialog").open) return;
  if (event.key === "Escape") showPlugins(false);
  if (event.key.toLowerCase() === "o" && (event.ctrlKey || event.metaKey) && $("plugin-view").hidden) {
    event.preventDefault();
    pick();
  }
  if (event.code === "Space" && !event.repeat && !event.target.closest("button, input, select")) {
    event.preventDefault();
    togglePlay();
  }
});

renderQueue();
if (tau) {
  report(invoke("aac_enabled").then((enabled) => {
    $("aac-format").hidden = !enabled;
  }));
  refreshDevices(false);
  pollPlayer();
  report(tau.webview.getCurrentWebview().onDragDropEvent(({ payload }) => {
    $("drop-overlay").hidden = !["enter", "over"].includes(payload.type);
    if (payload.type === "drop") ingest(payload.paths);
  }));
}
