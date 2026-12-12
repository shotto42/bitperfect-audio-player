import { node, text } from "./dom.js";

const fields = ["frequencyHz", "gainDb", "q"];
const ranges = [[20, 400], [-18, 0], [0.5, 20]];
const clamp = (x, lo, hi) => Math.min(hi, Math.max(lo, x));

export function readPreset(json) {
  const p = JSON.parse(json);
  if (p?.version !== 1 || p.type !== "rbj-peaking-eq" || p.bands?.length !== 3 ||
      !Array.isArray(p.bands) || !p.bands.every(b => fields.every((key, k) =>
        Number.isFinite(b?.[key]) && b[key] >= ranges[k][0] && b[key] <= ranges[k][1]))) {
    throw Error("Choose a version 1 rbj-peaking-eq preset with three valid bands.");
  }
  return p.bands.flatMap(b => fields.map(key => b[key]));
}

// The squared magnitude of the RBJ numerator and denominator after
// rotating both by exp(j*w). The common normalization cancels.
export function response(values, rate) {
  const sections = [0, 3, 6].map(i => {
    const w = 2 * Math.PI * values[i] / rate;
    const a = 10 ** (values[i + 1] / 40);
    const alpha = Math.sin(w) / (2 * values[i + 2]);
    return [Math.cos(w), alpha * a, alpha / a];
  });
  return hz => {
    const w = 2 * Math.PI * hz / rate;
    const cos = Math.cos(w), sin = Math.sin(w);
    return sections.reduce((db, [center, num, den]) => {
      const term = (cos - center) ** 2;
      return db + 10 * Math.log10((term + (num * sin) ** 2) / (term + (den * sin) ** 2));
    }, 0);
  };
}

export function mountRoomEq(panel, error, plugin, change) {
  const values = plugin.controls.slice(0, 9).map(c => Number(c.value.toPrecision(7)));
  let rate = 48000, selected = 0, drag = null, disabled = !change;
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const width = 564, height = 192;
  svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
  svg.setAttribute("class", "room-eq");
  svg.setAttribute("aria-label", "Combined EQ response, 0 to 400 Hz, 0 to minus 20 dB");
  const plot = node("div", "room-eq-plot");
  plot.append(svg);
  panel.append(plot);
  function shape(tag, attrs) {
    const el = document.createElementNS(svg.namespaceURI, tag);
    for (const [k,v] of Object.entries(attrs)) el.setAttribute(k, v);
    svg.append(el);
    return el;
  }
  // Keep the labels outside the SVG so only the grid and curve scale.
  for (let db = 0; db >= -20; db -= 5) {
    const y = -db * 5 + "%";
    shape("line", { x1:0, x2:width, y1:y, y2:y });
    const label = node("span", "room-eq-db", db + " dB");
    label.style.top = y;
    plot.append(label);
  }
  for (let f = 0; f <= 400; f += 50) {
    const x = f / 4 + "%";
    shape("line", { x1:x, x2:x, y1:0, y2:height });
    const label = node("span", "room-eq-hz", f === 400 ? "400 Hz" : f);
    label.style.left = x;
    plot.append(label);
  }
  const curve = shape("path", {fill:"none", stroke:"#ffaa55", "stroke-width":2});
  const handles = [0,1,2].map(i => {
    const handle = node("button", "room-eq-point", i + 1);
    plot.append(handle);
    return handle;
  });
  const row = node("div", "room-eq-bands");
  const buttons = handles.map((_, i) => {
    const b = node("button");
    b.append(node("b", null, i + 1), node("span"));
    b.onclick = () => { select(i); handles[i].focus(); };
    row.append(b);
    return b;
  });
  const actions = node("div", "room-eq-actions");
  const load = node("button", null, "Load"), save = node("button", null, "Save");
  const file = node("input");
  file.type = "file";
  file.accept = ".json,application/json";
  file.hidden = true;
  const status = node("p", "plugin-interface-note");
  status.setAttribute("role", "status");
  const help = node("p", "plugin-interface-note", "Drag a handle for frequency and gain. Scroll for Q, or hold Shift for larger steps. Use arrow keys, Page Up/Down and Delete on a selected band.");
  actions.append(load, save, file);
  const toolbar = node("div", "room-eq-toolbar");
  toolbar.append(row, actions);
  panel.append(toolbar);
  const bypass = node("input");
  if (plugin.controls[9]?.checkbox) {
    const label = node("label", "plugin-control room-eq-bypass");
    bypass.type = "checkbox";
    bypass.checked = plugin.controls[9].value === 1;
    bypass.onchange = () => change(9, Number(bypass.checked));
    label.append(bypass, node("span", null, "Bypass"));
    panel.append(label);
  }
  panel.append(help, status);
  function draw() {
    const gain = response(values, rate);
    const path = [];
    for (let x=0; x<=width; x++) {
      const db = gain(x*400/width);
      path.push((x ? "L" : "M") + x + " " + (-clamp(db,-20,0)*height/20).toFixed(3));
    }
    curve.setAttribute("d", path.join(" "));
    handles.forEach((h,i) => {
      const [f,g,q] = values.slice(i*3,i*3+3);
      h.style.left = f / 4 + "%";
      h.style.top = -g * 5 + "%";
      const readout = f + " Hz  " + g.toFixed(1) + " dB  Q " + q.toFixed(1);
      h.setAttribute("aria-label", "Band " + (i + 1) + " " + readout);
      h.classList.toggle("active", i === selected);
      buttons[i].setAttribute("aria-pressed", String(i===selected));
      text(buttons[i].lastElementChild, readout);
    });
  }
  function select(i) { selected = i; draw(); }
  function set(i,v) {
    if (v !== values[i]) { values[i] = v; change(i,v); }
  }
  function edit(k,v) {
    if (disabled) return;
    const i = selected*3;
    let [lo,hi] = ranges[k];
    if (k===0) {
      // Loaded presets may have a different array order from the analyzer.
      const order = [0,3,6].sort((a,b) => values[a]-values[b]);
      const rank = order.indexOf(i);
      if (rank>0) lo = values[order[rank-1]]+0.5;
      if (rank<2) hi = values[order[rank+1]]-0.5;
      if (lo>hi) return;
    }
    const scale = k===0 ? 2 : 10;
    set(i+k,clamp(Math.round(v*scale)/scale,lo,hi));
    draw();
  }
  for (const [i,h] of handles.entries()) {
    h.onpointerdown = e => {
      if (disabled || drag || e.button !== 0) return;
      e.preventDefault();
      const scale = svg.getScreenCTM();
      drag = { id: e.pointerId, x: e.clientX, y: e.clientY, frequency: values[i*3],
        gain: values[i*3+1], hzPerPixel: 400/(width*scale.a), dbPerPixel: 20/(height*scale.d) };
      h.setPointerCapture(e.pointerId);
      h.focus({preventScroll:true});
      select(i);
      // WebView2 can drop capture before delivering the first move.
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", finish);
      window.addEventListener("pointercancel", finish);
      window.addEventListener("blur", finish);
    };
    function move(e) {
      if (drag?.id !== e.pointerId) return;
      if (!(e.buttons & 1)) return finish(e);
      selected = i;
      edit(0, drag.frequency + (e.clientX - drag.x) * drag.hzPerPixel);
      edit(1, drag.gain - (e.clientY - drag.y) * drag.dbPerPixel);
    }
    function finish(e) {
      if (e.type !== "blur" && e.pointerId !== drag?.id) return;
      drag = null;
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      window.removeEventListener("blur", finish);
    }
    for (const target of [buttons[i], h]) target.addEventListener("wheel", e => {
      if (disabled) return;
      e.preventDefault();
      select(i);
      edit(2, values[i*3+2]-Math.sign(e.deltaY)*(e.shiftKey ? 1 : 0.1));
    }, {passive:false});
    buttons[i].onkeydown = h.onkeydown = e => {
      const key = {ArrowLeft:[0,-0.5], ArrowRight:[0,0.5], ArrowUp:[1,0.1], ArrowDown:[1,-0.1],
        PageUp:[2,0.1], PageDown:[2,-0.1], Delete:[1,-values[i*3+1]]}[e.key];
      if (!key || disabled) return;
      e.preventDefault();
      selected = i;
      edit(key[0],values[i*3+key[0]]+key[1]);
    };
  }
  load.onclick = () => file.click();
  file.onchange = async () => {
    try {
      if (!file.files.length) return;
      const next = readPreset(await file.files[0].text());
      next.forEach((v,i) => set(i,v));
      draw();
      text(status,"Loaded "+file.files[0].name);
    } catch (e) { text(status,String(e)); }
    finally { file.value=""; }
  };
  save.onclick = async () => {
    const bands = handles.map((_,i) => Object.fromEntries(fields.map((k,j) => [k,values[i*3+j]])));
    try {
      await window.__TAURI__.core.invoke("save_room_eq", {preset:JSON.stringify({version:1,type:"rbj-peaking-eq",bands},null,2)+"\n"});
    } catch (e) { text(status,String(e)); }
  };
  function update(current, frame) {
    disabled = !change || Boolean(current.error);
    for (const b of [...handles, ...buttons, load, save, bypass]) b.disabled = disabled;
    error.hidden = !current.error;
    text(error,current.error || "");
    const nextRate = frame?.spectrumFormat?.sampleRate || 48000;
    if (rate !== nextRate) { rate = nextRate; draw(); }
  }
  draw();
  update(plugin);
  return update;
}
