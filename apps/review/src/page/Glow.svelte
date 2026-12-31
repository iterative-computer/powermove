<script lang="ts">
  /* The room is lit by the film: its picture, so blurred that only its light is left, reaches the window's edges and lies
     under the panels. Blurred at sixty-four points across, so that it costs next to nothing. */
  import { onMount } from 'svelte';
  import { still } from './motion';
  let { source, playing, poster, bare }: { source: () => HTMLVideoElement | null; playing: boolean; poster: string | null; /** There is no film to light it. */ bare: boolean } = $props();
  const W = 64, H = 40, WIDE = 256, TALL = 160;
  let canvas: HTMLCanvasElement;
  let light: Float32Array = new Float32Array(0);
  /** What it goes to where that isn't the film's own picture. */
  let target: Float32Array | null = null;

  function soften(px: Float32Array, reach: number) {
    const pass = (count: number, step: number, lines: number, stride: number) => {
      const row = new Float32Array(count);
      for (let l = 0; l < lines; l++) for (let c = 0; c < 3; c++) {
        const at = (i: number) => l * stride + Math.min(Math.max(i, 0), count - 1) * step + c;
        let sum = 0;
        for (let i = -reach; i <= reach; i++) sum += px[at(i)]!;
        for (let i = 0; i < count; i++) { row[i] = sum / (reach * 2 + 1); sum += px[at(i + reach + 1)]! - px[at(i - reach)]!; }
        for (let i = 0; i < count; i++) px[l * stride + i * step + c] = row[i]!;
      }
    };
    for (let i = 0; i < 3; i++) { pass(W, 3, H, W * 3); pass(H, W * 3, W, 3); }
  }
  let small: CanvasRenderingContext2D | null = null;
  /** The light of `picture`, or nothing while it has none. */
  function read(picture: CanvasImageSource, w: number, h: number) {
    if (!w || !h) return null;
    small ??= Object.assign(document.createElement('canvas'), { width: W, height: H }).getContext('2d', { willReadFrequently: true });
    if (!small) return null;
    const scale = Math.max(W / w, H / h) * 1.05;
    try { small.drawImage(picture, (W - w * scale) / 2, (H - h * scale) / 2, w * scale, h * scale); } catch { return null; }
    const { data } = small.getImageData(0, 0, W, H), out = new Float32Array(W * H * 3);
    for (let i = 0, o = 0; i < data.length; i += 4) { out[o++] = data[i]!; out[o++] = data[i + 1]!; out[o++] = data[i + 2]!; }
    soften(out, 5);
    return out;
  }
  /** Without a film: a low sun, from below. */
  function ember() {
    const out = new Float32Array(W * H * 3), page = dark ? [12, 10, 9] : [250, 248, 245], sun = dark ? [150, 62, 22] : [255, 156, 104];
    for (let y = 0, o = 0; y < H; y++) for (let x = 0; x < W; x++) {
      const near = Math.exp(-(((x / W - 0.5) / 0.42) ** 2) - ((y / H - 1.12) / 0.42) ** 2);
      for (let c = 0; c < 3; c++) out[o++] = page[c]! + (sun[c]! - page[c]!) * near;
    }
    return out;
  }
  let lit = $state(false), dark = $state(true);
  /** From the few points to many, along a smooth curve: spread by the browser alone, its straight lines would show. */
  const spread = (from: number, to: number) => Array.from({ length: to }, (_, i) => {
    const x = ((i + 0.5) / to) * from - 0.5, at = Math.floor(x), t = x - at, near = (n: number) => Math.min(Math.max(at + n, 0), from - 1);
    return { at: [near(-1), near(0), near(1), near(2)], by: [(1 - t) ** 3 / 6, (3 * t ** 3 - 6 * t * t + 4) / 6, (-3 * t ** 3 + 3 * t * t + 3 * t + 1) / 6, t ** 3 / 6] };
  });
  const across = spread(W, WIDE), down = spread(H, TALL), rows = new Float32Array(WIDE * H * 3);
  /** Less than one step of brightness, so that a slow change has no stairs. */
  const grain = Float32Array.from({ length: 4096 }, () => Math.random() - 0.5);
  function lay() {
    const to = canvas?.getContext('2d');
    if (!to || !light.length) return;
    const page = dark ? [12, 10, 9] : [250, 248, 245], much = dark ? 0.46 : 0.28, rich = dark ? 1.25 : 1.9, lift = dark ? 0 : 18, tone = new Float32Array(light.length);
    for (let i = 0; i < light.length; i += 3) {
      const grey = (light[i]! + light[i + 1]! + light[i + 2]!) / 3;
      for (let c = 0; c < 3; c++) tone[i + c] = page[c]! + (Math.min(255, Math.max(0, grey + (light[i + c]! - grey) * rich + lift)) - page[c]!) * much;
    }
    for (let y = 0; y < H; y++) for (let x = 0; x < WIDE; x++) for (let c = 0, { at, by } = across[x]!; c < 3; c++)
      rows[(y * WIDE + x) * 3 + c] = tone[(y * W + at[0]!) * 3 + c]! * by[0]! + tone[(y * W + at[1]!) * 3 + c]! * by[1]! + tone[(y * W + at[2]!) * 3 + c]! * by[2]! + tone[(y * W + at[3]!) * 3 + c]! * by[3]!;
    const image = to.createImageData(WIDE, TALL), { data } = image;
    for (let y = 0, o = 0; y < TALL; y++) {
      const { at, by } = down[y]!;
      for (let x = 0; x < WIDE; x++, o += 4) {
        const noise = grain[(x * 7 + y * 131) & 4095]!;
        for (let c = 0; c < 3; c++) { const i = x * 3 + c, w = WIDE * 3; data[o + c] = rows[at[0]! * w + i]! * by[0]! + rows[at[1]! * w + i]! * by[1]! + rows[at[2]! * w + i]! * by[2]! + rows[at[3]! * w + i]! * by[3]! + noise; }
        data[o + 3] = 255;
      }
    }
    to.putImageData(image, 0, 0);
    // An iPhone's bars take the colour of what is under the page, so the light goes on there.
    const edge = [0, 0, 0], from = (H - 3) * W * 3;
    for (let i = from; i < tone.length; i++) edge[i % 3]! += tone[i]! / (W * 3);
    const colour = `rgb(${edge.map(Math.round).join(' ')})`;
    if (document.body.style.backgroundColor !== colour) { document.body.style.backgroundColor = canvas.style.backgroundColor = colour; for (const m of document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]')) m.content = colour; }
    lit = true;
  }
  /** Follows the film slowly: a cut shouldn't flash through the room. */
  function follow(ease: number) {
    const video = source(), now = target ?? (video && video.readyState > 1 ? read(video, video.videoWidth, video.videoHeight) : null);
    if (!now) return;
    light = light.length ? light.map((v, i) => v + (now[i]! - v) * ease) : now;
    lay();
  }
  $effect(() => { void dark; if (bare) light = target = ember(); lay(); });
  $effect(() => {
    if (!playing || still()) return;
    const timer = setInterval(() => document.visibilityState === 'visible' && follow(0.14), 90);
    return () => clearInterval(timer);
  });
  $effect(() => {
    if (!poster || (light.length && !target)) return;
    const image = new Image();
    // Safari draws nothing of a picture that is only loaded.
    const lights = () => { target = read(image, image.naturalWidth, image.naturalHeight); look(); };
    image.src = poster;
    image.decode().then(lights, () => {});
  });
  /** To the frame that shows now, over a moment; for whoever sends the film somewhere. */
  export function look() {
    left = still() ? 1 : 8;
    turning ||= window.setTimeout(turn, 30);
  }
  let left = 0, turning = 0;
  function turn() {
    turning = 0;
    follow(still() ? 1 : 0.3);
    if (--left > 0) turning = window.setTimeout(turn, 45); else if (!bare) target = null;
  }
  onMount(() => {
    const scheme = matchMedia('(prefers-color-scheme: dark)'), turned = () => (dark = scheme.matches);
    turned(); scheme.addEventListener('change', turned);
    return () => scheme.removeEventListener('change', turned);
  });
</script>

<canvas bind:this={canvas} class:lit width={WIDE} height={TALL} aria-hidden="true"></canvas>

<style>
  canvas { position: fixed; inset: 0; width: 100%; height: 100%; pointer-events: none; opacity: 0; transition: opacity .35s; } .lit { opacity: 1; }
</style>
