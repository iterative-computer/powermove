<script lang="ts">
  import Box from '@lucide/svelte/icons/box';
  import Download from '@lucide/svelte/icons/download';
  import Film from '@lucide/svelte/icons/film';
  import Layers from '@lucide/svelte/icons/layers';
  import Footer from '$lib/Footer.svelte';
  import Header from '$lib/Header.svelte';
  import Seo from '$lib/Seo.svelte';
  import { download } from '$lib/download.svelte';
  import { FAST_NOTE, SOFA_CREDIT, SPEED_CLAIM } from '$lib/quanta/benchmarks';
  import Compare from '$lib/quanta/Compare.svelte';
  import Timings from '$lib/quanta/Timings.svelte';

  const modes = [
    {
      name: 'Quanta Fast', use: 'For editing and most exports.', file: 'quanta-fast-corridor', alt: 'A dark corridor lined with pink and blue light strips',
      samples: '8 to 128', bounces: '8', caustics: 'Photon-traced caustics are bright, with slightly soft edges.',
    },
    {
      name: 'Quanta High', use: 'For final quality.', file: 'quanta-high-sofa', alt: 'A dark velvet sofa on a pale floor',
      samples: '32 to 4,096', bounces: '16', caustics: 'Path-traced caustics are sharp but can look dim with tiny lights.',
    },
  ];
  const gallery = [
    { title: 'Fabric sheen and soft shadows', mode: 'Quanta High', file: 'quanta-high-chair' },
    { title: 'Neon reflections', mode: 'Quanta Fast', file: 'quanta-fast-neon' },
    { title: 'Sixty coloured lamps', mode: 'Quanta High', file: 'quanta-high-many-lamps' },
  ];
  const workflow = [
    { icon: Layers, title: 'Layer 3D with footage and text', text: 'No exporting or relinking.' },
    { icon: Film, title: 'Reuse nearby frames', text: 'Quanta blends up to four frames on either side to reduce sampling.' },
    { icon: Box, title: 'Import 3D models', text: 'GLB, OBJ, FBX, USD, Alembic, PLY, STL, 3MF, STEP and Gaussian splats.' },
  ];
</script>

<Seo
  title="Powermove Quanta · 3D for your video timeline"
  description="Quanta is the 3D renderer built into Powermove. Cycles-level quality in High, and up to 15× faster than Cycles in Fast, measured at equal error."
  path="/quanta"
  image="/quanta/quanta-high-led-wall.webp"
  imageAlt="A wall of coloured LEDs behind a black sphere, rendered in Quanta High"
/>

<Header quiet />

<main class="home">
  <section class="hero" aria-labelledby="title">
    <h1 id="title">Powermove <em>Quanta</em></h1>
    <p class="tagline">Powerful 3D for your video timeline.</p>
    <div class="picture">
      <img src="/quanta/quanta-high-led-wall.webp" alt="A wall of coloured LEDs behind a black sphere and box, mirrored in the floor" width="1280" height="720" fetchpriority="high" />
      <span>LED wall &nbsp;/&nbsp; Quanta High</span>
    </div>
    <dl>
      <div><dt>High</dt><dd>Cycles-level quality</dd></div>
      <div><dt>Fast</dt><dd>{SPEED_CLAIM} <span>than Cycles</span></dd></div>
    </dl>
    <a class="pill" href={download.href} data-sveltekit-reload><Download size={17} />Download for Mac</a>
    <p class="note">{FAST_NOTE}</p>
  </section>

  <div class="container">
    <Compare />
    <Timings />

    <section aria-labelledby="modes-title">
      <h2 id="modes-title">Fast or High?</h2>
      <div class="modes">
        {#each modes as mode (mode.name)}
          <article>
            <img src="/quanta/{mode.file}.webp" alt={mode.alt} width="1280" height="720" loading="lazy" />
            <div>
              <h3>{mode.name}</h3>
              <p>{mode.use}</p>
              <dl>
                <div><dt>Samples per pixel</dt><dd>{mode.samples}</dd></div>
                <div><dt>Light bounces</dt><dd>{mode.bounces}</dd></div>
              </dl>
              <p class="caustics">{mode.caustics}</p>
            </div>
          </article>
        {/each}
      </div>
      <p class="note credit">{SOFA_CREDIT}</p>
    </section>

    <section aria-labelledby="gallery-title">
      <h2 id="gallery-title">Materials and light.</h2>
      <div class="gallery">
        {#each gallery as { title, mode, file } (file)}
          <figure>
            <img src="/quanta/{file}.webp" alt={title} width="1280" height="720" loading="lazy" />
            <figcaption><b>{title}</b>{mode}</figcaption>
          </figure>
        {/each}
      </div>
    </section>

    <section aria-labelledby="timeline-title">
      <h2 id="timeline-title">In your video timeline.</h2>
      <div class="timeline">
        <figure>
          <img src="/quanta/quanta-fast-hero.webp" alt="A tablet and stylus on white" width="1280" height="720" loading="lazy" />
          <figcaption><b>Tablet</b>Quanta Fast</figcaption>
        </figure>
        <div>
          {#each workflow as { icon: Icon, title, text } (title)}
            <article>
              <h3><Icon size={22} color="var(--icon-accent)" />{title}</h3>
              <p>{text}</p>
            </article>
          {/each}
        </div>
      </div>
    </section>
  </div>
</main>

<Footer />

<style>
  main :global(.note) { font-size: 14px; line-height: 20px; color: #aaa8a6; }
  img { object-fit: cover; }
  b { color: #f5f5f4; font-weight: 500; }

  /* ---- opening ---- */
  .home .hero {
    position: relative;
    isolation: isolate;
    display: flex;
    flex-direction: column;
    align-items: start;
    max-width: 1440px;
    height: 694px;
    margin: 0 auto;
    padding: 124px clamp(20px, 3vw, 42px) 20px;
  }
  h1 { font-size: 64px; line-height: 71px; letter-spacing: -2.3px; }
  h1 em { text-shadow: 0 0 17px #ff722ebd; }
  .hero .tagline { margin-top: 16px; font-size: 32px; line-height: 40px; letter-spacing: -0.85px; color: #ffffffce; }
  .hero dl { display: flex; gap: 32px; margin: 34px 0 32px; }
  .hero dt { font-size: 16px; line-height: 22px; font-weight: 500; color: #bdbdbd; }
  .hero dd { margin: 4px 0 0; font-size: 20px; line-height: 28px; font-weight: 500; letter-spacing: -0.2px; }
  .hero .pill { height: 44px; padding-inline: 18px; gap: 8px; font-size: 15.5px; }
  .hero .note { margin-top: auto; max-width: 800px; }
  .picture { position: absolute; inset: 0; z-index: -1; overflow: hidden; }
  .picture img {
    position: absolute;
    left: 390px;
    width: 1248px;
    height: 702px;
    max-width: none;
  }
  .picture::after {
    content: '';
    position: absolute;
    inset: 0;
    background:
      linear-gradient(transparent 522px, #000),
      linear-gradient(90deg, #000 446px, transparent 756px);
  }
  .picture span {
    position: absolute;
    right: clamp(20px, 3vw, 42px);
    bottom: 20px;
    z-index: 1;
    font-size: 14px;
    line-height: 20px;
    font-weight: 500;
    color: #bdbdbd;
  }
  @media (min-width: 1441px) { .picture img { mask-image: linear-gradient(90deg, #000 70%, transparent 84%); } }

  .container > :global(section:first-child) { margin-top: 104px; }

  /* ---- modes ---- */
  .modes { display: grid; grid-template-columns: 1fr 1fr; gap: 20px; margin-top: 32px; }
  .modes article { border-radius: 18px; background: var(--card); overflow: hidden; }
  .modes img { width: 100%; height: auto; aspect-ratio: 668 / 316; }
  .modes article > div { padding: 32px; }
  .modes h3 { font-size: 32px; line-height: 38px; font-weight: 400; letter-spacing: -0.65px; margin-bottom: 6px; }
  .modes dl { margin: 20px 0 0; }
  .modes dl div { display: flex; align-items: center; justify-content: space-between; height: 48px; border-top: 1px solid #ffffff21; }
  .modes dt { color: #bdbdbd; }
  .modes dd { margin: 0; font-weight: 500; }
  .caustics { padding-top: 16px; border-top: 1px solid #ffffff21; }
  .credit { margin-top: 12px; text-align: right; }

  /* ---- pictures ---- */
  figure img { width: 100%; border-radius: 16px; }
  figcaption { display: flex; align-items: center; justify-content: space-between; margin-top: 10px; line-height: 24px; font-size: 14px; font-weight: 500; color: #bdbdbd; }
  figcaption b { font-size: 17px; }
  .gallery { display: grid; grid-template-columns: 896fr 440fr; gap: 35px 20px; margin-top: 32px; }
  .gallery figure { display: flex; flex-direction: column; }
  .gallery figure:first-child { grid-row: span 2; }
  .gallery img { flex: 1; height: 0; min-height: 0; }
  .gallery figure + figure img { flex: none; height: auto; aspect-ratio: 440 / 235; }

  .timeline { display: grid; grid-template-columns: 872fr 420fr; align-items: center; gap: 64px; margin-top: 36px; }
  .timeline h3 { display: flex; align-items: center; gap: 10px; }
  .timeline article p { margin-top: 8px; }
  .timeline article + article { margin-top: 36px; }

  @media (max-width: 1170px) { .timeline { grid-template-columns: 1.5fr 1fr; gap: 32px; } }
  @media (max-width: 1000px) {
    .timeline { grid-template-columns: 1fr; }
    .home .hero { align-items: center; height: auto; padding-block: 30px 0; text-align: center; }
    h1 { font-size: clamp(34px, 10vw, 54px); line-height: 1.18; letter-spacing: -0.036em; }
    .hero .tagline { margin-top: 8px; font-size: 20px; line-height: 26px; letter-spacing: -0.5px; }
    .picture { position: relative; inset: auto; width: 100vw; height: clamp(290px, 52vw, 420px); margin-top: 8px; }
    .picture img { position: static; width: 100%; height: 100%; }
    .picture::after { inset: auto 0 0; height: 46px; background: linear-gradient(transparent, #000); }
    .picture span { right: 20px; bottom: 6px; font-size: 13px; font-weight: 400; color: #ccc; }
    .hero dl { flex-direction: column; gap: 3px; margin: 20px 0 22px; }
    .hero dl div { display: flex; flex-direction: row-reverse; justify-content: center; gap: 0.28em; font-size: min(18px, 4.6vw); line-height: 26px; white-space: nowrap; }
    .hero :is(dt, dd) { margin: 0; font-size: inherit; line-height: inherit; letter-spacing: 0; }
    .hero dt { font-weight: 400; color: #ffffffbe; }
    .hero dt::before { content: 'in '; }
    .hero dt::after { content: '.'; }
    .hero dd span { font-weight: 400; color: #ffffffbe; }
    .hero .note { margin-top: 24px; max-width: 560px; text-align: left; }
  }
  @media (max-width: 800px) {
    .home :global(section) { margin-top: 60px; }
    .container > :global(section:first-child) { margin-top: 60px; }
    .modes { grid-template-columns: 1fr; margin-top: 20px; }
    .modes article > div { padding: 20px; }
    .modes h3 { font-size: 27px; }
    .modes dt { font-size: 16px; }
    .modes img, .gallery figure img, .gallery figure + figure img { aspect-ratio: 350 / 197; height: auto; flex: none; }
    .credit { text-align: left; }
    .gallery { display: flex; flex-direction: column; gap: 28px; margin-top: 24px; }
    figcaption b { font-size: 16px; }
    .timeline { gap: 24px; margin-top: 24px; }
    .timeline article + article { margin-top: 26px; }
  }
</style>
