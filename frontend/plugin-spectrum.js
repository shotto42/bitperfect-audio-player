import { node, text } from "./dom.js";
import { chartButtons } from "./plugin-scope.js";

const defaultFloorDb = -100;
const defaultSpectrumFormat = { sampleRate: 44100, bitDepth: 16 };
const logAmplitudeMargin = 58;
const frequencyKneeKhz = 0.1;
const maxAveraging = 50;
const decibels = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });
const frequency = new Intl.NumberFormat(undefined, { maximumFractionDigits: 4 });
const binSpacingHz = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });
const markerFrequency = new Intl.NumberFormat(undefined, { minimumFractionDigits: 3, maximumFractionDigits: 3 });
const markerLevel = new Intl.NumberFormat(undefined, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
const spectrumColor = "#a9f5ce";
const peakColor = "#f5b64e";

function logFloor(bitDepth) {
  if (bitDepth === 24) return -160;
  if ((bitDepth ?? 16) === 16) return -140;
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

function amplitudePosition(warp) {
  if (warp === 0) return (fraction) => fraction;
  const stretch = Math.abs(warp);
  const expandTop = warp > 0;
  const range = 9;
  const logRange = Math.log1p(range);
  // Reflect the same logarithmic curve to expand either end of the dB range.
  return (fraction) => {
    const distance = expandTop ? fraction : 1 - fraction;
    const offset = stretch * (Math.log1p(range * distance) / logRange - distance);
    return expandTop ? fraction + offset : fraction - offset;
  };
}

function logAmplitudeTicks(floorDb, height, position) {
  const ticks = [{ value: 0, fraction: 0 }, { value: floorDb, fraction: 1 }];
  const minimumGap = Math.max(15, height / 7);
  // Prefer quarter-range labels, then fill the gaps opened by stretching.
  for (const step of [1 / 2, 1 / 4, 1 / 8, 1 / 16]) {
    for (let level = step; level < 1; level += 2 * step) {
      const fraction = position(level);
      if (ticks.every((tick) => Math.abs(tick.fraction - fraction) * height >= minimumGap)) {
        ticks.push({ value: floorDb * level, fraction });
      }
    }
  }
  return ticks;
}

function drawGrid(context, plot, frequencyAxis, amplitudeAxis) {
  const { left, top, width, height } = plot;
  const { maximum, logAmount, position } = frequencyAxis;
  const { logarithmic, floorDb, position: positionAmplitude } = amplitudeAxis;
  const bottom = top + height;
  const right = left + width;
  context.font = "11px ui-monospace, Consolas, monospace";
  context.fillStyle = "#9bb6ab";
  context.strokeStyle = "#304b42";
  context.textBaseline = "alphabetic";
  context.textAlign = "left";
  context.fillText(logarithmic ? "dBFS" : "% FS", 8, 15);

  context.beginPath();
  context.textAlign = "right";
  context.textBaseline = "middle";
  const ticks = logarithmic
    ? logAmplitudeTicks(floorDb, height, positionAmplitude)
    : [100, 75, 50, 25, 0].map((value) => ({ value, fraction: 1 - value / 100 }));
  for (const { value, fraction } of ticks) {
    const y = top + height * fraction;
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

function amplitudeToDb(amplitude) {
  return 20 * Math.log10(amplitude);
}

function spectrumY(plot, amplitudeAxis, amplitude) {
  const { logarithmic, floorDb, position } = amplitudeAxis;
  const normalized = logarithmic ? amplitudeToDb(amplitude) / floorDb : 1 - amplitude;
  const level = Number.isNaN(normalized) ? 1 : Math.min(1, Math.max(0, normalized));
  return plot.top + plot.height * position(level);
}

function drawSpectrum(context, plot, bins, positionFrequency, amplitudeAxis, color, glow) {
  const { left, width } = plot;
  const binCount = bins.byteLength / 4;
  context.beginPath();
  for (let index = 0; index < binCount; index += 1) {
    const amplitude = bins.getFloat32(index * 4, true);
    // The stream omits DC. Bin 1 is the first point and the last bin is Nyquist.
    const x = left + width * positionFrequency((index + 1) / binCount);
    const y = spectrumY(plot, amplitudeAxis, amplitude);
    if (index === 0) context.moveTo(x, y);
    else context.lineTo(x, y);
  }
  context.strokeStyle = color;
  context.shadowColor = glow;
  context.shadowBlur = 4;
  context.stroke();
  context.shadowBlur = 0;
}

function frequencyFraction(axis, position) {
  if (axis.logAmount === 0) return position;
  // The blend of linear and logarithmic spacing is monotonic.
  let low = 0;
  let high = 1;
  for (let step = 0; step < 24; step += 1) {
    const middle = (low + high) / 2;
    if (axis.position(middle) < position) low = middle;
    else high = middle;
  }
  return (low + high) / 2;
}

function spectrumPoint(bins, plot, frequencyAxis, amplitudeAxis, position, fraction) {
  const binCount = bins.byteLength / 4;
  if (position < frequencyAxis.position(1 / binCount)) return;
  const left = Math.max(1, Math.floor(fraction * binCount));
  const right = Math.min(binCount, left + 1);
  const start = frequencyAxis.position(left / binCount);
  const end = frequencyAxis.position(right / binCount);
  const mix = left === right ? 0 : Math.max(0, Math.min(1, (position - start) / (end - start)));
  const a = bins.getFloat32((left - 1) * 4, true);
  const b = bins.getFloat32((right - 1) * 4, true);
  const y0 = spectrumY(plot, amplitudeAxis, a);
  const y1 = spectrumY(plot, amplitudeAxis, b);
  // Match the straight segment drawn between bins in the selected axis scales.
  const db = amplitudeAxis.logarithmic && a > 0 && b > 0
    ? (1 - mix) * amplitudeToDb(a) + mix * amplitudeToDb(b)
    : amplitudeToDb((1 - mix) * a + mix * b);
  return { y: y0 + mix * (y1 - y0), level: `${markerLevel.format(db)} dBFS` };
}

function drawMeasurement(context, plot, x, y, khz, live, peak) {
  context.beginPath();
  context.moveTo(x, plot.top);
  context.lineTo(x, plot.top + plot.height);
  context.strokeStyle = "#9bb6ab80";
  context.stroke();

  const rows = [{ label: `${markerFrequency.format(khz)} kHz`, color: "#e0eee6" }];
  if (live) rows.push({ label: live.level, color: spectrumColor });
  if (peak) rows.push({ label: `Peak ${peak.level}`, color: peakColor });
  for (const [point, color, radius] of [[peak, peakColor, 5], [live, spectrumColor, 3]]) {
    if (!point) continue;
    context.beginPath();
    context.arc(x, point.y, radius, 0, 2 * Math.PI);
    context.strokeStyle = color;
    context.stroke();
  }

  const padding = 6;
  const gap = 9;
  const lineHeight = 15;
  context.font = "11px ui-monospace, Consolas, monospace";
  // Reserve space for a signed three-digit level so updates keep the box in place.
  const textWidth = Math.min(plot.width, Math.ceil(context.measureText(`Peak ${markerLevel.format(-999)} dBFS`).width));
  const boxWidth = textWidth + 2 * padding;
  const boxHeight = rows.length * lineHeight + 2 * padding;
  const right = plot.left + plot.width;
  const boxX = x + boxWidth + gap <= right ? x + gap : Math.max(plot.left - padding, x - boxWidth - gap);
  const boxY = Math.max(plot.top, Math.min(y + gap, plot.top + plot.height - boxHeight));
  context.fillStyle = "#101c18f5";
  context.strokeStyle = "#496358";
  context.beginPath();
  context.roundRect(boxX, boxY, boxWidth, boxHeight, 5);
  context.fill();
  context.stroke();
  context.textBaseline = "middle";
  rows.forEach(({ label, color }, index) => {
    context.fillStyle = color;
    context.fillText(label, boxX + padding, boxY + padding + (index + 0.5) * lineHeight, textWidth);
  });
}

function decodeBins(encoded) {
  const binary = atob(encoded);
  return Uint8Array.from(binary, (byte) => byte.charCodeAt(0)).buffer;
}

function updateBins(bins, displayed, latest) {
  const combinedChanged = displayed?.bins !== latest?.bins;
  const channelsChanged = displayed?.channelBins !== latest?.channelBins || displayed?.binCount !== latest?.binCount;
  if (combinedChanged) {
    bins[0] = latest ? new DataView(decodeBins(latest.bins)) : undefined;
  }
  if (channelsChanged) {
    const buffer = latest?.channelBins ? decodeBins(latest.channelBins) : undefined;
    const binBytes = bins[0]?.byteLength ?? 0;
    bins[1] = buffer ? new DataView(buffer, 0, binBytes) : undefined;
    bins[2] = buffer ? new DataView(buffer, binBytes, binBytes) : undefined;
  }
  return combinedChanged || channelsChanged || displayed?.sampleRate !== latest?.sampleRate ||
    displayed?.bitDepth !== latest?.bitDepth;
}

export function mountSpectrum(panel, { preview, hasChannels, averaging, onAveraging, peakCapture, onPeakHold }) {
  const spectrum = node("section", "scope");
  spectrum.setAttribute("aria-label", "FFT spectrum");
  const screen = node("div", "scope-screen");
  const canvas = node("canvas");
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", "Amplitude by frequency");
  const markerCanvas = node("canvas", "spectrum-marker");
  markerCanvas.setAttribute("aria-hidden", "true");
  markerCanvas.hidden = true;
  const idle = node("p", "scope-idle", preview ? "Activate to view the spectrum" : "Waiting for PCM");
  const binSpacing = node("p", "spectrum-bin-spacing");
  binSpacing.hidden = true;
  screen.append(canvas, markerCanvas, idle, binSpacing);
  spectrum.append(screen);
  panel.append(spectrum);

  const context = canvas.getContext("2d");
  const markerContext = markerCanvas.getContext("2d");
  const bins = [];
  const peakBins = [];
  let logarithmicAmplitude = true;
  let amplitudeWarp = 0;
  let logAmount = 1;
  let channel = 0;
  let frozen = false;
  let spectrumFormat;
  let displayed;
  let latest;
  let displayedPeaks;
  let latestPeaks;
  let averagingSlider;
  let markerChart;
  let pointer;

  function updateMarker() {
    if (!pointer || !markerChart) {
      markerCanvas.hidden = true;
      return;
    }
    const { width, height, scale, plot, frequencyAxis, amplitudeAxis, liveBins, heldBins } = markerChart;
    const rect = canvas.getBoundingClientRect();
    const x = pointer.clientX - rect.left;
    const y = pointer.clientY - rect.top;
    const position = (x - plot.left) / plot.width;
    if (position < 0 || position > 1 || y < plot.top || y > plot.top + plot.height) {
      markerCanvas.hidden = true;
      return;
    }
    const fraction = frequencyFraction(frequencyAxis, position);
    const live = liveBins && spectrumPoint(liveBins, plot, frequencyAxis, amplitudeAxis, position, fraction);
    const peak = heldBins && spectrumPoint(heldBins, plot, frequencyAxis, amplitudeAxis, position, fraction);
    markerCanvas.hidden = !live && !peak;
    if (markerCanvas.hidden) return;

    if (markerCanvas.width !== canvas.width || markerCanvas.height !== canvas.height) {
      markerCanvas.width = canvas.width;
      markerCanvas.height = canvas.height;
    }
    markerContext.setTransform(scale, 0, 0, scale, 0, 0);
    markerContext.clearRect(0, 0, width, height);
    drawMeasurement(markerContext, plot, x, y, fraction * frequencyAxis.maximum, live, peak);
  }

  function draw() {
    const width = screen.clientWidth;
    const height = screen.clientHeight;
    if (width < 80 || height < 75) {
      markerChart = undefined;
      updateMarker();
      return;
    }
    const scale = Math.min(window.devicePixelRatio || 1, 2);
    const pixelsWide = Math.round(width * scale);
    const pixelsHigh = Math.round(height * scale);
    if (canvas.width !== pixelsWide || canvas.height !== pixelsHigh) {
      canvas.width = pixelsWide;
      canvas.height = pixelsHigh;
    }
    context.setTransform(scale, 0, 0, scale, 0, 0);
    context.clearRect(0, 0, width, height);
    const margin = logarithmicAmplitude ? logAmplitudeMargin : 39;
    const plot = { left: margin, top: 28, width: width - margin - 19, height: height - 58 };
    const format = displayed ?? spectrumFormat ?? displayedPeaks ?? defaultSpectrumFormat;
    const showPeaks = displayedPeaks?.sampleRate === format.sampleRate &&
      (!displayed || displayedPeaks.binCount === displayed.binCount) && peakBins[channel];
    const chartFrame = displayed ?? (showPeaks ? displayedPeaks : undefined);
    const label = chartFrame
      ? `Amplitude by frequency, ${chartFrame.binCount} FFT bins${showPeaks ? ", peak hold" : ""}`
      : "Amplitude by frequency";
    canvas.setAttribute("aria-label", label);
    idle.hidden = Boolean(chartFrame);
    binSpacing.hidden = !chartFrame;
    if (chartFrame) {
      const hzPerBin = chartFrame.sampleRate / (2 * chartFrame.binCount);
      text(binSpacing, `${binSpacingHz.format(hzPerBin)} Hz per bin`);
    }
    const maximum = format.sampleRate / 2000;
    // log1p is nearly linear near DC and approaches log spacing above the knee.
    const range = maximum / frequencyKneeKhz;
    const logRange = Math.log1p(range);
    const frequencyAxis = {
      maximum,
      logAmount,
      position: logAmount > 0 && range > 0
        ? (fraction) => (1 - logAmount) * fraction + logAmount * Math.log1p(fraction * range) / logRange
        : (fraction) => fraction,
    };
    const amplitudeAxis = {
      logarithmic: logarithmicAmplitude,
      floorDb: logFloor(format.bitDepth),
      position: amplitudePosition(logarithmicAmplitude ? amplitudeWarp : 0),
    };
    drawGrid(context, plot, frequencyAxis, amplitudeAxis);
    const liveBins = bins[channel];
    if (liveBins) {
      drawSpectrum(context, plot, liveBins, frequencyAxis.position, amplitudeAxis, spectrumColor, "#3ade98");
    }
    if (showPeaks) {
      drawSpectrum(context, plot, showPeaks, frequencyAxis.position, amplitudeAxis, peakColor, "#c77c29");
    }
    markerChart = liveBins || showPeaks
      ? { width, height, scale, plot, frequencyAxis, amplitudeAxis, liveBins, heldBins: showPeaks }
      : undefined;
    updateMarker();
  }

  function showLatest() {
    const changed = updateBins(bins, displayed, latest);
    const peaksChanged = updateBins(peakBins, displayedPeaks, latestPeaks);
    displayed = latest;
    displayedPeaks = latestPeaks;
    return changed || peaksChanged;
  }

  const toolbar = preview ? null : node("div", "scope-toolbar");
  if (toolbar) {
    const amplitudeScale = node("div", "spectrum-amplitude-scale");
    amplitudeScale.style.width = `${logAmplitudeMargin}px`;
    amplitudeScale.tabIndex = 0;
    amplitudeScale.title = "Drag down to spread louder levels or up to spread quieter levels. Double-click to reset.";
    amplitudeScale.setAttribute("role", "slider");
    amplitudeScale.setAttribute("aria-label", "dB scale");
    amplitudeScale.setAttribute("aria-orientation", "vertical");
    amplitudeScale.setAttribute("aria-valuemin", "-100");
    amplitudeScale.setAttribute("aria-valuemax", "100");
    amplitudeScale.setAttribute("aria-valuenow", "0");
    amplitudeScale.setAttribute("aria-valuetext", "Even dB spacing");
    screen.append(amplitudeScale);

    function setAmplitudeWarp(amount) {
      const next = Math.max(-1, Math.min(1, amount));
      if (next === amplitudeWarp) return;
      amplitudeWarp = next;
      const percent = Math.round(-100 * next);
      amplitudeScale.setAttribute("aria-valuenow", String(percent));
      amplitudeScale.setAttribute("aria-valuetext", percent
        ? `${Math.abs(percent)}% stretch for ${percent > 0 ? "quieter" : "louder"} levels`
        : "Even dB spacing");
      draw();
    }

    amplitudeScale.addEventListener("dblclick", () => setAmplitudeWarp(0));
    amplitudeScale.addEventListener("keydown", (event) => {
      switch (event.key) {
        case "ArrowUp": setAmplitudeWarp(amplitudeWarp - 0.1); break;
        case "ArrowDown": setAmplitudeWarp(amplitudeWarp + 0.1); break;
        case "Home": setAmplitudeWarp(1); break;
        case "End": setAmplitudeWarp(-1); break;
        case "Enter": setAmplitudeWarp(0); break;
        default: return;
      }
      event.preventDefault();
    });

    toolbar.append(chartButtons("Amplitude scale", [["Linear", "linear"], ["Log", "log"]], (mode) => {
      logarithmicAmplitude = mode === "log";
      amplitudeScale.hidden = !logarithmicAmplitude;
      draw();
    }, "log"));
    const frequencyScale = node("button", null, "Log frequency");
    frequencyScale.type = "button";
    frequencyScale.title = "Drag the plot left for a linear frequency scale or right for a logarithmic scale";
    frequencyScale.setAttribute("aria-pressed", String(logAmount > 0));

    function setLogAmount(amount) {
      const next = Math.max(0, Math.min(1, amount));
      if (next === logAmount) return;
      logAmount = next;
      frequencyScale.setAttribute("aria-pressed", String(logAmount > 0));
      draw();
    }

    frequencyScale.addEventListener("click", () => setLogAmount(logAmount > 0 ? 0 : 1));
    screen.classList.add("spectrum-scale-control");
    let drag;
    screen.addEventListener("pointerdown", (event) => {
      if (event.button !== 0 || drag) return;
      const vertical = event.target === amplitudeScale;
      const target = vertical ? amplitudeScale : screen;
      target.setPointerCapture(event.pointerId);
      drag = {
        id: event.pointerId,
        vertical,
        position: vertical ? event.clientY : event.clientX,
        distance: Math.max(1, (vertical ? screen.clientHeight : screen.clientWidth) / 2),
      };
    });
    screen.addEventListener("pointermove", (event) => {
      if (event.pointerType === "mouse") {
        pointer = { clientX: event.clientX, clientY: event.clientY };
        updateMarker();
      }
      if (event.pointerId !== drag?.id) return;
      const position = drag.vertical ? event.clientY : event.clientX;
      const offset = (position - drag.position) / drag.distance;
      if (drag.vertical) setAmplitudeWarp(amplitudeWarp + offset);
      else setLogAmount(logAmount + offset);
      drag.position = position;
    });
    screen.addEventListener("pointerleave", () => {
      pointer = undefined;
      updateMarker();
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
    const peakHold = node("button", null, "Peak hold");
    peakHold.type = "button";
    peakHold.setAttribute("aria-pressed", String(Boolean(peakCapture)));
    peakHold.addEventListener("click", () => {
      // Give each capture its own ID so delayed frames cannot restore cleared peaks.
      peakCapture = peakCapture ? null : crypto.getRandomValues(new Uint32Array(2)).join("-");
      peakHold.setAttribute("aria-pressed", String(Boolean(peakCapture)));
      latestPeaks = undefined;
      displayedPeaks = undefined;
      peakBins.length = 0;
      onPeakHold(peakCapture);
      draw();
    });
    const freeze = node("button", null, "Freeze");
    freeze.type = "button";
    freeze.setAttribute("aria-pressed", "false");
    freeze.addEventListener("click", () => {
      frozen = !frozen;
      freeze.setAttribute("aria-pressed", String(frozen));
      if (!frozen && showLatest()) draw();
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
    actions.append(averagingControl, peakHold, freeze);
    toolbar.append(actions);
    spectrum.prepend(toolbar);
  }
  const observer = new ResizeObserver(draw);
  observer.observe(screen);
  window.addEventListener("resize", draw);
  draw();
  return {
    toolbar,
    dispose() {
      observer.disconnect();
      window.removeEventListener("resize", draw);
    },
    update(frame, { disabled = false, format, peaks, capture } = {}) {
      if (averagingSlider) averagingSlider.disabled = disabled;
      const formatChanged = spectrumFormat?.sampleRate !== format?.sampleRate ||
        spectrumFormat?.bitDepth !== format?.bitDepth;
      spectrumFormat = format;
      latest = frame;
      latestPeaks = peakCapture && peakCapture === capture ? peaks : undefined;
      const frameChanged = !frozen && showLatest();
      if (frameChanged || (!displayed && formatChanged)) draw();
    },
  };
}
