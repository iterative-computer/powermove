<script lang="ts">
  /* The film's controls, on one capsule: under the picture, never on it, but for full screen and a phone held sideways. */
  import Face from './Face.svelte';
  import Icon from './Icon.svelte';
  import type { Said } from './link.svelte';
  import { still } from './motion';
  import type { Player } from './player.svelte';
  import { clock } from './time';

  let { player, notes, over, talks, ontalks, onopen }: {
    player: Player; notes: Said[]; over: boolean; onopen: (note: Said) => void;
    /** The comments stand beside it. Null where they can't be put away. */
    talks: boolean | null; ontalks: () => void;
  } = $props();

  let track: HTMLDivElement, dock: HTMLDivElement;
  let hover = $state.raw<{ x: number; frame: number; note?: Said } | null>(null), finger = $state(false);
  const dots = $derived(notes.filter((n): n is Said & { frame: number } => n.frame !== null));
  const away = $derived(over && !player.awake && !player.scrubbing && !hover && player.playing);
  const share = (frame: number) => (player.frames > 1 ? frame / (player.frames - 1) : 0);

  function at(e: PointerEvent) {
    const r = track.getBoundingClientRect(), x = Math.min(Math.max(e.clientX - r.left, 0), r.width);
    let note: (typeof dots)[number] | undefined, near = 9;
    for (const n of dots) { const far = Math.abs(share(n.frame) * r.width - x); if (far < near) { near = far; note = n; } }
    const frame = note ? note.frame : Math.round((x / r.width) * (player.frames - 1)), d = dock.getBoundingClientRect();
    hover = { x: r.left - d.left + (note ? share(frame) * r.width : x), frame, ...(note && { note }) };
    return frame;
  }
  let goOn = false;
  function grab(e: PointerEvent) {
    if (e.button) return;
    e.preventDefault(); track.setPointerCapture(e.pointerId); finger = e.pointerType === 'touch';
    goOn = player.playing; player.pause(); player.scrubbing = true; player.seek(at(e));
  }
  function drag(e: PointerEvent) { const frame = at(e); if (player.scrubbing) player.seek(frame); player.wake(); }
  function drop() {
    if (!player.scrubbing) return;
    player.scrubbing = false;
    // Letting go on a comment opens it.
    if (hover?.note) onopen(hover.note); else if (goOn) player.play();
    if (finger) hover = null;
  }
  function key(e: KeyboardEvent) {
    const by = { ArrowUp: 5, ArrowDown: -5, PageUp: 30, PageDown: -30 }[e.key];
    if (by) player.seek(player.frame + by * player.rate);
    else if (e.key === 'Home') player.seek(0);
    else if (e.key === 'End') player.seek(player.frames - 1);
    else return;
    e.preventDefault(); e.stopPropagation();
  }

  const strip = $derived(player.film?.strip ?? null);
  const wide = $derived(strip ? Math.round(Math.min(224, (strip.width / strip.height) * 150)) : 0);
  const cell = $derived.by(() => {
    if (!strip || !hover) return null;
    const n = Math.min(Math.round(hover.frame / strip.every), strip.count - 1), c = n % strip.columns, r = Math.floor(n / strip.columns);
    return { size: `${strip.columns * wide}px auto`, at: `${-c * wide}px ${-r * wide * (strip.height / strip.width)}px` };
  });
  let width = $state(0), long = $state(0);
  /** So many that they would run into each other: they are drawn small. */
  const crowd = $derived(dots.length > 6 && dots.length * 14 > long);
  const half = $derived((hover?.note ? Math.max(wide, 224) : Math.max(wide, 60)) / 2 + 6);
  const rise = (_: Element) => ({ duration: still() ? 0 : 140, css: (t: number) => `opacity:${t};transform:translateY(${(1 - t) * 6}px)` });
  const drip = (_: Element) => ({ duration: still() ? 0 : 340, css: (t: number) => { const s = 1 + 2.2 * (t - 1) ** 3 + 1.2 * (t - 1) ** 2; return `scale:${t === 0 ? 0 : s}`; } });
</script>

<!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
<div class="dock {over ? 'over' : 'glass'}" class:laid={over} class:away inert={away} bind:this={dock} bind:clientWidth={width} onmousedown={(e) => { if (!(e.target instanceof HTMLInputElement)) e.preventDefault(); }}>
  {#if hover}
    <div class="peek" transition:rise style:left="{Math.min(Math.max(hover.x, half), width - half)}px">
      <div class="card over" class:noted={hover.note} style:width={hover.note ? `${Math.max(wide, 224) + 12}px` : null}>
        {#if strip && cell}<div class="frame" style:width="{wide}px" style:aspect-ratio="{strip.width} / {strip.height}" style:background-image="url({JSON.stringify(strip.src)})" style:background-size={cell.size} style:background-position={cell.at}></div>{/if}
        {#if hover.note}
          <p class="who"><Face of={hover.note.by} size={20} /><span class="fades" dir="auto">{hover.note.mine ? 'You' : hover.note.by.name}</span><span class="when figures">{clock(hover.frame / player.rate)}</span></p>
          <p class="words" dir="auto">{hover.note.text}</p>
        {:else}<p class="time figures">{clock(hover.frame / player.rate)}</p>{/if}
      </div>
    </div>
  {/if}

  <button class="round big play" aria-label={player.playing ? 'Pause' : 'Play'} onclick={player.toggle}>
    <span class:off={player.playing}><Icon name="play" size={18} /></span><span class:off={!player.playing}><Icon name="pause" size={18} /></span>
  </button>
  <span class="clock figures">{clock(player.second)}</span>
  <div class="track" class:held={player.scrubbing} class:crowd bind:this={track} bind:clientWidth={long} role="slider" tabindex="0" aria-label="Time" aria-valuemin="0" aria-valuemax={Math.round(player.length)} aria-valuenow={player.second} aria-valuetext="{clock(player.second)} of {clock(player.length)}"
    onpointerdown={grab} onpointermove={drag} onpointerup={drop} onpointercancel={drop} onpointerleave={() => !player.scrubbing && (hover = null)} onkeydown={key}>
    <div class="line"><b class="done" style:transform="scaleX({player.part})"></b></div>
    {#each dots as n (n.id)}<i class="dot" class:near={hover?.note?.id === n.id} class:past={n.frame <= player.frame} style:left="{share(n.frame) * 100}%" in:drip out:drip></i>{/each}
    <div class="head" style:transform="translateX({player.part * 100}%)"><b></b></div>
  </div>
  <span class="clock end figures">{clock(player.length)}</span>
  {#if player.film?.audio}
    <div class="sound" class:fixed={!player.loud}>
      <label><input type="range" min="0" max="1" step="0.01" aria-label="Volume" value={player.muted ? 0 : player.volume} style:--v={player.muted ? 0 : player.volume} oninput={(e) => player.sound(+e.currentTarget.value, false)} onpointerup={(e) => e.currentTarget.blur()} /></label>
      <button class="round big" aria-label={player.muted ? 'Unmute' : 'Mute'} aria-pressed={player.muted} onclick={() => player.mute()}><Icon name={player.muted ? 'speaker-off' : 'speaker'} size={18} /></button>
    </div>
  {/if}
  {#if player.floats}<button class="round big pip" aria-label="Picture in Picture" title="Picture in Picture" onclick={player.float}><Icon name="pip" size={16} /></button>{/if}
  <button class="round big" aria-label={player.full ? 'Leave Full Screen' : 'Full Screen'} title={player.full ? 'Leave Full Screen' : 'Full Screen'} onclick={player.fullscreen}><Icon name="expand" size={16} /></button>
  {#if talks !== null && !player.full}<button class="round big" class:put={!talks} aria-pressed={talks} aria-label="Comments" title={talks ? 'Hide Comments' : 'Show Comments'} onclick={ontalks}><Icon name="comment" size={17} /></button>{/if}
</div>

<style>
  .dock { position: relative; display: flex; align-items: center; height: 52px; padding: 6px; border-radius: 26px; user-select: none; -webkit-user-select: none; }
  .laid { transition: opacity .2s, translate .32s var(--ease); }
  .away { opacity: 0; translate: 0 8px; }
  .big { width: 40px; height: 40px; color: var(--ink); }
  .put { color: var(--muted); }
  .play { position: relative; }
  .play span { grid-area: 1 / 1; transition: opacity .16s, scale .2s var(--ease), filter .16s; }
  .play .off { opacity: 0; scale: .5; filter: blur(3px); }
  .clock { flex: none; min-width: 32px; margin: 0 14px 0 8px; font-size: 13px; font-weight: 500; }
  .end { margin: 0 6px 0 14px; color: var(--muted); }

  .track { position: relative; flex: 1; min-width: 60px; height: 40px; touch-action: none; }
  .track:focus-visible { outline: 0; } .track:focus-visible .head b { outline: 2px solid var(--ink); outline-offset: 4px; }
  .line { position: absolute; left: 0; right: 0; top: 18px; height: 4px; border-radius: 2px; background: var(--press); overflow: hidden; transition: scale .16s; }
  .track:hover .line, .held .line { scale: 1 1.5; }
  .done { position: absolute; inset: 0; background: var(--ink); transform-origin: 0 0; }
  .dot { position: absolute; top: 15px; width: 10px; height: 10px; margin-left: -5px; border-radius: 50%; background: var(--mark); box-shadow: 0 0 0 2px light-dark(#fff, #2a2522); transition: scale .18s var(--ease); }
  .crowd .dot { top: 17px; width: 6px; height: 6px; margin-left: -3px; box-shadow: 0 0 0 1px light-dark(#fff, #2a2522); }
  .dot.near { scale: 1.4; } .crowd .dot.near { scale: 2; z-index: 1; }
  .head { position: absolute; inset: 0; pointer-events: none; }
  .head b { position: absolute; left: -7px; top: 13px; width: 14px; height: 14px; border-radius: 50%; background: var(--ink); box-shadow: 0 0 0 2.5px light-dark(#fff, #2a2522); scale: 0; transition: scale .18s var(--ease); }
  .track:hover .head b, .held .head b, .track:focus-visible .head b { scale: 1; }

  .sound { display: flex; align-items: center; }
  .sound label { display: flex; justify-content: flex-end; width: 0; overflow: hidden; opacity: 0; transition: width .28s var(--ease), opacity .16s; }
  .sound:not(.fixed):hover label, .sound:not(.fixed):focus-within label { width: 84px; opacity: 1; }
  input[type='range'] { appearance: none; -webkit-appearance: none; flex: none; width: 72px; height: 24px; margin: 0 6px; background: linear-gradient(var(--ink) 0 0) 0 50% / calc(var(--v) * 100%) 4px no-repeat, linear-gradient(var(--press) 0 0) 0 50% / 100% 4px no-repeat; }
  input::-webkit-slider-thumb { -webkit-appearance: none; width: 12px; height: 12px; border-radius: 50%; background: var(--ink); }
  input::-moz-range-thumb { width: 12px; height: 12px; border: 0; border-radius: 50%; background: var(--ink); }
  input:focus-visible { outline: 2px solid var(--ink); border-radius: 6px; }

  .peek { position: absolute; bottom: 60px; z-index: 3; width: 0; display: grid; justify-items: center; pointer-events: none; }
  .card { padding: 6px; border-radius: 18px; }
  .frame { border-radius: 12px; background-color: #000; margin: 0 auto; }
  .time { padding: 5px 8px 1px; text-align: center; font-size: 13px; line-height: 18px; font-weight: 500; }
  .who { display: flex; align-items: center; gap: 7px; padding: 8px 6px 0; font-size: 13px; line-height: 18px; font-weight: 600; }
  .when { margin-left: auto; color: var(--muted); font-weight: 500; }
  .words { padding: 4px 6px 5px; font-size: 13px; line-height: 18px; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; overflow: hidden; overflow-wrap: anywhere; }

  @media (hover: none) { .sound label { display: none; } .head b { scale: 1; } }
  @media (max-width: 520px) { .end, .pip { display: none; } .clock { margin: 0 12px 0 4px; } .sound { margin-left: 8px; } }
</style>
