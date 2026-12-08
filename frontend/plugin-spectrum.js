import { node, text } from "./dom.js";
import { chartButtons } from "./plugin-scope.js";

const defaultFloorDb = -100;
const frequencyKneeKhz = 0.1;
const maxAveraging = 50;
const decibels = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });
const frequency = new Intl.NumberFormat(undefined, { maximumFractionDigits: 4 });
const binSpacingHz = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });

function logFloor(bitDepth) {
  if (bitDepth === 24) return -160;
  if (bitDepth === 16) return -140;
  return defaultFloorDb;
}

function tickStep(maximum, width) {
  const desired = maximum / Math.max(2, Math.floor(width / 62));
  const unit = 10 ** Math.floor(Math.log10(desired));
  return [1, 2, 5, 10].find((multiple) => multiple * unit >= desired) * unit;
}

function frequencyTicks(maximum, width, logAmount) {
  const ticks = [0];
  if (logAmount < 1) {
    const step = tickStep(maximum, width);
    for (let tick = step; tick < maximum; tick += step) ticks.push(tick);
  }
  if (logAmount > 0) {
    for (let decade = frequencyKneeKhz / 10; decade < maximum; decade *= 10) {
      for (const multiple of [1, 2, 5]) {
        const tick = decade * multiple;
        if (tick < maximum) ticks.push(tick);
      }
    }
  }
  return ticks.sort((a, b) => a - b);
}

function drawGrid(context, plot, axis, logarithmicAmplitude, floorDb) {
  const { left, top, width, height } = plot;
  const { maximum, logAmount, position } = axis;
  const bottom = top + height;
  const right = left + width;
  context.font = "11px ui-monospace, Consolas, monospace";
  context.fillStyle = "#9bb6ab";
  context.strokeStyle = "#304b42";
  context.textBaseline = "alphabetic";
  context.textAlign = "left";
  context.fillText(logarithmicAmplitude ? "dBFS" : "% FS", 8, 15);

  context.beginPath();
  context.textAlign = "right";
  context.textBaseline = "middle";
  const ticks = logarithmicAmplitude ? [0, floorDb / 4, floorDb / 2, floorDb * 0.75, floorDb] : [100, 75, 50, 25, 0];
  for (const [index, value] of ticks.entries()) {
    const y = top + height * index / 4;
    context.fillText(decibels.format(value), left - 7, y);
    context.moveTo(left, y);
    context.lineTo(right, y);
  }
  if (maximum > 0) {
    context.textBaseline = "top";
    context.textAlign = "center";
    let previousX = -Infinity;
    for (const tick of frequencyTicks(maximum, width, logAmount)) {
      const x = left + width * position(tick / maximum);
      if (tick !== 0 && right - x < 52) break;
      if (x - previousX < 48) continue;
      context.moveTo(x, top);
      context.lineTo(x, bottom);
      context.fillText(frequency.format(tick), x, bottom + 7);
      previousX = x;
    }
    context.moveTo(right, top);
    context.lineTo(right, bottom);
    context.textAlign = "right";
    context.fillText(`${frequency.format(maximum)} kHz`, right + 8, bottom + 7);
  }
  context.stroke();
}

function drawSpectrum(context, plot, bins, position, logarithmicAmplitude, floorDb) {
  const { left, top, width, height } = plot;
  const bottom = top + height;
  const binCount = bins.byteLength / 4;
  context.beginPath();
  for (let index = 0; index < binCount; index += 1) {
    const amplitude = bins.getFloat32(index * 4, true);
    const normalized = logarithmicAmplitude ? 1 - 20 * Math.log10(amplitude) / floorDb : amplitude;
    const level = Number.isNaN(normalized) ? 0 : Math.min(1, Math.max(0, normalized));
    // The stream omits DC. Bin 1 is the first point and the last bin is Nyquist.
    const x = left + width * position((index + 1) / binCount);
    const y = bottom - height * level;
    if (index === 0) context.moveTo(x, y);
    else context.lineTo(x, y);
  }
  context.strokeStyle = "#a9f5ce";
  context.shadowColor = "#3ade98";
  context.shadowBlur = 4;
  context.stroke();
  context.shadowBlur = 0;
}

function decodeBins(encoded) {
  const binary = atob(encoded);
  return Uint8Array.from(binary, (byte) => byte.charCodeAt(0)).buffer;
}

export function mountSpectrum(panel, { preview, hasChannels, averaging, onAveraging }) {
  const spectrum = node("section", "scope");
  spectrum.setAttribute("aria-label", "FFT spectrum");
  const screen = node("div", "scope-screen");
  const canvas = node("canvas");
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", "Amplitude by frequency");
  const idle = node("p", "scope-idle", preview ? "Activate to view the spectrum" : "Waiting for PCM");
  const binSpacing = node("p", "spectrum-bin-spacing");
  binSpacing.hidden = true;
  screen.append(canvas, idle, binSpacing);
  spectrum.append(screen);
  panel.append(spectrum);

  const context = canvas.getContext("2d");
  const bins = [];
  let logarithmicAmplitude = true;
  let logAmount = 0;
  let channel = 0;
  let frozen = false;
  let displayed;
  let latest;
  let averagingSlider;

  function draw() {
    const width = screen.clientWidth;
    const height = screen.clientHeight;
    if (width < 80 || height < 75) return;
    const scale = Math.min(window.devicePixelRatio || 1, 2);
    const pixelsWide = Math.round(width * scale);
    const pixelsHigh = Math.round(height * scale);
    if (canvas.width !== pixelsWide || canvas.height !== pixelsHigh) {
      canvas.width = pixelsWide;
      canvas.height = pixelsHigh;
    }
    context.setTransform(scale, 0, 0, scale, 0, 0);
    context.clearRect(0, 0, width, height);
    const margin = logarithmicAmplitude ? 58 : 39;
    const plot = { left: margin, top: 28, width: width - margin - 19, height: height - 58 };
    const maximum = displayed ? displayed.sampleRate / 2000 : 0;
    // log1p is nearly linear near DC and approaches log spacing above the knee.
    const range = maximum / frequencyKneeKhz;
    const logRange = Math.log1p(range);
    const axis = {
      maximum,
      logAmount,
      position: logAmount > 0 && range > 0
        ? (fraction) => (1 - logAmount) * fraction + logAmount * Math.log1p(fraction * range) / logRange
        : (fraction) => fraction,
    };
    const floorDb = logFloor(displayed?.bitDepth);
    drawGrid(context, plot, axis, logarithmicAmplitude, floorDb);
    if (bins[channel]) drawSpectrum(context, plot, bins[channel], axis.position, logarithmicAmplitude, floorDb);
  }

  function showLatest() {
    if (displayed?.bins === latest?.bins && displayed?.channelBins === latest?.channelBins &&
        displayed?.sampleRate === latest?.sampleRate && displayed?.bitDepth === latest?.bitDepth &&
        displayed?.binCount === latest?.binCount) return;
    if (displayed?.bins !== latest?.bins) {
      bins[0] = latest ? new DataView(decodeBins(latest.bins)) : undefined;
    }
    if (displayed?.channelBins !== latest?.channelBins || displayed?.binCount !== latest?.binCount) {
      const buffer = latest?.channelBins ? decodeBins(latest.channelBins) : undefined;
      const binBytes = bins[0]?.byteLength ?? 0;
      bins[1] = buffer ? new DataView(buffer, 0, binBytes) : undefined;
      bins[2] = buffer ? new DataView(buffer, binBytes, binBytes) : undefined;
    }
    displayed = latest;
    canvas.setAttribute("aria-label", bins[0]
      ? `Amplitude by frequency, ${bins[0].byteLength / 4} FFT bins`
      : "Amplitude by frequency");
    idle.hidden = Boolean(displayed);
    binSpacing.hidden = !displayed;
    if (displayed) {
      const hzPerBin = displayed.sampleRate / (2 * displayed.binCount);
      text(binSpacing, `${binSpacingHz.format(hzPerBin)} Hz per bin`);
    }
    draw();
  }

  const toolbar = preview ? null : node("div", "scope-toolbar");
  if (toolbar) {
    toolbar.append(chartButtons("Amplitude scale", [["Linear", "linear"], ["Log", "log"]], (mode) => {
      logarithmicAmplitude = mode === "log";
      draw();
    }, "log"));
    const frequencyScale = node("button", null, "Log frequency");
    frequencyScale.type = "button";
    frequencyScale.setAttribute("aria-pressed", "false");

    function setLogAmount(amount) {
      const next = Math.max(0, Math.min(1, amount));
      if (next === logAmount) return;
      logAmount = next;
      frequencyScale.setAttribute("aria-pressed", String(logAmount > 0));
      draw();
    }

    frequencyScale.addEventListener("click", () => setLogAmount(logAmount > 0 ? 0 : 1));
    screen.classList.add("spectrum-scale-control");
    screen.title = "Drag left for a linear frequency scale or right for a logarithmic scale";
    let drag;
    screen.addEventListener("pointerdown", (event) => {
      if (event.button !== 0 || drag) return;
      screen.setPointerCapture(event.pointerId);
      drag = { id: event.pointerId, x: event.clientX, distance: screen.clientWidth / 2 };
    });
    screen.addEventListener("pointermove", (event) => {
      if (event.pointerId !== drag?.id) return;
      setLogAmount(logAmount + (event.clientX - drag.x) / drag.distance);
      drag.x = event.clientX;
    });
    screen.addEventListener("lostpointercapture", (event) => {
      if (event.pointerId === drag?.id) drag = undefined;
    });
    toolbar.append(frequencyScale);
    if (hasChannels) {
      toolbar.append(chartButtons("Channels", [["Both", 0], ["Left", 1], ["Right", 2]], (index) => {
        channel = index;
        draw();
      }));
    }
    const actions = node("div", "scope-actions spectrum-actions");
    const freeze = node("button", null, "Freeze");
    freeze.type = "button";
    freeze.setAttribute("aria-pressed", "false");
    freeze.addEventListener("click", () => {
      frozen = !frozen;
      freeze.setAttribute("aria-pressed", String(frozen));
      if (!frozen) showLatest();
    });
    const averagingControl = node("label", "spectrum-averaging");
    const averagingValue = node("span", "spectrum-averaging-value");
    averagingSlider = node("input");
    averagingSlider.type = "range";
    averagingSlider.min = 0;
    averagingSlider.max = maxAveraging;
    averagingSlider.step = 1;
    averagingSlider.value = averaging ?? 0;
    averagingSlider.setAttribute("aria-label", "Averaging");
    function showAveraging() {
      const count = averagingSlider.valueAsNumber;
      text(averagingValue, count ? String(count) : "Off");
      averagingSlider.setAttribute("aria-valuetext", count ? `${count} ${count === 1 ? "spectrum" : "spectra"}` : "Off");
    }
    showAveraging();
    averagingSlider.addEventListener("input", showAveraging);
    averagingSlider.addEventListener("change", () => onAveraging(averagingSlider.valueAsNumber));
    averagingControl.append(node("span", null, "Averaging"), averagingSlider, averagingValue);
    actions.append(averagingControl, freeze);
    toolbar.append(actions);
    spectrum.prepend(toolbar);
  }
  const observer = new ResizeObserver(draw);
  observer.observe(screen);
  window.addEventListener("resize", draw);
  return {
    toolbar,
    dispose() {
      observer.disconnect();
      window.removeEventListener("resize", draw);
    },
    update(frame, disabled = false) {
      if (averagingSlider) averagingSlider.disabled = disabled;
      latest = frame;
      if (!frozen) showLatest();
    },
  };
}
