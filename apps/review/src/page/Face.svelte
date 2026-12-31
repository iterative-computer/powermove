<script lang="ts" module>
  /* @winkfold/avatars 2.6.1, pack `bauhaus` (MIT, faces/LICENSE): a face in one of the pack's six colours, as the app draws
     it (crates/shell/src/avatar.rs). */
  const all = import.meta.glob<string>('./faces/*.svg', { query: '?raw', import: 'default', eager: true });
  /** Of the body, what is drawn on it, and the edge. */
  const COLOURS = { yellow: ['#FFD531', '#FA8815', '#D45113'], green: ['#C5DA62', '#689E44', '#356943'], pink: ['#F599B6', '#DD487A', '#A3235B'], red: ['#F6334A', '#A61040', '#6C1136'], blue: ['#A1CAD7', '#4486AB', '#285579'], orange: ['#FF641B', '#C93420', '#942039'] };
  let drawn = 0;
</script>

<script lang="ts">
  import type { Visitor } from '@powermove/registry/wire';
  let { of, size = 32 }: { of: Pick<Visitor, 'face' | 'colour'>; size?: number } = $props();
  // Every drawing names its own parts, and many stand on one page.
  const own = `f${drawn++}-`;
  const svg = $derived.by(() => {
    const [body, ink, rim] = COLOURS[of.colour] ?? COLOURS.orange;
    return (all[`./faces/${of.face}.svg`] ?? '').replaceAll('{body}', body!).replaceAll('{ink}', ink!).replaceAll('{rim}', rim!).replace(/(id="|url\(#|href="#)f-/g, `$1${own}`);
  });
</script>

<span class="face" aria-hidden="true" style:width="{size}px" style:height="{size}px">{@html svg}</span>

<style>
  .face { display: block; flex: none; border-radius: 24%; overflow: hidden; background: var(--wash); }
  .face :global(svg) { display: block; width: 100%; height: 100%; }
</style>
