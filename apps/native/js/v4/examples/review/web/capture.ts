import html2canvas from "html2canvas";

// Resolve container-relative title sizes and transforms before the DOM is
// painted. The canvas renderer cannot interpret container units itself.
function onclone(doc: Document) {
  const source = document.querySelectorAll<HTMLElement>(".film span");
  doc.querySelectorAll<HTMLElement>(".film span").forEach((el, i) => {
    const original = source[i],
      rect = original.getBoundingClientRect(),
      box = original.parentElement!.getBoundingClientRect();
    el.style.transform = "none";
    el.style.left = rect.left - box.left + "px";
    el.style.top = rect.top - box.top + "px";
    el.style.fontSize = getComputedStyle(original).fontSize;
    el.style.lineHeight = getComputedStyle(original).lineHeight;
  });
  doc
    .querySelectorAll<HTMLInputElement>('input[type="range"]')
    .forEach((el) => {
      const bar = doc.createElement("div");
      bar.style.cssText = "height:4px;flex:1;background:#555;border-radius:2px";
      const progress = doc.createElement("div");
      progress.style.cssText =
        "height:4px;background:#ff6019;width:" +
        (100 * (+el.value - Number(el.min))) / (+el.max - Number(el.min)) +
        "%";
      bar.append(progress);
      el.replaceWith(bar);
    });
}
export function paintFrame(el: HTMLElement) {
  return html2canvas(el, { logging: false, onclone });
}
export function bounds(
  x: number,
  y: number,
  endX: number,
  endY: number,
  w: number,
  h: number,
) {
  const l = Math.min(x, endX),
    t = Math.min(y, endY);
  if (Math.abs(x - endX) < 3 || Math.abs(y - endY) < 3)
    return { x: 0, y: 0, w, h };
  return { x: l, y: t, w: Math.abs(x - endX), h: Math.abs(y - endY) };
}

// Paint only the review viewport. No browser tabs, system windows or display
// permission are involved. Keep the clean frozen frame separate from the ink.
export async function capture(done: (png?: string) => void) {
  const scale = Math.min(
    devicePixelRatio,
    2,
    2500 / Math.max(innerWidth, innerHeight),
  );
  const w = innerWidth,
    h = innerHeight;
  const frozen = await html2canvas(document.body, {
    scale,
    width: w,
    height: h,
    scrollX: 0,
    scrollY: 0,
    onclone,
    logging: false,
    backgroundColor: "#110f0e",
  });
  const overlay = document.createElement("dialog");
  overlay.id = "capture";
  overlay.innerHTML =
    '<canvas></canvas><div class="tools">Click to capture the window, or drag over part of it</div>';
  document.body.append(overlay);
  const surface = overlay.querySelector("canvas")!,
    tools = overlay.querySelector("div")!;
  surface.width = frozen.width;
  surface.height = frozen.height;
  const ctx = surface.getContext("2d")!;
  ctx.scale(scale, scale);
  let start: number[] | undefined,
    box: ReturnType<typeof bounds> | undefined,
    drawing = false;
  function draw(rect?: ReturnType<typeof bounds>) {
    ctx.drawImage(frozen, 0, 0, w, h);
    ctx.fillStyle = "rgba(0,0,0,.35)";
    ctx.fillRect(0, 0, w, h);
    if (!rect) return;
    const { x, y, w: width, h: height } = rect;
    ctx.drawImage(
      frozen,
      x * scale,
      y * scale,
      width * scale,
      height * scale,
      x,
      y,
      width,
      height,
    );
    if (width < w || height < h) {
      ctx.strokeStyle = "white";
      ctx.lineWidth = 1;
      ctx.strokeRect(x - 0.5, y - 0.5, width + 1, height + 1);
    }
  }
  function close(image?: string) {
    window.removeEventListener("resize", cancel);
    overlay.close();
    overlay.remove();
    done(image);
  }
  function cancel() {
    close();
  }
  function clear() {
    draw(box);
  }
  function attach() {
    if (!box) return;
    const c = document.createElement("canvas");
    c.width = Math.round(box.w * scale);
    c.height = Math.round(box.h * scale);
    c.getContext("2d")!.drawImage(
      surface,
      -Math.round(box.x * scale),
      -Math.round(box.y * scale),
    );
    close(c.toDataURL());
  }
  function point(e: PointerEvent) {
    return [
      Math.max(0, Math.min(w, e.clientX)),
      Math.max(0, Math.min(h, e.clientY)),
    ] as const;
  }
  surface.onpointerdown = (e) => {
    if (!e.isPrimary || e.button !== 0) return;
    surface.setPointerCapture(e.pointerId);
    const [x, y] = point(e);
    if (!box) {
      start = [x, y];
      return;
    }
    ctx.save();
    ctx.beginPath();
    ctx.rect(box.x, box.y, box.w, box.h);
    ctx.clip();
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    ctx.strokeStyle = "#ff3b30";
    ctx.lineWidth = 4;
    ctx.beginPath();
    ctx.moveTo(x, y);
    ctx.lineTo(x + 0.01, y);
    ctx.stroke();
    drawing = true;
  };
  surface.onpointermove = (e) => {
    if (!e.isPrimary) return;
    if (start) draw(bounds(start[0], start[1], ...point(e), w, h));
    if (drawing) {
      ctx.lineTo(...point(e));
      ctx.stroke();
    }
  };
  surface.onpointercancel = cancel;
  surface.onpointerup = (e) => {
    if (!e.isPrimary) return;
    if (drawing) {
      ctx.restore();
      drawing = false;
      return;
    }
    if (!start) return;
    box = bounds(start[0], start[1], ...point(e), w, h);
    start = undefined;
    clear();
    tools.innerHTML =
      '<button>Clear</button><button>Cancel</button><button class="primary">Attach</button>';
    tools.style.pointerEvents = "auto";
    const buttons = tools.querySelectorAll("button");
    buttons[0].onclick = clear;
    buttons[1].onclick = cancel;
    buttons[2].onclick = attach;
    tools.style.top = Math.min(h - 62, box.y + box.h + 12) + "px";
    tools.style.left =
      Math.max(130, Math.min(w - 130, box.x + box.w / 2)) + "px";
  };
  overlay.oncancel = (e) => {
    e.preventDefault();
    cancel();
  };
  overlay.onkeydown = (e) => {
    if (e.key === "Enter" && box && e.target === overlay) {
      e.preventDefault();
      attach();
    }
  };
  window.addEventListener("resize", cancel);
  overlay.showModal();
  overlay.focus();
  draw();
}
