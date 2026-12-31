<script lang="ts">
  /* Glass that grows out of the button that was pressed into a panel, and back into it: one shape on one spring, so that it may
     turn round at any moment. What stands in it stays where it is and comes up; only the glass moves. */
  import { onMount, type Snippet } from 'svelte';
  import { Spring, still } from './motion';
  let { from, width, label, onclosed, says, children }: {
    from: HTMLElement; width: number; says: string;
    /** What the button shows, which gives way. */
    label: Snippet;
    onclosed: () => void; children: Snippet<[close: () => void]>;
  } = $props();
  const ROUND = 28;
  let sheet: HTMLDivElement, room: HTMLDivElement, words: HTMLSpanElement;
  let grown: Spring, tall: Spring, closing = false;

  export function close() { if (closing) return; closing = true; sheet.inert = true; grown.to(0); }
  function lay() {
    const b = from.getBoundingClientRect(), v = Math.max(0, grown.value), wide = Math.min(width, innerWidth - 20), mix = (a: number, z: number) => a + (z - a) * v;
    const w = mix(b.width, wide), h = mix(b.height, tall.value), right = Math.min(b.right, innerWidth - 10), left = Math.max(10, right - wide);
    sheet.style.width = `${w}px`; sheet.style.height = `${h}px`;
    // Its trailing top corner stays on the button's.
    sheet.style.transform = `translate(${mix(b.left, left)}px,${b.top}px)`;
    sheet.style.borderRadius = `${mix(b.height / 2, ROUND)}px`;
    room.style.opacity = String(Math.min(1, Math.max(0, (v - 0.3) / 0.5)));
    room.style.width = `${wide}px`;
    words.style.opacity = String(Math.max(0, 1 - v * 3.5));
    from.style.opacity = '0';
  }
  onMount(() => {
    const before = document.activeElement as HTMLElement | null;
    grown = new Spring(0, lay, { stiffness: 460, damping: 36 }, () => { if (closing) onclosed(); });
    tall = new Spring(room.offsetHeight, lay);
    lay(); grown.to(1);
    room.querySelector<HTMLElement>('[data-first], button, a, input, textarea')?.focus({ preventScroll: true, focusVisible: before?.matches(':focus-visible') ?? false } as FocusOptions);
    const size = new ResizeObserver(() => { if (still() || grown.value < 0.02) tall.snap(room.offsetHeight); else tall.to(room.offsetHeight); });
    size.observe(room); addEventListener('resize', lay);
    return () => { size.disconnect(); removeEventListener('resize', lay); grown.stop(); tall.stop(); from.style.opacity = ''; from.focus({ preventScroll: true, focusVisible: false } as FocusOptions); };
  });
</script>

<svelte:window onkeydowncapture={(e) => { if (e.key === 'Escape') { e.stopPropagation(); close(); } }} />
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="veil" onpointerdown={close}></div>
<div class="sheet over" bind:this={sheet} role="dialog" aria-label={says} tabindex="-1">
  <span class="words" bind:this={words} aria-hidden="true">{@render label()}</span>
  <div class="room" bind:this={room}>{@render children(close)}</div>
</div>

<style>
  .veil { position: fixed; inset: 0; z-index: 20; }
  .sheet { position: fixed; left: 0; top: 0; z-index: 21; overflow: hidden; will-change: transform, width, height; --over: light-dark(rgb(255 255 255 / .98), rgb(46 42 39 / .98)); }
  .room { position: absolute; right: 0; top: 0; }
  .words { position: absolute; right: 0; top: 0; pointer-events: none; }
</style>
