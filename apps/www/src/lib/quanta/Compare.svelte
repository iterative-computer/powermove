<script lang="ts">
  import { onMount } from 'svelte';
  import { DIFFERENCE, HIGH_NOTE, SOFA_CREDIT, highOf, long } from './benchmarks';

  const scenes = [
    { name: 'Tablet', file: 'hero', high: highOf('Tablet, hero shot'), alt: 'A tablet and stylus on white' },
    { name: 'Chrome', file: 'chrome', high: highOf('Chrome, glass and plastic'), alt: 'Chrome and glass spheres in front of a red panel' },
    { name: 'Neon', file: 'neon', high: highOf('Thin neon tubes'), alt: 'Thin neon tubes over a dark glossy floor' },
    { name: 'Sofa', file: 'sofa', high: highOf('Velvet sofa'), alt: 'A dark velvet sofa', credit: SOFA_CREDIT },
  ];
  let scene = $state.raw(scenes[0]);
  let section: HTMLElement;

  // Load the other scenes as the section nears, so switching never flashes.
  onMount(() => {
    const near = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      near.disconnect();
      for (const { file } of scenes.slice(1)) for (const from of ['quanta-high', 'cycles-reference']) new Image().src = `/quanta/${from}-${file}.webp`;
    }, { rootMargin: '400px' });
    near.observe(section);
    return () => near.disconnect();
  });
</script>

<section bind:this={section} aria-labelledby="compare-title">
  <div class="top">
    <div>
      <h2 id="compare-title"><span>Quanta</span> High vs. Cycles</h2>
      <p>{DIFFERENCE}</p>
    </div>
    <div class="picker" role="group" aria-label="Scene">
      {#each scenes as option (option.name)}
        <button aria-pressed={option === scene} onclick={() => (scene = option)}>{option.name}</button>
      {/each}
    </div>
  </div>
  <div class="pair">
    <figure>
      <figcaption>
        <b>Quanta High</b>
        <span class="time"><strong class="tabular">{long(scene.high.quanta)}</strong> per frame</span>
      </figcaption>
      <img src="/quanta/quanta-high-{scene.file}.webp" alt="{scene.alt}, rendered in Quanta High" width="1280" height="720" />
    </figure>
    <figure>
      <figcaption>
        <b>Blender Cycles</b><span class="kind">Long reference render</span>
        <span class="time"><strong class="tabular">{long(scene.high.cycles)}</strong> to match High</span>
      </figcaption>
      <img src="/quanta/cycles-reference-{scene.file}.webp" alt="{scene.alt}, rendered in Blender Cycles" width="1280" height="720" />
    </figure>
  </div>
  <p class="note desktop">{HIGH_NOTE}</p>
  {#if scene.credit}<p class="note">{scene.credit}</p>{/if}
</section>

<style>
  .top { display: flex; align-items: end; justify-content: space-between; gap: 20px; }
  .top p { margin-top: 14px; max-width: 526px; }
  .picker { display: flex; gap: 4px; padding: 4px; border-radius: 12px; background: var(--card); }
  button {
    width: 98px;
    height: 36px;
    border-radius: 8px;
    color: #c7c7c7;
    font-size: 15px;
    font-weight: 500;
    transition: opacity 120ms;
  }
  button:hover { opacity: 0.8; }
  button[aria-pressed='true'] { background: white; color: #16110e; }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: 20px; margin: 32px 0 16px; }
  figure { border-radius: 18px; background: var(--card); overflow: hidden; }
  figcaption { display: flex; align-items: center; gap: 12px; min-height: 60px; padding: 0 24px; }
  b { white-space: nowrap; font-size: 19px; font-weight: 500; }
  .kind { white-space: nowrap; font-size: min(14px, 3.7vw); font-weight: 500; color: #bdbdbd; }
  .time { margin-left: auto; font-size: 15px; line-height: 24px; color: #bdbdbd; white-space: nowrap; }
  strong { margin-right: 3px; font-size: 18px; color: white; }
  img { width: 100%; height: auto; }
  @media (max-width: 1250px) { .pair .kind { display: none; } }
  @media (max-width: 1000px) { .time { display: none; } .pair .kind { display: inline; margin-left: auto; } }
  @media (max-width: 800px) {
    h2 span { display: none; }
    .top { flex-direction: column; align-items: stretch; }
    .top p { max-width: 320px; }
    button { flex: 1 1 78px; }
    .pair { grid-template-columns: 1fr; gap: 14px; margin-block: 20px; }
    figcaption { min-height: 46px; padding-inline: 16px; }
    b { font-size: 16px; }
    .desktop { display: none; }
  }
</style>
