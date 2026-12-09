import { node, text } from "./dom.js";

const gridSwing = new Intl.NumberFormat(undefined, { maximumFractionDigits: 3, signDisplay: "exceptZero" });
const axisNumber = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });

function curveAt(points, input) {
  const right = points.findIndex(([x]) => x >= input);
  if (right < 0) return points.at(-1)[1];
  if (right === 0) return points[0][1];
  const [x0, y0] = points[right - 1];
  const [x1, y1] = points[right];
  return y0 + (y1 - y0) * (input - x0) / (x1 - x0);
}

export function mountTransferCurve(panel) {
  const figure = node("figure", "transfer-curve");
  const heading = node("div", "transfer-curve-heading");
  const rangeLabel = node("span", "transfer-curve-range");
  heading.append(node("strong", null, "Transfer curve"), rangeLabel);
  const canvas = node("canvas");
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", "Normalized tube output versus grid swing");
  figure.append(heading, canvas, node("figcaption", null, "1× is the tube’s reference grid swing."));
  panel.append(figure);

  const context = canvas.getContext("2d");
  let points;
  let range;

  function draw() {
    const width = canvas.clientWidth;
    const height = canvas.clientHeight;
    if (!context || width < 100 || height < 100 || !points) return;
    const scale = Math.min(window.devicePixelRatio || 1, 2);
    const pixelsWide = Math.round(width * scale);
    const pixelsHigh = Math.round(height * scale);
    if (canvas.width !== pixelsWide || canvas.height !== pixelsHigh) {
      canvas.width = pixelsWide;
      canvas.height = pixelsHigh;
    }
    context.setTransform(scale, 0, 0, scale, 0, 0);
    context.clearRect(0, 0, width, height);

    const peak = range ? Math.max(...range.map(Math.abs)) : 0;
    const extent = [1.25, 2.5, 5, 10, 16].find((edge) => edge >= peak) ?? 16;
    const left = Math.max(points[0][0], -extent);
    const right = Math.min(points.at(-1)[0], extent);
    const visible = points.filter(([x]) => x > left && x < right);
    const curve = [[left, curveAt(points, left)], ...visible, [right, curveAt(points, right)]];
    const output = Math.max(1, ...curve.map(([, y]) => Math.abs(y)));
    const limit = Math.ceil(output * 2) / 2;
    const plot = { left: 60, top: 13, right: width - 18, bottom: height - 43 };
    const x = (input) => plot.left + (input - left) / (right - left) * (plot.right - plot.left);
    const y = (output) => plot.top + (1 - output / limit) * (plot.bottom - plot.top) / 2;

    context.font = "11px Segoe UI, sans-serif";
    context.fillStyle = "#b5b1b8";
    context.lineWidth = 1;
    context.textAlign = "center";
    context.textBaseline = "top";
    for (const tick of [left, left / 2, 0, right / 2, right]) {
      context.strokeStyle = tick === 0 ? "#54515a" : "#33323a";
      context.beginPath();
      context.moveTo(x(tick), plot.top);
      context.lineTo(x(tick), plot.bottom);
      context.stroke();
      context.fillText(axisNumber.format(tick), x(tick), plot.bottom + 5);
    }
    context.fillText("Grid swing (× reference)", (plot.left + plot.right) / 2, height - 20);
    context.textAlign = "right";
    context.textBaseline = "middle";
    for (const tick of [-limit, -limit / 2, 0, limit / 2, limit]) {
      context.strokeStyle = tick === 0 ? "#54515a" : "#33323a";
      context.beginPath();
      context.moveTo(plot.left, y(tick));
      context.lineTo(plot.right, y(tick));
      context.stroke();
      context.fillText(axisNumber.format(tick), plot.left - 7, y(tick));
    }
    context.save();
    context.translate(14, (plot.top + plot.bottom) / 2);
    context.rotate(-Math.PI / 2);
    context.textAlign = "center";
    context.fillText("Stage output (normalized)", 0, 0);
    context.restore();

    const drawCurve = (series) => {
      context.beginPath();
      context.moveTo(x(series[0][0]), y(series[0][1]));
      for (const [input, output] of series.slice(1)) context.lineTo(x(input), y(output));
      context.stroke();
    };
    context.strokeStyle = "#ae8873";
    context.lineWidth = 2;
    drawCurve(curve);

    if (range) {
      const [low, high] = range.map((value) => Math.min(right, Math.max(left, value)));
      const start = [low, curveAt(points, low)];
      const end = [high, curveAt(points, high)];
      context.fillStyle = "#f0ad7826";
      context.fillRect(x(low), plot.top, x(high) - x(low), plot.bottom - plot.top);
      context.strokeStyle = "#ffc294";
      context.fillStyle = "#ffc294";
      context.lineWidth = 3;
      drawCurve([start, ...visible.filter(([input]) => input > low && input < high), end]);
      for (const [input, output] of [start, end]) {
        context.beginPath();
        context.arc(x(input), y(output), 3.5, 0, Math.PI * 2);
        context.fill();
      }
    }
  }

  const resize = new ResizeObserver(draw);
  resize.observe(canvas);
  return {
    dispose: () => resize.disconnect(),
    update(next, liveRange) {
      points = next ?? points;
      range = liveRange;
      text(rangeLabel, range ? `Driven range ${range.map((value) => gridSwing.format(value) + "×").join(" to ")}` : "Driven range —");
      draw();
    },
  };
}
