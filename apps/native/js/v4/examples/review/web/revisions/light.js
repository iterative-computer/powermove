// The film is the room's light. It spills onto the background, falls across
// the top of the prompt box, and catches the side of every card and button
// that faces it. All of it is read from the frame on screen, so the light
// moves, warms and dims with the shot.
const LIT =
  "header .btn, .filter, .revision, #play, .track, #mode, .bubble, #suggestions";
const W = 32,
  ROWS = 18,
  FALL = 20,
  SPREAD = 5;
const kernel = Array.from({ length: SPREAD * 6 + 1 }, (_, i) =>
  Math.exp(-((i - SPREAD * 3) ** 2) / (2 * SPREAD ** 2)),
);

export function filmLight(film, box) {
  const holder = document.createElement("div"),
    glow = document.createElement("canvas"),
    edge = document.createElement("div"),
    rim = document.createElement("canvas"),
    spill = document.createElement("canvas"),
    probe = document.createElement("canvas");
  holder.className = "filmLight";
  spill.id = "spill";
  for (const el of [holder, spill]) el.setAttribute("aria-hidden", "true");
  edge.className = "rim";
  edge.append(rim);
  holder.append(glow, edge);
  box.prepend(holder);
  document.body.append(spill);
  probe.width = spill.width = glow.width = rim.width = W;
  probe.height = spill.height = ROWS;
  glow.height = rim.height = FALL;
  const read = probe.getContext("2d", { willReadFrequently: true }),
    surface = glow.getContext("2d"),
    line = rim.getContext("2d"),
    lit = surface.createImageData(W, FALL),
    edgeLit = line.createImageData(W, FALL),
    source = new Float32Array(W * 3);
  let left = 0.2,
    width = 0.6,
    px = null;

  // Everything else on the page: how much of the picture reaches it, what
  // color that is, and which way it comes from.
  function reach() {
    if (!px) return;
    const a = film.getBoundingClientRect();
    if (!a.width) return;
    const near = (a.width * 0.34) ** 2,
      items = [];
    for (const el of document.querySelectorAll(LIT)) {
      const r = el.getBoundingClientRect();
      if (r.width && r.bottom > 0 && r.top < innerHeight) items.push([el, r]);
    }
    for (const [el, r] of items) {
      const cx = r.left + r.width / 2,
        cy = r.top + r.height / 2;
      let red = 0,
        green = 0,
        blue = 0,
        sx = 0,
        sy = 0,
        sum = 0;
      for (let y = 0; y < ROWS; y++) {
        const py = a.top + ((y + 0.5) / ROWS) * a.height;
        for (let x = 0; x < W; x++) {
          const qx = a.left + ((x + 0.5) / W) * a.width,
            w = near / (near + (qx - cx) ** 2 + (py - cy) ** 2),
            i = (y * W + x) * 4,
            power = w * (px[i] + px[i + 1] + px[i + 2]);
          red += px[i] * w;
          green += px[i + 1] * w;
          blue += px[i + 2] * w;
          sx += qx * power;
          sy += py * power;
          sum += power;
        }
      }
      const peak = Math.max(1, red, green, blue),
        strength = Math.min(1, (peak / (W * ROWS) / 24) ** 1.25),
        hue = (v) => Math.round(70 + (v / peak) * 185),
        clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v)),
        out = 14;
      el.classList.add("lit");
      el.style.setProperty(
        "--lit",
        hue(red) + " " + hue(green) + " " + hue(blue),
      );
      el.style.setProperty("--lit-by", strength.toFixed(3));
      el.style.setProperty(
        "--lit-at",
        Math.round(clamp(sx / (sum || 1), r.left - out, r.right + out) - r.left) +
          "px " +
          Math.round(clamp(sy / (sum || 1), r.top - out, r.bottom + out) - r.top) +
          "px",
      );
      el.style.setProperty(
        "--lit-size",
        Math.round(clamp(r.width * 0.75, 44, 260)) + "px",
      );
    }
  }

  function place() {
    const a = film.getBoundingClientRect(),
      b = box.getBoundingClientRect();
    if (!a.width || !b.width) return;
    left = (b.left - a.left) / a.width;
    width = b.width / a.width;
    spill.style.cssText = `left:${a.left}px;top:${a.top}px;width:${a.width}px;height:${a.height}px`;
    reach();
  }
  const resized = new ResizeObserver(place);
  for (const el of [film, box, document.body]) resized.observe(el);
  // Cards come, go, open and scroll while the film is paused.
  new MutationObserver(reach).observe(document.querySelector("main"), {
    subtree: true,
    childList: true,
    attributeFilter: ["hidden"],
  });
  document.addEventListener("scroll", reach, { capture: true, passive: true });
  document.addEventListener("transitionend", place);

  return () => {
    read.drawImage(film, 0, 0, W, ROWS);
    px = read.getImageData(0, 0, W, ROWS).data;
    for (let x = 0; x < W; x++)
      for (let c = 0; c < 3; c++) {
        let sum = 0;
        for (let y = 0; y < ROWS; y++)
          // Nearer rows reach the box more strongly.
          sum += px[(y * W + x) * 4 + c] * (0.5 + y / (ROWS - 1));
        source[x * 3 + c] = sum / ROWS;
      }
    for (let x = 0; x < W; x++) {
      const at = (left + (width * (x + 0.5)) / W) * W - 0.5,
        color = [0, 0, 0];
      let total = 0;
      for (let k = 0; k < kernel.length; k++) {
        const from = Math.round(at) + k - SPREAD * 3;
        total += kernel[k];
        if (from < 0 || from >= W) continue;
        for (let c = 0; c < 3; c++) color[c] += source[from * 3 + c] * kernel[k];
      }
      // Split what arrives into a hue and how much of it there is.
      const peak = Math.max(1, ...color),
        strength = Math.min(1, (peak / total / 130) ** 1.35);
      for (let y = 0; y < FALL; y++) {
        const i = (y * W + x) * 4,
          down = 1 - y / (FALL - 1),
          fade = down ** 2.4;
        for (let c = 0; c < 3; c++) {
          lit.data[i + c] = (color[c] / peak) * 255;
          edgeLit.data[i + c] = 90 + (color[c] / peak) * 165;
        }
        lit.data[i + 3] = 255 * strength * fade * 0.42;
        edgeLit.data[i + 3] = 255 * strength * down ** 9 * 0.95;
      }
    }
    surface.putImageData(lit, 0, 0);
    line.putImageData(edgeLit, 0, 0);
    spill.getContext("2d").drawImage(probe, 0, 0);
    reach();
  };
}
