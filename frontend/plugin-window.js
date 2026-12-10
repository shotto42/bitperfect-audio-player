import { text } from "./dom.js";
import { mountPluginInterface, pluginCategory, pluginDisplayName } from "./plugin-interface.js";

const $ = (id) => document.getElementById(id);
const invoke = window.__TAURI__.core.invoke;
let update;
let scopeCursor;
let displayName;
let curvePreset;
let controlChange = Promise.resolve();
let averagingChange = Promise.resolve();
let peakHoldChange = Promise.resolve();

function showError(message) {
  $("plugin-window-error").hidden = !message;
  text($("plugin-window-error"), String(message || ""));
}

function changeControl(index, value) {
  controlChange = controlChange.then(() => invoke("set_plugin_window_param", { index, value })).catch(showError);
}

function changeAveraging(frames) {
  averagingChange = averagingChange.then(() => invoke("set_plugin_window_averaging", { frames })).catch(showError);
}

function changePeakHold(capture) {
  peakHoldChange = peakHoldChange.then(() => invoke("set_plugin_window_peak_hold", { capture })).catch(showError);
}

async function poll() {
  let delay = 100;
  try {
    const current = await invoke("plugin_window_state", { scopeCursor, curvePreset });
    if (!current) return;
    const { plugin, stage, playing } = current;
    const name = pluginDisplayName(plugin);
    if (name !== displayName) {
      displayName = name;
      text($("plugin-name"), name);
      document.title = `${name} — Bitstream`;
    }
    if (!update) {
      document.body.classList.toggle("scope-window", Boolean(plugin.scope || plugin.spectrum));
      document.body.classList.toggle("spectrum-window", Boolean(plugin.spectrum));
      document.body.classList.toggle("true-peak-window", Boolean(plugin.truePeak));
      update = mountPluginInterface($("plugin-interface"), $("plugin-error"), plugin, changeControl,
        () => invoke("plugin_window_peak_levels"), changeAveraging, changePeakHold);
    }
    if (current.trace) {
      const { generation, end } = current.trace;
      scopeCursor = { generation, end };
    }
    update(plugin, current);
    if (current.transferCurve) curvePreset = current.transferCurvePreset;
    if (plugin.scope && playing && !plugin.error) delay = 30;
    if (plugin.spectrum && playing && !plugin.error) delay = 25;
    text($("plugin-details"), `${pluginCategory(plugin)} · Stage ${stage}`);
    const status = $("plugin-window-status");
    status.hidden = Boolean(plugin.error);
    status.dataset.live = playing;
    text($("plugin-window-state"), playing ? "Live" : "Idle");
    showError("");
  } catch (error) {
    showError(error);
  }
  setTimeout(poll, delay);
}

poll();
