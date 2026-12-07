import { node, text } from "./dom.js";

const colors = ["#80d9bf", "#7bb9ff", "#d99872", "#efc180"];
const red = "#ff797d";
const muted = "#a9afbd";
const grid = "#373d49";
const axis = [-36, -24, -12, -6, 0, 3];
const markerAcceleration = 30 / 39; // 30 dB/s² on the 39 dB track.
const barInterval = 1000 / 20;
const readInterval = 1000 / 60;
const histogramWindowMs = { 65: 100, 128: 50, 254: 25 };

function signed(value) {
  const string = String(value);
  if (string.startsWith("-")) return `−${string.slice(1)}`;
  return value > 0 ? `+${string}` : string;
}

function reading(value) {
  if (value == null) return "—";
  if (value <= -200) return "≤−200";
  if (Math.abs(value) < 0.005) return value > 0 ? "+0.00" : "0.00";
  return signed(value.toFixed(2));
}

function level(value) {
  return (Math.max(-36, Math.min(3, value ?? -36)) + 36) / 39;
}

function mountMeters(root, channels, readLevels) {
  const meters = node("div", "true-peak-meters");
  const heading = node("div", "true-peak-meter-heading");
  for (const title of ["dBTP", "Level", "Now", "Max"]) heading.append(node("span", null, title));
  const scaleRow = node("div", "true-peak-meter-row true-peak-scale-row");
  const scale = node("div", "true-peak-scale");
  scale.setAttribute("aria-hidden", "true");
  for (const tick of axis) {
    const mark = node("span", tick > 0 ? "true-peak-over" : null, signed(tick));
    mark.style.left = `${100 * level(tick)}%`;
    scale.append(mark);
  }
  scaleRow.append(node("span"), scale);
  meters.append(heading, scaleRow);

  const rows = channels.map((channel, index) => {
    const row = node("div", "true-peak-meter-row");
    const name = node("span", "true-peak-channel", channel);
    row.style.setProperty("--channel", colors[index]);
    const track = node("div", "true-peak-track");
    track.setAttribute("aria-hidden", "true");
    const fill = node("div", "true-peak-fill");
    const overload = node("div", "true-peak-fill true-peak-fill-over");
    const marker = node("div", "true-peak-marker");
    marker.hidden = true;
    const current = node("span", "true-peak-reading", "—");
    const maximum = node("span", "true-peak-reading true-peak-max", "—");
    track.append(fill, overload, marker);
    row.append(name, track, current, maximum);
    meters.append(row);
    return { fill, overload, marker, current, maximum, value: null, stripe: 0, peak: 0, speed: 0 };
  });
  root.append(meters);

  const zero = level(0);
  let generation;
  let pending;
  let fetching = false;
  let lastRead = -Infinity;
  let nextFrame;
  let previousTime;
  let animation;
  function applyLevels(frame) {
    const reset = frame.generation !== generation;
    generation = frame.generation;
    for (const [index, row] of rows.entries()) {
      if (reset) {
        row.peak = 0;
        row.speed = 0;
        row.marker.hidden = true;
      }
      if (frame.playing && !frame.levels && !reset) continue;
      const value = frame.levels?.[index] ?? null;
      if (value === row.value) continue;
      row.value = value;
      row.stripe = level(value);
      row.fill.style.width = `${100 * Math.min(zero, row.stripe)}%`;
      row.overload.style.width = `${100 * Math.max(0, row.stripe - zero)}%`;
      text(row.current, reading(value));
      row.current.classList.toggle("true-peak-over", value > 0);
    }
  }

  function collectLevels(frame) {
    const latest = frame ?? { playing: false, generation: pending?.generation ?? generation };
    if (!pending?.levels || pending.generation !== latest.generation) {
      pending = latest;
      return;
    }
    // Several replies can arrive before a paint. Keep each channel's highest peak.
    const levels = latest.levels?.map((value, index) => Math.max(value, pending.levels[index]));
    pending = { ...latest, levels: levels ?? pending.levels };
  }

  function animate(now) {
    animation = requestAnimationFrame(animate);
    if (!fetching && now - lastRead >= readInterval - 2) {
      lastRead = now;
      fetching = true;
      readLevels().then(collectLevels, () => collectLevels(null)).finally(() => {
        fetching = false;
      });
    }

    nextFrame ??= now;
    // Keep the 20 Hz bar cadence across different display refresh rates.
    const elapsed = now - nextFrame + 2;
    if (elapsed < 0) return;
    nextFrame += (Math.floor(elapsed / barInterval) + 1) * barInterval;

    if (pending) {
      applyLevels(pending);
      pending = null;
    }
    const seconds = (now - (previousTime ?? now)) / 1000;
    previousTime = now;
    const speedGain = markerAcceleration * seconds;
    for (const row of rows) {
      const falling = row.peak - (row.speed + speedGain / 2) * seconds;
      const peak = Math.max(row.stripe, falling);
      row.speed = peak > row.stripe ? row.speed + speedGain : 0;
      if (peak !== row.peak) {
        row.peak = peak;
        row.marker.hidden = peak === 0;
        row.marker.style.left = `${100 * peak}%`;
      }
    }
  }

  if (readLevels) animation = requestAnimationFrame(animate);
  return {
    updateMaxima(readings) {
      for (const [index, { maximum }] of rows.entries()) {
        const max = readings[index + channels.length]?.value;
        text(maximum, reading(max));
        maximum.classList.toggle("true-peak-over", max > 0);
      }
    },
    dispose() {
      if (animation !== undefined) cancelAnimationFrame(animation);
    },
  };
}

function paintHistogram(canvas, bins, channels, binCount) {
  const { width, height } = canvas.getBoundingClientRect();
  if (width < 70 || height < 60) return;
  const ratio = window.devicePixelRatio || 1;
  const pixelWidth = Math.round(width * ratio);
  const pixelHeight = Math.round(height * ratio);
  if (canvas.width !== pixelWidth) canvas.width = pixelWidth;
  if (canvas.height !== pixelHeight) canvas.height = pixelHeight;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.clearRect(0, 0, width, height);
  const left = 39;
  const top = 14;
  const right = width - 18;
  const bottom = height - 31;
  const plotWidth = right - left;
  const plotHeight = bottom - top;
  const binWidth = plotWidth / binCount;
  const binsPerDb = (binCount - 2) / 63;
  const xForDb = (db) => left + (1 + (db + 60) * binsPerDb) * binWidth;
  const zero = xForDb(0);
  let peakCount = 1;
  for (const bin of bins ?? []) {
    for (const channel of channels) peakCount = Math.max(peakCount, bin[channel]);
  }
  const step = Math.max(1, Math.ceil(peakCount / 3));
  const ceiling = step * 3;

  ctx.fillStyle = "#ff797d12";
  ctx.fillRect(zero, top, right - zero, plotHeight);
  ctx.font = "11px ui-monospace, Consolas, monospace";
  ctx.textBaseline = "middle";
  ctx.textAlign = "right";
  for (let tick = 0; tick <= 3; tick++) {
    const y = bottom - tick * plotHeight / 3;
    ctx.fillStyle = grid;
    ctx.fillRect(left, Math.round(y), plotWidth, 1);
    ctx.fillStyle = muted;
    const value = tick * step;
    ctx.fillText(value < 1000 ? value : `${Number((value / 1000).toPrecision(2))}k`, left - 6, y);
  }
  for (const db of [-60, -48, -36, -24, -12, 0, 3]) {
    const x = xForDb(db);
    ctx.fillStyle = db === 0 ? red : grid;
    ctx.fillRect(Math.round(x), top, 1, plotHeight + 4);
    ctx.fillStyle = db > 0 ? red : muted;
    ctx.textAlign = db === 0 ? "right" : db === 3 ? "left" : "center";
    ctx.fillText(signed(db), x + (db === 0 ? -3 : db === 3 ? -4 : 0), bottom + 12);
  }
  if (!bins) return;

  for (const channel of channels) {
    ctx.beginPath();
    ctx.moveTo(left, bottom);
    for (const [index, bin] of bins.entries()) {
      const x = left + index * binWidth;
      const y = bottom - plotHeight * bin[channel] / ceiling;
      ctx.lineTo(x, y);
      ctx.lineTo(x + binWidth, y);
    }
    ctx.lineTo(right, bottom);
    ctx.fillStyle = `${colors[channel]}28`;
    ctx.fill();
    ctx.strokeStyle = colors[channel];
    ctx.lineWidth = 1.3;
    ctx.stroke();
  }
}

export function mountTruePeak(panel, channels, readLevels, binCount = 254) {
  const root = node("div", "true-peak");
  const meters = mountMeters(root, channels, readLevels);
  const histogram = node("section", "true-peak-histogram");
  const header = node("div", "true-peak-histogram-heading");
  const title = node("h2", null, "Peak distribution");
  const select = node("select");
  select.setAttribute("aria-label", "Histogram channels");
  for (const [index, channel] of ["All channels", ...channels].entries()) {
    const option = node("option", null, channel);
    option.value = index - 1;
    select.append(option);
  }
  const chart = node("div", "true-peak-chart");
  const canvas = node("canvas");
  canvas.setAttribute("role", "img");
  const empty = node("p", "true-peak-empty",
    readLevels ? "Waiting for PCM" : "Activate this plugin to measure peaks.");
  const binSize = 63 / (binCount - 2);
  const windowMs = histogramWindowMs[binCount];
  const caption = node("p", "true-peak-caption",
    `Peak dBTP per ${windowMs} ms window · ${binSize} dB bins`);
  chart.append(canvas, empty);
  header.append(title, select);
  histogram.append(header, chart, caption);
  root.append(histogram);
  panel.append(root);

  const allChannels = channels.map((_, index) => index);
  let bins;
  function draw() {
    const selected = Number(select.value);
    const visible = selected < 0 ? allChannels : [selected];
    paintHistogram(canvas, bins, visible, binCount);
    const description = bins
      ? `${bins.reduce((sum, bin) => sum + bin[visible[0]], 0)} windows, ${selected < 0 ? "all channels" : channels[selected]}`
      : "waiting for measurements";
    canvas.setAttribute("aria-label", `Peak distribution, ${description}`);
  }
  select.addEventListener("change", draw);
  const observer = new ResizeObserver(draw);
  observer.observe(canvas);
  return {
    update(readings, histogram) {
      meters.updateMaxima(readings);
      bins = histogram;
      select.disabled = !bins;
      empty.hidden = Boolean(bins);
      draw();
    },
    dispose() {
      meters.dispose();
      observer.disconnect();
    },
  };
}
