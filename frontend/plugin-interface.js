import { node, text } from "./dom.js";
import { mountScope, mountScopeMeter } from "./plugin-scope.js";
import { mountSpectrum } from "./plugin-spectrum.js";
import { mountTruePeak } from "./plugin-true-peak.js";
import { mountTransferCurve } from "./plugin-transfer-curve.js";

const charts = new WeakMap();

export function pluginCategory(plugin) {
  return plugin.effect ? "DSP" : "Analyzer";
}

export function pluginDisplayName(plugin) {
  return plugin.instanceNumber == null ? plugin.name : `${plugin.name} #${plugin.instanceNumber}`;
}

function meterValue(value, unit) {
  return value == null ? "—" : `${Number(value.toFixed(2))}${unit ? ` ${unit}` : ""}`;
}

export function mountPluginInterface(panel, error, plugin, onChange, readPeakLevels, onAveraging) {
  charts.get(panel)?.dispose();
  charts.delete(panel);
  panel.replaceChildren();
  const scope = plugin.scope ? mountScope(panel, !onChange) : null;
  const spectrum = plugin.spectrum ? mountSpectrum(panel, {
    preview: !onChange,
    hasChannels: plugin.spectrumChannels,
    averaging: plugin.spectrumAveraging,
    onAveraging,
  }) : null;
  const truePeak = plugin.truePeak
    ? mountTruePeak(panel, plugin.meters.slice(0, 4).map((meter) => meter.label),
        readPeakLevels, plugin.peakHistogramBins)
    : null;
  const transferCurve = onChange && plugin.transferCurveControl != null
    ? mountTransferCurve(panel)
    : null;
  const chart = scope ?? spectrum ?? truePeak ?? transferCurve;
  if (chart) {
    charts.set(panel, chart);
  } else if (!plugin.meters.length && !plugin.controls.length) {
    panel.append(node("p", "plugin-interface-note", "This plugin has no meters or settings."));
  } else if (!onChange) {
    panel.append(node("p", "plugin-interface-note", "Activate this plugin to use its meters and settings."));
  }

  const meters = truePeak ? [] : plugin.meters.map((meter, index) => {
    if (scope) return mountScopeMeter(scope.meters, meter);

    const wrapper = node("div", "plugin-meter");
    const value = node("span", "plugin-value");
    const progress = node("meter");
    progress.id = `meter-${plugin.id}-${index}`;
    progress.min = meter.min;
    progress.max = meter.max;
    const label = node("label");
    label.htmlFor = progress.id;
    label.append(node("span", null, meter.label), value);
    wrapper.append(label, progress);
    panel.append(wrapper);
    return (reading) => {
      progress.value = reading ?? meter.min;
      text(value, meterValue(reading, meter.unit));
    };
  });
  const controls = plugin.controls.map((control, index) => {
    const wrapper = node("label", "plugin-control");
    if (control.checkbox) {
      const input = node("input");
      input.type = "checkbox";
      if (onChange) {
        input.addEventListener("change", () => onChange(index, Number(input.checked)));
      }
      wrapper.append(input, node("span", null, control.label));
      panel.append(wrapper);
      return { input };
    }
    if (control.choices?.length) {
      const input = node("select");
      for (const [value, label] of control.choices.entries()) {
        const option = node("option", null, label);
        option.value = value;
        input.append(option);
      }
      if (onChange) {
        input.addEventListener("change", () => onChange(index, Number(input.value)));
      }
      wrapper.append(node("span", null, control.label), input);
      if (spectrum?.toolbar) spectrum.toolbar.insertBefore(wrapper, spectrum.toolbar.lastElementChild);
      else if (plugin.name === "Variable Loudness" && control.label === "Filter") {
        panel.insertBefore(wrapper, panel.querySelector(".plugin-slider"));
      } else {
        panel.append(wrapper);
      }
      return { input };
    }
    const input = node("input");
    input.type = "range";
    input.min = control.min;
    input.max = control.max;
    input.step = control.step;
    input.setAttribute("aria-label", control.label);
    wrapper.classList.add("plugin-slider");
    const caption = node("span", "plugin-slider-caption");
    const value = node("span", "plugin-value");
    caption.append(node("span", null, control.label), value);
    if (onChange) {
      input.addEventListener("input", () => {
        text(value, meterValue(input.valueAsNumber, control.unit));
        onChange(index, input.valueAsNumber);
      });
    }
    wrapper.append(caption, input);
    panel.append(wrapper);
    return { input, value };
  });

  function update(current, { trace, spectrum: frame, peakHistogram, playing, transferCurve: points, transferRange } = {}) {
    error.hidden = !current.error;
    text(error, current.error ? `Bypassed · ${current.error}` : "");
    const live = playing && !current.error;
    spectrum?.update(live ? frame : null, Boolean(current.error));
    truePeak?.update(current.meters, peakHistogram);
    transferCurve?.update(points, live ? transferRange : null);
    if (!truePeak && (!scope || scope.update(trace, live))) {
      current.meters.forEach((meter, index) => meters[index](!scope || live ? meter.value : null));
    }
    current.controls.forEach((control, index) => {
      const { input, value } = controls[index];
      input.disabled = !onChange || Boolean(current.error);
      if (document.activeElement === input) return;
      if (control.checkbox) input.checked = control.value === 1;
      else input.value = control.value;
      if (value) text(value, meterValue(control.value, control.unit));
    });
  }
  update(plugin);
  return update;
}
