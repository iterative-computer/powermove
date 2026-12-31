<script lang="ts">
  /* Where a comment is written. It belongs to the frame of its first letter, or of its drawing, or to the whole video. */
  import { onDestroy } from 'svelte';
  import type { Ink, PageVideo, Visitor } from '@powermove/registry/wire';
  import Face from './Face.svelte';
  import Icon from './Icon.svelte';
  import type { Link } from './link.svelte';
  import type { Player } from './player.svelte';
  import { clock } from './time';

  let { link, player, video, me, pen = $bindable(), drawing = $bindable(), composing = $bindable(), onsent }: {
    link: Link; player: Player; video: PageVideo; me: Visitor;
    pen: boolean; drawing: { frame: number; ink: Ink } | null; composing: boolean;
    onsent: (id: string, from: HTMLElement) => void;
  } = $props();

  // Turning a phone puts another box in this one's place, and nobody is told that it lost the cursor.
  onDestroy(() => (composing = false));

  let words: HTMLTextAreaElement, face: HTMLSpanElement;
  let text = $state(''), frame = $state<number | null>(null), whole = $state(false);
  const ink = $derived(drawing?.ink ?? []), ready = $derived(!!text.trim());
  const pinned = $derived(text.trim() || ink.length ? frame : null);

  // Unsent words are kept, each with its video.
  let of = '';
  $effect.pre(() => {
    if (video.id === of) return;
    of = video.id;
    const kept = link.draft(of);
    text = kept?.text ?? ''; frame = kept?.frame ?? null; whole = kept?.whole ?? false; pen = false;
    drawing = kept?.ink.length && kept.frame !== null ? { frame: kept.frame, ink: kept.ink } : null;
  });
  function save() { link.hold(of, text.trim() || ink.length ? { text, frame, whole, ink } : null); }

  export function focus() { words.focus(); }
  function typed() {
    if (!text.trim() && !ink.length) frame = null; else frame ??= player.now();
    save();
  }
  /** Drawn on the picture: the comment is that frame's. */
  export function drew(at: number, next: Ink) { drawing = { frame: at, ink: next }; frame = at; whole = false; save(); }
  function draw() { pen = !pen; if (pen) { player.pause(); whole = false; if (drawing) player.seek(drawing.frame); if (matchMedia('(hover: hover)').matches) words.focus(); } }
  function undo() {
    drawing = drawing && drawing.ink.length > 1 ? { ...drawing, ink: drawing.ink.slice(0, -1) } : null;
    typed();
  }
  function send(e: Event) {
    e.preventDefault();
    if (!ready) return words.focus();
    const id = link.send({ videoId: video.id, frame: whole ? null : (frame ?? player.now()), text: text.trim(), ink: whole ? [] : ink });
    text = ''; frame = null; whole = false; drawing = null; pen = false; save();
    onsent(id, face);
  }
  function key(e: KeyboardEvent) {
    if (e.key === 'Escape') { if (pen) pen = false; else words.blur(); e.stopPropagation(); }
    else if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) send(e);
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<form onsubmit={send} onfocusin={() => (composing = true)} onfocusout={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node)) composing = false; }} class:busy={composing || ready || ink.length > 0 || pen}
  onmousedown={(e) => { if (!(e.target as HTMLElement).closest('textarea')) { e.preventDefault(); if (!(e.target as HTMLElement).closest('button')) words.focus(); } }}>
  <div class="write">
    <span class="own" bind:this={face}><Face of={me} size={28} /></span>
    <textarea bind:this={words} bind:value={text} rows="1" maxlength="4000" dir="auto" enterkeyhint="send" placeholder="Write a comment" aria-label="Write a comment" oninput={typed} onkeydown={key}></textarea>
  </div>
  <div class="under"><div class="tools">
    <div class="about" class:whole role="group" aria-label="The comment is about">
      <button type="button" class="figures" aria-pressed={!whole} aria-label="This moment, {clock((pinned ?? player.frame) / player.rate)}" onclick={() => { whole = false; save(); }}>{clock((pinned ?? player.frame) / player.rate)}</button>
      <button type="button" aria-pressed={whole} onclick={() => { whole = true; pen = false; save(); }}>Whole Video</button>
    </div>
    {#if ink.length && !whole}<button type="button" class="round" aria-label="Undo the Last Stroke" title="Undo" onclick={undo}><Icon name="undo" /></button>{/if}
    <button type="button" class="round" class:on={pen} aria-pressed={pen} aria-label="Draw on the Picture" title="Draw" onclick={draw}><Icon name="draw" /></button>
    <button class="round send" class:ready aria-label="Send Comment" aria-disabled={!ready}><Icon name="arrow" /></button>
  </div></div>
</form>

<style>
  form { border-radius: var(--inner); background: var(--well); box-shadow: inset 0 0 0 .5px var(--line); padding: 6px; cursor: text; }
  .write { display: flex; gap: 10px; padding: 4px 4px 0; }
  .own { flex: none; height: 28px; }
  textarea { flex: 1; min-width: 0; resize: none; padding: 3px 6px 9px 0; line-height: 22px; field-sizing: content; min-height: 34px; max-height: 190px; }
  .tools { display: flex; align-items: center; gap: 4px; cursor: default; min-height: 0; }
  /* A phone has little room: there the rest of it comes with the keyboard. */
  @media (max-width: 760px) and (orientation: portrait) {
    .under { display: grid; grid-template-rows: 0fr; opacity: 0; visibility: hidden; transition: grid-template-rows .26s var(--ease), opacity .18s, visibility .26s; }
    .tools { overflow: hidden; }
    .busy .under { grid-template-rows: 1fr; opacity: 1; visibility: visible; }
    textarea { padding-bottom: 4px; min-height: 30px; max-height: 98px; }
    .write { padding-bottom: 4px; }
  }
  .about { position: relative; display: grid; grid-template-columns: auto auto; margin-right: auto; height: 32px; padding: 2px; border-radius: 16px; background: var(--wash); font-size: 13px; font-weight: 500; isolation: isolate; }
  .about button { min-width: 52px; padding: 0 12px; border-radius: 14px; color: var(--muted); transition: color .16s, background .2s; }
  .about button[aria-pressed='true'] { color: var(--ink); background: light-dark(#fff, rgb(245 245 244 / .14)); box-shadow: 0 0 0 .5px var(--line), 0 1px 2px rgb(0 0 0 / .08); }
  .about button:not([aria-pressed='true']):hover { color: var(--ink); }
  .on, .on:hover { background: var(--mark); color: #fff; }
  .send { background: var(--wash); color: var(--muted); }
  .send.ready, .send.ready:hover { background: var(--ink); color: var(--page); }
</style>
