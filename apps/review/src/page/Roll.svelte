<script lang="ts">
  /* Words that change where they stand: the old ones go up into nothing as the new ones come from under them. */
  import Icon from './Icon.svelte';
  import { POP, still } from './motion';
  let { text, check = false }: { text: string; check?: boolean } = $props();
  const roll = (_: Element, { way }: { way: number }) => ({
    duration: still() ? 0 : 260,
    css: (t: number) => `opacity:${Math.max(0, t * 1.7 - 0.7)};transform:translateY(${(1 - t) ** 2 * way * 80}%)`,
  });
  /** The check comes last, and lands. */
  const land = (_: Element) => ({ delay: still() ? 0 : 90, duration: still() ? 0 : 250, css: (t: number) => `scale:${POP.at(t)}` });
</script>

<span class="roll">{#key text}<span in:roll={{ way: 1 }} out:roll={{ way: -1 }}>{#if check}<i in:land|global><Icon name="check" size={14} /></i>{/if}{text}</span>{/key}</span>

<style>
  .roll { display: inline-grid; justify-items: center; }
  .roll > span { grid-area: 1 / 1; display: flex; align-items: center; gap: 7px; white-space: nowrap; }
</style>
