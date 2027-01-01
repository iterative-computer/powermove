<script lang="ts">
  import ArrowRight from '@lucide/svelte/icons/arrow-right';
</script>

<section id="quanta" aria-labelledby="quanta-title">
  <img src="/quanta/quanta-high-chrome.webp" alt="Chrome and glass spheres reflecting a red panel" width="1280" height="720" loading="lazy" />
  <div>
    <h2 id="quanta-title">Render 3D with <b>Quanta</b>.</h2>
    <p>Powermove’s built-in renderer puts 3D scenes right in your timeline, alongside footage, text, and effects. No exporting or relinking.</p>
    <a href="/quanta">Explore Quanta <ArrowRight size={17} /></a>
  </div>
  <small>Rendered in Quanta High</small>
</section>

<style>
  section {
    margin-top: 84px;
    position: relative;
    display: flex;
    align-items: center;
    min-height: 352px;
    border-radius: 18px;
    background: #f6f5f8;
    color: #1d1b19;
    overflow: hidden;
  }
  img {
    position: absolute;
    top: -16px;
    right: 0;
    width: min(684px, 50.4%);
    height: calc(100% + 33px);
    object-fit: cover;
    mask-image: linear-gradient(90deg, transparent, #000 110px);
  }
  div { position: relative; max-width: 606px; padding: 36px 0 36px 50px; }
  b { font-weight: inherit; color: #b6430c; }
  section p { margin: 16px 0 26px; max-width: 516px; font-size: 19px; line-height: 27px; letter-spacing: -0.1px; color: #585451; }
  a {
    display: inline-flex;
    align-items: center;
    gap: 10px;
    height: 44px;
    padding: 0 18px;
    border-radius: 8px;
    background: #1d1b19;
    color: white;
    font-size: 15.5px;
    font-weight: 500;
    transition: background 130ms, scale 130ms;
  }
  a:hover { background: #393531; }
  a:active { scale: 0.98; }
  small { position: absolute; right: 24px; bottom: 18px; font-size: 14px; line-height: 20px; color: #645f59; }
  @media (max-width: 1000px) { div { max-width: 56%; padding-left: 32px; } }
  @media (max-width: 800px) {
    section { flex-direction: column; align-items: stretch; }
    img { position: static; order: 1; width: 100%; height: auto; aspect-ratio: 16 / 10; mask-image: linear-gradient(transparent, #000 60px); }
    div { max-width: none; padding: 28px 24px 0; }
    section p { font-size: 17px; line-height: 25px; }
  }
</style>
