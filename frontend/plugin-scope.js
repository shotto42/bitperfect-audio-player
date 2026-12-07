import { node, text } from "./dom.js";

const mint = "#a9f5ce";
const defaultGlowTime = 1000;
const holdPosition = 2050;
const maxPhosphorLayers = 8;

function drawGrid(context, { x, y, radius }, mode) {
  context.save();
  context.translate(x, y);
  context.lineWidth = 1;
  for (const fraction of [0.25, 0.5, 0.75, 1]) {
    const r = radius * fraction;
    context.beginPath();
    if (mode === "log") {
      context.arc(0, 0, r, 0, 2 * Math.PI);
    } else {
      context.moveTo(0, -r);
      context.lineTo(r, 0);
      context.lineTo(0, r);
      context.lineTo(-r, 0);
      context.closePath();
    }
    context.strokeStyle = fraction === 1 ? "#385249" : "#1e342f";
    context.stroke();
  }

  context.beginPath();
  const diagonal = radius * (mode === "log" ? Math.SQRT1_2 : 0.5);
  for (const [dx, dy] of [[radius, 0], [0, radius], [diagonal, diagonal], [-diagonal, diagonal]]) {
    context.moveTo(-dx, -dy);
    context.lineTo(dx, dy);
  }
  context.strokeStyle = "#304b42";
  context.stroke();

  context.fillStyle = "#9bb6ab";
  context.font = "600 11px ui-monospace, Consolas, monospace";
  context.textAlign = "center";
  context.textBaseline = "middle";
  context.fillText("MID", 0, -radius - 15);
  context.fillText("SIDE", radius + 22, 0);
  context.fillText("L", -diagonal - 10, -diagonal - 11);
  context.fillText("R", diagonal + 10, -diagonal - 11);
  context.restore();
}

function phosphor(screen, grid, beam) {
  const gridContext = grid.getContext("2d");
  const context = beam.getContext("2d");
  const layers = [];
  const spareCanvases = [];
  let geometry;
  let mode = "linear";
  let style = "line";
  let glowTime = defaultGlowTime;
  let frozenAt;
  let resetWhileFrozen = false;
  let previousX;
  let previousY;
  let cursor;
  let animation;

  function stopAnimation() {
    if (animation !== undefined) cancelAnimationFrame(animation);
    animation = undefined;
  }

  function clearBeam() {
    context.clearRect(0, 0, beam.width, beam.height);
  }

  function clear() {
    stopAnimation();
    spareCanvases.push(...layers.splice(0).map((layer) => layer.canvas));
    clearBeam();
    previousX = undefined;
  }

  function expire(now) {
    while (layers.length && now - layers[0].started >= glowTime) {
      spareCanvases.push(layers.shift().canvas);
    }
  }

  function paint(now) {
    // Composite the original marks by age. Fading the same pixels in place
    // leaves quantized alpha behind even when their brightness should be zero.
    expire(now);
    clearBeam();
    for (const { canvas, started } of layers) {
      const age = Math.max(0, now - started);
      context.globalAlpha = (1 - age / glowTime) ** 3;
      context.drawImage(canvas, 0, 0);
    }
    context.globalAlpha = 1;
  }

  function animate(now) {
    animation = undefined;
    paint(now);
    scheduleFade();
  }

  function scheduleFade() {
    if (animation === undefined && layers.length && frozenAt === undefined && glowTime !== Infinity) {
      animation = requestAnimationFrame(animate);
    }
  }

  function newLayer(now) {
    const canvas = spareCanvases.pop() ?? node("canvas");
    if (canvas.width !== beam.width || canvas.height !== beam.height) {
      canvas.width = beam.width;
      canvas.height = beam.height;
    } else {
      canvas.getContext("2d").clearRect(0, 0, canvas.width, canvas.height);
    }
    const layer = { canvas, started: now };
    layers.push(layer);
    return layer;
  }

  function drawingLayer(now) {
    expire(now);
    const latest = layers.at(-1);
    if (latest && now - latest.started < glowTime / (maxPhosphorLayers - 1)) return latest.canvas;
    if (layers.length === maxPhosphorLayers) spareCanvases.push(layers.shift().canvas);
    return newLayer(now).canvas;
  }

  function resize() {
    const width = screen.clientWidth;
    const height = screen.clientHeight;
    if (!width || !height) return;
    const scale = Math.min(window.devicePixelRatio || 1, 2);
    const radius = Math.max(1, Math.min(width / 2 - 43, height / 2 - 29));
    const next = { width, height, scale, radius, x: width / 2, y: height / 2 };
    if (geometry?.width === width && geometry?.height === height && geometry?.scale === scale) return;

    for (const canvas of [grid, beam]) {
      canvas.width = Math.round(width * scale);
      canvas.height = Math.round(height * scale);
    }
    spareCanvases.length = 0;
    if (geometry) {
      const ratio = next.radius / geometry.radius;
      const history = node("canvas");
      for (const { canvas } of layers) {
        history.width = canvas.width;
        history.height = canvas.height;
        history.getContext("2d").drawImage(canvas, 0, 0);
        canvas.width = beam.width;
        canvas.height = beam.height;
        canvas.getContext("2d").drawImage(history,
          (next.x - geometry.x * ratio) * scale, (next.y - geometry.y * ratio) * scale,
          geometry.width * ratio * scale, geometry.height * ratio * scale);
      }
      if (previousX !== undefined) {
        previousX = next.x + (previousX - geometry.x) * ratio;
        previousY = next.y + (previousY - geometry.y) * ratio;
      }
    }
    geometry = next;
    gridContext.setTransform(scale, 0, 0, scale, 0, 0);
    drawGrid(gridContext, geometry, mode);
    paint(frozenAt ?? performance.now());
  }

  const observer = new ResizeObserver(resize);
  observer.observe(screen);
  window.addEventListener("resize", resize);

  function trace(packet) {
    if (!packet) return;
    if (cursor && cursor.generation !== packet.generation) {
      if (frozenAt !== undefined) resetWhileFrozen = true;
      else clear();
    }
    if (cursor?.end !== packet.start) previousX = undefined;
    cursor = { generation: packet.generation, end: packet.end };
    if (frozenAt !== undefined || !packet.points || !geometry) return;

    const binary = atob(packet.points);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    const points = new DataView(bytes.buffer);
    const { radius, x, y, scale } = geometry;
    const now = performance.now();
    const marks = new Path2D();
    const dots = style === "dots";
    let count = 0;
    if (dots) previousX = undefined;
    if (!dots && previousX !== undefined) marks.moveTo(previousX, previousY);
    for (let offset = 0; offset < points.byteLength; offset += 8) {
      const side = points.getFloat32(offset, true);
      const mid = points.getFloat32(offset + 4, true);
      const amplitude = mode === "log" ? Math.hypot(side, mid) : Math.abs(side) + Math.abs(mid);
      const level = Math.min(amplitude, 1);
      const normalized = mode === "log" ? Math.log1p(99 * level) / Math.log(100) : level;
      const gain = amplitude ? radius * normalized / amplitude : 0;
      const px = x + side * gain;
      const py = y - mid * gain;
      if (dots) {
        if (amplitude && (px !== previousX || py !== previousY)) {
          marks.moveTo(px + 0.85, py);
          marks.arc(px, py, 0.85, 0, 2 * Math.PI);
          count += 1;
        }
      } else if (previousX === undefined) {
        marks.moveTo(px, py);
      } else if (px !== previousX || py !== previousY) {
        marks.lineTo(px, py);
        count += 1;
      }
      previousX = px;
      previousY = py;
    }
    if (!count) return;
    const brush = drawingLayer(now).getContext("2d");
    brush.save();
    brush.setTransform(scale, 0, 0, scale, 0, 0);
    brush.lineJoin = "round";
    brush.strokeStyle = "#3ade983b";
    brush.lineWidth = dots ? 1.6 : 4;
    brush.stroke(marks);
    if (dots) {
      brush.fillStyle = "#91f4bca6";
      brush.fill(marks);
    } else {
      brush.strokeStyle = "#91f4bca6";
      brush.lineWidth = 1.15;
      brush.stroke(marks);
    }
    brush.restore();
    if (glowTime === Infinity) paint(now);
    scheduleFade();
  }

  return {
    trace,
    clear,
    get lit() { return Boolean(layers.length); },
    disconnect() { previousX = undefined; },
    dispose() {
      observer.disconnect();
      window.removeEventListener("resize", resize);
      clear();
    },
    setMode(next) {
      if (mode === next) return;
      mode = next;
      clear();
      if (geometry) {
        gridContext.clearRect(0, 0, geometry.width, geometry.height);
        drawGrid(gridContext, geometry, mode);
      }
    },
    setStyle(next) {
      if (style === next) return;
      style = next;
      clear();
    },
    setGlowTime(next) {
      if (next === glowTime) return;
      const now = frozenAt ?? performance.now();
      if (next === Infinity && layers.length) {
        if (frozenAt === undefined) paint(now);
        spareCanvases.push(...layers.splice(0).map((layer) => layer.canvas));
        newLayer(now).canvas.getContext("2d").drawImage(beam, 0, 0);
      } else if (glowTime === Infinity && layers.length) {
        layers[0].started = now;
      }
      glowTime = next;
      stopAnimation();
      if (frozenAt === undefined) paint(now);
      scheduleFade();
    },
    setFrozen(next) {
      const now = performance.now();
      if (next) {
        paint(now);
        frozenAt = now;
        stopAnimation();
      } else {
        for (const layer of layers) layer.started += now - frozenAt;
        frozenAt = undefined;
        if (resetWhileFrozen) {
          resetWhileFrozen = false;
          clear();
        }
        paint(now);
        scheduleFade();
      }
      previousX = undefined;
    },
  };
}

export function chartButtons(label, choices, onSelect, selected = choices[0][1]) {
  const group = node("div", "scope-modes");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", label);
  const buttons = choices.map(([title, value]) => {
    const button = node("button", null, title);
    button.type = "button";
    button.setAttribute("aria-pressed", String(value === selected));
    button.addEventListener("click", () => {
      for (const option of buttons) option.setAttribute("aria-pressed", String(option === button));
      onSelect(value);
    });
    group.append(button);
    return button;
  });
  return group;
}

export function mountScope(panel, preview) {
  const scope = node("section", "scope");
  scope.setAttribute("aria-label", "Stereo vectorscope");

  const screen = node("div", "scope-screen");
  screen.setAttribute("role", "img");
  screen.setAttribute("aria-label", "Stereo trace with Mid vertical, Side horizontal, and left and right on diagonals");
  const grid = node("canvas");
  const beam = node("canvas");
  const idle = node("p", "scope-idle", preview ? "Activate to view the stereo trace" : "Waiting for PCM");
  screen.append(grid, beam, idle);
  scope.append(screen);
  panel.append(scope);
  const display = phosphor(screen, grid, beam);

  let frozen = false;
  const meters = node("div", "scope-meters");
  scope.append(meters);
  if (!preview) {
    const toolbar = node("div", "scope-toolbar");
    const modes = chartButtons("Trace scale", [["Linear", "linear"], ["Log", "log"]], display.setMode);
    const styles = chartButtons("Trace style", [["Line", "line"], ["Dots", "dots"]], display.setStyle);

    const persistence = node("label", "scope-persistence");
    const duration = node("input");
    duration.type = "range";
    duration.min = 50;
    duration.max = holdPosition;
    duration.step = 50;
    duration.value = defaultGlowTime;
    duration.setAttribute("aria-label", "Glow time");
    const readout = node("span", "scope-glow-time");
    readout.setAttribute("aria-hidden", "true");
    function updateGlowTime() {
      const time = duration.valueAsNumber;
      const label = time === holdPosition ? "Hold" : time >= 1000 ? `${time / 1000} s` : `${time} ms`;
      text(readout, label);
      duration.setAttribute("aria-valuetext", label);
      display.setGlowTime(time === holdPosition ? Infinity : time);
    }
    duration.addEventListener("input", updateGlowTime);
    updateGlowTime();
    persistence.append(node("span", null, "Glow time"), duration, readout);

    const actions = node("div", "scope-actions");
    const freeze = node("button", null, "Freeze");
    freeze.setAttribute("aria-pressed", "false");
    freeze.addEventListener("click", () => {
      frozen = !frozen;
      freeze.setAttribute("aria-pressed", String(frozen));
      display.setFrozen(frozen);
    });
    const clear = node("button", null, "Clear");
    clear.addEventListener("click", display.clear);
    actions.append(freeze, clear);
    toolbar.append(modes, styles, persistence, actions);
    scope.prepend(toolbar);
  }

  return {
    meters,
    dispose: display.dispose,
    update(trace, playing) {
      idle.hidden = Boolean(playing) || frozen || display.lit;
      if (playing) display.trace(trace);
      else display.disconnect();
      return !frozen;
    },
  };
}

export function mountScopeMeter(panel, meter) {
  const wrapper = node("div", "scope-meter");
  const heading = node("div", "scope-meter-heading");
  const reading = node("span", "scope-reading", "—");
  const track = node("div", "scope-meter-track");
  const fill = node("span");
  const scale = node("div", "scope-meter-scale");
  const center = meter.min < 0 && meter.max > 0;
  const position = (value) => 100 * (value - meter.min) / (meter.max - meter.min);
  const origin = center ? position(0) : 0;
  track.style.setProperty("--origin", `${origin}%`);
  track.setAttribute("role", "meter");
  track.setAttribute("aria-label", meter.label);
  track.setAttribute("aria-valuemin", meter.min);
  track.setAttribute("aria-valuemax", meter.max);
  track.append(fill);
  heading.append(node("span", null, meter.label), reading);
  scale.append(node("span", null, String(meter.min)));
  if (center && origin === 50) scale.append(node("span", null, "0"));
  scale.append(node("span", null, meter.max > 0 ? `+${meter.max}` : String(meter.max)));
  scale.setAttribute("aria-hidden", "true");
  wrapper.append(heading, track, scale);
  panel.append(wrapper);

  return (value) => {
    const measured = value == null ? null : Math.max(meter.min, Math.min(meter.max, value));
    const rounded = measured == null ? null : Number(measured.toFixed(2));
    const formatted = rounded == null ? "—" : `${rounded > 0 && center ? "+" : ""}${rounded.toFixed(2)}${meter.unit ? ` ${meter.unit}` : ""}`;
    const edge = measured == null ? origin : position(measured);
    fill.style.left = `${Math.min(origin, edge)}%`;
    fill.style.width = `${Math.abs(edge - origin)}%`;
    fill.style.color = measured < 0 && meter.label === "Correlation" ? "#ffac86" : mint;
    track.setAttribute("aria-valuenow", measured ?? (center ? 0 : meter.min));
    track.setAttribute("aria-valuetext", measured == null ? "No measurement" : formatted);
    text(reading, formatted);
  };
}
