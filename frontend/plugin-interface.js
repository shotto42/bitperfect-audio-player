import { node, text } from "./dom.js";
import { mountScope, mountScopeMeter } from "./plugin-scope.js";

const scopes = new WeakMap();

export function pluginCategory(plugin) {
  return plugin.effect ? "DSP" : "Analyzer";
}

export function pluginDisplayName(plugin) {
  return plugin.instanceNumber == null ? plugin.name : `${plugin.name} #${plugin.instanceNumber}`;
}

function meterValue(value, unit) {
  return value == null ? "—" : `${Number(value.toFixed(2))}${unit ? ` ${unit}` : ""}`;
}

export function mountPluginInterface(panel, error, plugin, onChange) {
  scopes.get(panel)?.dispose();
  scopes.delete(panel);
  panel.replaceChildren();
  const scope = plugin.scope ? mountScope(panel, !onChange) : null;
  if (scope) {
    scopes.set(panel, scope);
  } else if (!plugin.meters.length && !plugin.controls.length) {
    panel.append(node("p", "plugin-interface-note", "This plugin has no meters or settings."));
  } else if (!onChange) {
    panel.append(node("p", "plugin-interface-note", "Activate this plugin to use its meters and settings."));
  }

  const meters = plugin.meters.map((meter, index) => {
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
    const input = node("input");
    input.type = "range";
    input.min = control.min;
    input.max = control.max;
    input.step = control.step;
    input.setAttribute("aria-label", control.label);
    const value = node("span", "plugin-value");
    if (onChange) {
      input.addEventListener("input", () => {
        text(value, meterValue(input.valueAsNumber, control.unit));
        onChange(index, input.valueAsNumber);
      });
    }
    wrapper.append(node("span", null, control.label), input, value);
    panel.append(wrapper);
    return { input, value };
  });

  function update(current, { trace, playing } = {}) {
    error.hidden = !current.error;
    text(error, current.error ? `Bypassed · ${current.error}` : "");
    const live = playing && !current.error;
    if (!scope || scope.update(trace, live)) {
      current.meters.forEach((meter, index) => meters[index](!scope || live ? meter.value : null));
    }
    current.controls.forEach((control, index) => {
      const { input, value } = controls[index];
      input.disabled = !onChange || Boolean(current.error);
      if (document.activeElement === input) return;
      input.value = control.value;
      text(value, meterValue(control.value, control.unit));
    });
  }
  update(plugin);
  return update;
}
