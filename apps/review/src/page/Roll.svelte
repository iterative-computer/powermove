<script lang="ts">
  /* Words that change where they stand: the old ones go up into nothing as the new ones come from under them. */
  import Icon from './Icon.svelte';
  import { still } from './motion';
  let { text, check = false }: { text: string; check?: boolean } = $props();
  const roll = (_: Element, { way }: { way: number }) => ({
    duration: still() ? 0 : 260,
    css: (t: number) => `opacity:${t * t};transform:translateY(${(1 - t) * way * 60}%);filter:blur(${(1 - t) * 3}px)`,
  });
</script>

<span class="roll">{#key text}<span in:roll={{ way: 1 }} out:roll={{ way: -1 }}>{#if check}<Icon name="check" size={14} />{/if}{text}</span>{/key}</span>

<style>
  .roll { display: inline-grid; justify-items: center; }
  .roll > span { grid-area: 1 / 1; display: flex; align-items: center; gap: 7px; white-space: nowrap; }
</style>
