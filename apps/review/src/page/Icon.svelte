<script lang="ts">
  const all = import.meta.glob<string>('./icons/*.svg', { query: '?raw', import: 'default', eager: true });
  let { name, size = 16 }: { name: string; size?: number } = $props();
</script>

<span class={name} aria-hidden="true" style:width="{size}px" style:height="{size}px">{@html all[`./icons/${name}.svg`]}</span>

<style>
  span { display: grid; place-items: center; flex: none; }
  span :global(svg) { display: block; width: auto; height: 100%; }
  /* Pierre's arrow points back, and a send button's points up. */
  .arrow { rotate: 90deg; }
  /* Its turning arrow, turned back. */
  .undo { scale: -1 1; }
  .chevron :global(svg) { height: 100%; }
</style>
