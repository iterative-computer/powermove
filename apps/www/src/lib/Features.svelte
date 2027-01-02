<script lang="ts">
  import Zap from '@lucide/svelte/icons/zap';
  import PanelsTopLeft from '@lucide/svelte/icons/panels-top-left';
  import Layers from '@lucide/svelte/icons/layers';
  import AppPreview from './AppPreview.svelte';
</script>

<section id="agent" aria-labelledby="features-title">
  <h2 id="features-title">Build <em>entirely new</em> creative software.</h2>
  <p class="intro">Describe the app you want. The agent builds its panels, tools, layout, and look right inside Powermove.</p>
  <div class="feature" id="features">
    <div class="demo">
      <AppPreview label="Powermove as a 3D modeling app, with a viewport, scene collection, object properties, and keyframe timeline">
        <img src="/showcase/modeling.webp" alt="" width="1440" height="898" loading="lazy" />
        <span class="viewport"></span>
        <span class="scene"></span>
        <span class="properties"></span>
        <span class="timeline"></span>
      </AppPreview>
    </div>
    <div id="extensions">
      <article>
        <h3><Zap size={22} color="var(--icon-accent)" />Watch it appear live</h3>
        <p>New panels, effects, and interfaces load into the open app in under a second once they’re built. No restart, and your project stays open.</p>
      </article>
      <article>
        <h3><PanelsTopLeft size={22} color="var(--icon-accent)" />Change the interface</h3>
        <p>Ask for a custom panel or layout. To switch, open Settings → Mods &amp; Extensions and choose a saved interface.</p>
      </article>
      <article>
        <h3><Layers size={22} color="var(--icon-accent)" />Keep what works</h3>
        <p>Switch extensions on or off, or restore an earlier version of an interface. Panels, effects, themes, and keymaps all use the same extension system.</p>
      </article>
    </div>
  </div>
</section>

<style>
  h2 { text-wrap: balance; }
  #agent .intro {
    margin-top: 16px;
    max-width: 560px;
    font-size: 19px;
    line-height: 27px;
    letter-spacing: -0.1px;
  }
  .feature {
    margin-top: 36px;
    display: grid;
    grid-template-columns: 872fr 420fr;
    align-items: start;
    gap: 4.72%;
  }
  #extensions { padding-top: 8px; max-width: 400px; }
  h3 { display: flex; gap: 10px; align-items: center; }
  article p { margin-top: 8px; }
  article + article { margin-top: 44px; }
  .demo {
    padding: 3.67%;
    border-radius: var(--r-xl);
    background: linear-gradient(135deg, #f5eee3, #ffdbbd, #f3e6db);
    overflow: hidden;
  }
  img { width: 100%; aspect-ratio: 808 / 504; border-radius: 10px; box-shadow: 0 8px 22px #51230d33; }

  /* Panel bounds are relative to the 808 × 504 app window. */
  @media (prefers-reduced-motion: no-preference) {
    span {
      position: absolute;
      visibility: var(--transition-visibility, visible);
      border-radius: var(--r-md);
      background: radial-gradient(circle, #f0733380 0.9px, transparent 1.7px) 0 0 / 10px 10px #111715;
      animation: viewport 10.8s ease-out infinite var(--play-state);
    }
    .viewport { inset: 5.95% 25.87% 29.56% 24.13%; }
    .scene { inset: 6.75% 0.5% 65.08% 74.13%; animation-name: scene; }
    .properties { inset: 35.71% 0.5% 2.78% 74.13%; animation-name: properties; }
    .timeline { inset: 70.83% 26.24% 2.98% 24.75%; animation-name: timeline; }
  }
  @keyframes viewport { 0%, 8.33%, 95.83%, 100% { opacity: 1; } 12.04%, 92.59% { opacity: 0; } }
  @keyframes scene { 0%, 17.59%, 95.83%, 100% { opacity: 1; } 21.3%, 92.59% { opacity: 0; } }
  @keyframes properties { 0%, 25%, 95.83%, 100% { opacity: 1; } 28.7%, 92.59% { opacity: 0; } }
  @keyframes timeline { 0%, 32.41%, 95.83%, 100% { opacity: 1; } 36.11%, 92.59% { opacity: 0; } }
  @media (max-width: 1170px) {
    .feature { grid-template-columns: 1.7fr 1fr; gap: 32px; }
    article + article { margin-top: 24px; }
  }
  @media (max-width: 1000px) {
    .feature { grid-template-columns: 1fr; gap: 38px; }
    #extensions { display: grid; grid-template-columns: repeat(3, 1fr); gap: 22px; max-width: none; }
    article + article { margin-top: 0; }
  }
  @media (max-width: 800px) {
    #agent .intro { font-size: 17px; line-height: 25px; }
    #extensions { grid-template-columns: 1fr; gap: 30px; }
  }
  @media (max-width: 690px) { .feature { margin-top: 30px; } }
</style>
