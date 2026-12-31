<script lang="ts">
  /* The film and what lies on it. Pressing it plays, holding it runs fast, and with the pen it is drawn on. */
  import { onMount, untrack, type Snippet } from 'svelte';
  import type { Ink } from '@powermove/registry/wire';
  import Icon from './Icon.svelte';
  import { line } from './ink';
  import { Spring, still } from './motion';
  import type { Player } from './player.svelte';

  let { player, pen, composing, drawing, onink, over, children }: {
    player: Player;
    /** Dragging draws. */
    pen: boolean;
    /** Somebody is writing, and the cursor stays there. */
    composing: boolean;
    /** What is drawn on a frame, and which; it shows on that one only. */
    drawing: { frame: number; ink: Ink } | null;
    onink: (frame: number, ink: Ink) => void;
    /** The controls lie over the picture, and go when nobody needs them. */
    over: boolean;
    children?: Snippet;
  } = $props();

  let video: HTMLVideoElement, frozen: HTMLCanvasElement;
  let touch = $state(matchMedia('(hover: none)').matches), stroking = $state(false);
  const ratio = $derived(player.film ? player.film.width / player.film.height : 16 / 9);
  const strokes = $derived(drawing && !player.playing && player.frame === drawing.frame ? drawing.ink : []);
  const quiet = $derived(over && !player.awake && !player.scrubbing && (player.playing || touch || strokes.length > 0));
  /** Somebody else's drawing is drawn again as its comment opens. One's own is there as it is made. */
  let drawn = $state(1);
  const pens = new Spring(1, (v) => (drawn = v), { stiffness: 260, damping: 32 });
  const laid = $derived.by(() => {
    if (drawn > 0.995) return strokes;
    let left = Math.ceil(strokes.reduce((n, s) => n + s.length, 0) * drawn);
    return strokes.map((s) => { const some = s.slice(0, Math.max(left, 0)); left -= s.length; return some; }).filter((s) => s.length);
  });
  let before = '', begins = false;
  $effect(() => {
    const now = strokes.length ? `${player.frame} ${strokes.length} ${strokes[0]![0]}` : '';
    if (now !== before) {
      before = now;
      begins = !!now && !untrack(() => pen || stroking || composing);
      pens.snap(begins ? 0 : 1);
    }
    // Not over the picture that is about to go.
    if (begins && !player.going) { begins = false; pens.to(1); }
  });
  export const element = () => video;

  onMount(() => player.attach(video, video.closest<HTMLElement>('.stage')!));

  // One film gives way to the other: the last picture stays until there is a new one.
  let held = $state(false);
  $effect.pre(() => {
    void player.film?.src;
    if (video && player.had && video.readyState > 1) {
      frozen.width = video.videoWidth / 2; frozen.height = video.videoHeight / 2;
      frozen.getContext('2d')?.drawImage(video, 0, 0, frozen.width, frozen.height);
      held = true;
    }
  });
  $effect(() => { if (player.ready && held) setTimeout(() => (held = false), 60); });

  /* ---- pointer ---- */
  let pressed: [number, number] | null = null, tapAt = 0, tapSide = 0;
  const place = (e: PointerEvent): [number, number] => {
    const r = video.getBoundingClientRect(), in1 = (v: number) => Math.round(Math.min(Math.max(v, 0), 1) * 1e4) / 1e4;
    return [in1((e.clientX - r.left) / r.width), in1((e.clientY - r.top) / r.height)];
  };
  function down(e: PointerEvent) {
    if (e.button) return;
    touch = e.pointerType === 'touch'; pressed = place(e);
    if (!pen) return player.hold(e);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    // A drawing belongs to one frame, so the film waits there.
    player.pause();
    const ink = strokes.length ? strokes : [];
    if (ink.length < 40) { stroking = true; onink(player.frame, [...ink, [pressed]]); }
  }
  function move(e: PointerEvent) {
    if (e.pointerType !== 'touch') { touch = false; if (!stroking) player.wake(); }
    if (!stroking || !drawing || !pressed) return;
    const p = place(e), last = drawing.ink[drawing.ink.length - 1]!, r = video.getBoundingClientRect();
    if (last.length >= 400 || Math.hypot((p[0] - pressed[0]) * r.width, (p[1] - pressed[1]) * r.height) < 2.5) return;
    pressed = p;
    onink(drawing.frame, [...drawing.ink.slice(0, -1), [...last, p]]);
  }
  function up(e: PointerEvent) {
    if (e.button || !pressed) return;
    pressed = null;
    if (pen) { stroking = false; player.rest(); return; }
    if (player.normal(e)) return;
    if (e.pointerType !== 'touch') return player.tap();
    const x = place(e)[0], side = x < 0.35 ? -1 : x > 0.65 ? 1 : 0, twice = e.timeStamp - tapAt < 300 || player.bursting(side, e.timeStamp);
    if (side && twice && side === tapSide) { player.rest(); player.skip(10 * side, 60, e.timeStamp); }
    else if (player.awake) player.rest(); else player.wake();
    tapAt = e.timeStamp; tapSide = side;
  }
  function cancel() { player.normal(); pressed = null; stroking = false; }
  const appear = (_: Element) => ({ duration: still() ? 0 : 150, css: (t: number) => `opacity:${t};scale:${0.94 + t * 0.06}` });
</script>

<svelte:window onblur={cancel} />

<!-- svelte-ignore a11y_no_static_element_interactions, a11y_media_has_caption -->
<div class="film" class:pen class:quiet onpointerleave={(e) => { if (e.pointerType !== 'touch' && player.playing) player.rest(); }}>
  <video bind:this={video} src={player.film?.src ?? undefined} preload="auto" playsinline disableremoteplayback></video>
  <!-- Its own element: an iPhone takes a film's poster away as soon as it is sent anywhere, and has no picture yet. -->
  {#if player.film?.poster && !player.shows}<img src={player.film.poster} alt="" />{/if}
  <canvas bind:this={frozen} class:held aria-hidden="true"></canvas>
  <svg class="ink" viewBox="0 0 1000 {1000 / ratio}" aria-hidden="true">
    {#each laid as stroke}<path class="edge" d={line(stroke, ratio)} />{/each}
    {#each laid as stroke}<path d={line(stroke, ratio)} />{/each}
  </svg>
  <div class="touch" onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={cancel}
    onmousedown={(e) => composing && e.preventDefault()} ondblclick={() => !pen && !touch && player.fullscreen()} oncontextmenu={(e) => touch && e.preventDefault()}></div>

  {#if player.waiting}<svg class="turns waiting" viewBox="0 0 40 40" aria-hidden="true" transition:appear><circle cx="20" cy="20" r="17" /></svg>{/if}
  {#if touch && !pen && !player.waiting && (player.awake || !player.playing) && !strokes.length}
    <button class="big" transition:appear aria-label={player.playing ? 'Pause' : 'Play'} onclick={() => { player.toggle(); player.wake(); }}><Icon name={player.playing ? 'pause' : 'play'} size={24} /></button>
  {/if}
  {#if player.hint}
    {@const { kind, amount } = player.hint}
    <div class="hint over figures" class:left={kind === 'skip' && amount < 0} class:right={kind === 'skip' && amount > 0} role="status" transition:appear>
      {#if kind === 'fast'}{amount < 0 ? '−' : ''}{Math.abs(amount)}×
      {:else if kind === 'skip'}{amount > 0 ? '+' : '−'}{Math.abs(amount)} s
      {:else}<Icon name={amount ? 'speaker' : 'speaker-off'} /><i class="level"><b style:scale="{amount} 1"></b></i><span class="figure">{Math.round(amount * 100)}</span>{/if}
    </div>
  {/if}
  {@render children?.()}
</div>

<style>
  .film { border-radius: inherit; position: relative; overflow: hidden; background: #000; user-select: none; -webkit-user-select: none; -webkit-touch-callout: none; }
  .quiet { cursor: none; }
  .pen { cursor: crosshair; }
  video, img, canvas { display: block; position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; border-radius: inherit; }
  /* Never cropped: only the hair that rounding leaves at an edge. */
  :global(.stage:fullscreen) :is(video, img, canvas) { object-fit: contain; }
  canvas { opacity: 0; transition: opacity .24s; pointer-events: none; }
  canvas.held { opacity: 1; transition-duration: 0s; }
  video::-webkit-media-controls { display: none !important; }
  .touch, .ink { position: absolute; inset: 0; width: 100%; height: 100%; }
  .touch { touch-action: manipulation; }
  .pen .touch { touch-action: none; }
  .ink { pointer-events: none; }
  .ink path { fill: none; stroke: var(--mark); stroke-width: 4px; stroke-linecap: round; stroke-linejoin: round; vector-effect: non-scaling-stroke; }
  .ink .edge { stroke: rgb(0 0 0 / .22); stroke-width: 6.5px; }
  .big { position: absolute; left: calc(50% - 34px); top: calc(50% - 34px); width: 68px; height: 68px; border-radius: 50%; display: grid; place-items: center; color: #fff; background: rgb(12 10 9 / .38); -webkit-backdrop-filter: blur(18px) saturate(1.6); backdrop-filter: blur(18px) saturate(1.6); }
  .waiting { position: absolute; left: calc(50% - 22px); top: calc(50% - 22px); width: 44px; height: 44px; pointer-events: none; animation: turn .8s linear infinite; filter: drop-shadow(0 1px 6px rgb(0 0 0 / .4)); }
  .waiting circle { fill: none; stroke: #fff; stroke-width: 3; stroke-linecap: round; stroke-dasharray: 34 200; }
  @keyframes turn { to { rotate: 360deg; } }
  .hint { position: absolute; top: 16px; left: 50%; translate: -50% 0; height: 40px; padding: 0 16px; border-radius: 20px; display: flex; align-items: center; gap: 10px; font-weight: 500; white-space: nowrap; pointer-events: none; }
  .hint.left, .hint.right { top: 50%; translate: -50% -50%; }
  .hint.left { left: 18%; } .hint.right { left: 82%; }
  .level { width: 96px; height: 4px; border-radius: 2px; background: var(--press); overflow: hidden; }
  .level b { display: block; height: 100%; border-radius: 2px; background: var(--ink); transform-origin: 0 0; }
  .figure { min-width: 25px; text-align: right; }
</style>
