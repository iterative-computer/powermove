<script lang="ts">
  import { onMount, type Snippet } from 'svelte';
  import Pause from '@lucide/svelte/icons/pause';
  import Play from '@lucide/svelte/icons/play';

  let { label, children }: { label: string; children: Snippet } = $props();
  let frame: HTMLElement;
  let visible = $state(false);
  let paused = $state(false);
  let visibilityState = $state<DocumentVisibilityState>();

  onMount(() => {
    const observer = new IntersectionObserver(([entry]) => { visible = entry.isIntersecting; });
    observer.observe(frame);
    return () => observer.disconnect();
  });
</script>

<svelte:document bind:visibilityState />

<figure bind:this={frame} class:paused class:playing={visible && visibilityState === 'visible' && !paused}>
  <div role="img" aria-label={label}>{@render children()}</div>
  <button
    type="button"
    class:paused
    aria-label={paused ? 'Play preview' : 'Pause preview'}
    onclick={() => { paused = !paused; }}
  >
    {#if paused}<Play size={16} />{:else}<Pause size={16} />{/if}
  </button>
</figure>

<style>
  figure { position: relative; --play-state: paused; }
  .playing { --play-state: running; }
  /* Always leave a usable view when paused midway through a transition. */
  figure.paused { --transition-visibility: hidden; }
  button {
    display: grid;
    place-items: center;
    position: absolute;
    right: var(--preview-button-right, 12px);
    bottom: 12px;
    width: 36px;
    height: 36px;
    border-radius: 50%;
    background: #000b;
    color: #fff;
    transition: opacity 150ms;
  }
  @media (hover: hover) {
    figure:not(:hover) button:not(:focus-visible, .paused) { opacity: 0; }
  }
  @media (prefers-reduced-motion: reduce) { button { display: none; } }
</style>
