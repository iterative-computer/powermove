<script lang="ts">
  import Download from '@lucide/svelte/icons/download';
  import { download } from '$lib/download.svelte';
  import AppPreview from './AppPreview.svelte';

  const views = [
    { name: 'editor', width: 3024, height: 1770 },
    { name: 'mockup', width: 3024, height: 1770 },
    { name: 'compositing', width: 3024, height: 1770 },
    { name: 'grading', width: 3024, height: 1770 },
    { name: 'lathe', width: 1440, height: 900 },
    { name: 'virtual-camera', width: 1440, height: 900 },
    { name: 'storyboard', width: 1440, height: 900 },
  ];
</script>

<div class="hero">
  <h1>The video editor that<br />morphs into <em>anything</em>.</h1>
  <p>
    <strong>Switch the whole interface.</strong> Edit video, then turn the app into a 3D mockup tool,
    a compositor, or a color grading suite. Need a tool that doesn’t exist yet? Describe it and the agent makes it.
  </p>
  <a class="pill" href={download.href} data-sveltekit-reload><Download size={17} />Download for Mac</a>

  <div class="views">
    <AppPreview label="Powermove switching between editing, device mockup, compositing, color grading, 3D modeling, virtual camera and storyboard interfaces">
      {#each views as view, i (view.name)}
        <img
          src="/showcase/{view.name}.webp"
          srcset="/showcase/{view.name}-small.webp 832w, /showcase/{view.name}.webp {view.width}w"
          sizes="(max-width: 690px) calc(100vw - 40px), (max-width: 1106px) 94vw, 1040px"
          alt=""
          class:narrow={view.width === 1440}
          width={view.width}
          height={view.height}
          fetchpriority={i < 2 ? 'high' : 'low'}
          style:animation-delay="{i === 0 ? 0 : 610 + (i - 1) * 4000}ms"
        />
      {/each}
      <div class="dots"></div>
    </AppPreview>
  </div>
</div>

<style>
  .hero { padding-top: 73px; text-align: center; }
  h1 { font-size: 56px; line-height: 1.06; letter-spacing: -0.036em; }
  .hero p { max-width: 640px; margin: 20px auto 24px; color: var(--tx-2); }
  strong { color: var(--tx); }
  .pill { min-height: 44px; padding: 0 18px; gap: 8px; font-size: 15.5px; }
  .views {
    max-width: 1040px;
    margin: 71.5px auto 0;
    /* The last three windows are 16:10, so they leave this much page on each side. */
    --side: 3.155%;
    --preview-button-right: calc(var(--side) + 12px);
  }
  img { width: 100%; height: auto; aspect-ratio: 1040 / 609; object-fit: cover; border-radius: 11px; }
  img.narrow { left: var(--side); width: calc(100% - 2 * var(--side)); height: 100%; aspect-ratio: auto; }
  img + img, .dots, .dots::before, .dots::after {
    position: absolute;
    inset: 0;
    opacity: 0;
  }

  .dots { visibility: var(--transition-visibility, visible); border-radius: 11px; }

  /* Swap the interface behind the opaque midpoint of the dot transition. */
  @media (prefers-reduced-motion: no-preference) {
    img { animation: first 28s step-end infinite var(--play-state); }
    img + img { animation-name: slide; }
    .dots {
      background: radial-gradient(circle at 2px 2px, #f07333e6 1.1px, transparent 1.9px) 0 0 / 20px 20px #100e0d;
      animation: switch 28s ease-out infinite var(--play-state), shape 28s step-end infinite var(--play-state);
    }
    .dots::before, .dots::after {
      content: '';
      background: radial-gradient(circle at 2px 2px, #f0733399 0.9px, transparent 1.7px) 0 0 / 10px 10px;
      animation: middle 28s ease-out infinite var(--play-state);
    }
    .dots::after {
      background: radial-gradient(circle at 2px 2px, #f0733366 0.7px, transparent 1.5px) 0 0 / 5px 5px;
      animation-name: fine;
    }
  }
  /* Seven views in 28s. The opening switch takes 350–920ms. Later
     switches start at 4090ms + 4s intervals and last 1140ms. */
  @keyframes slide { 0% { opacity: 1; } 14.285714%, 100% { opacity: 0; } }
  /* The first view leaves at 610ms and is back after the seventh, at 24610ms. */
  @keyframes first { 0% { opacity: 1; } 2.178571% { opacity: 0; } 87.892857%, 100% { opacity: 1; } }
  /* The dots take the shape of the window in view: narrow from 12610 to 24610ms. */
  @keyframes shape {
    0%, 87.892857%, 100% { clip-path: inset(0 round 11px); }
    45.035714% { clip-path: inset(0 var(--side) round 11px); }
  }
  @keyframes switch {
    0%, 1.25%, 14.607143%, 28.892857%, 43.178571%, 57.464286%, 71.75%, 86.035714% { opacity: 0; }
    1.642857%, 15.392857%, 29.678571%, 43.964286%, 58.25%, 72.535714%, 86.821429% { opacity: 1; }
    2.75%, 17.607143%, 31.892857%, 46.178571%, 60.464286%, 74.75%, 89.035714% { opacity: 1; }
    3.285714%, 18.678571%, 32.964286%, 47.25%, 61.535714%, 75.821429%, 90.107143%, 100% { opacity: 0; }
  }
  @keyframes middle {
    0%, 1.892857%, 15.892857%, 30.178571%, 44.464286%, 58.75%, 73.035714%, 87.321429% { opacity: 1; }
    2.125%, 16.357143%, 30.642857%, 44.928571%, 59.214286%, 73.5%, 87.785714% { opacity: 0; }
    2.267857%, 16.642857%, 30.928571%, 45.214286%, 59.5%, 73.785714%, 88.071429% { opacity: 0; }
    2.5%, 17.178571%, 31.464286%, 45.75%, 60.035714%, 74.321429%, 88.607143%, 100% { opacity: 1; }
  }
  @keyframes fine {
    0%, 1.642857%, 15.392857%, 29.678571%, 43.964286%, 58.25%, 72.535714%, 86.821429% { opacity: 1; }
    1.892857%, 15.892857%, 30.178571%, 44.464286%, 58.75%, 73.035714%, 87.321429% { opacity: 0; }
    2.5%, 17.178571%, 31.464286%, 45.75%, 60.035714%, 74.321429%, 88.607143% { opacity: 0; }
    2.75%, 17.607143%, 31.892857%, 46.178571%, 60.464286%, 74.75%, 89.035714%, 100% { opacity: 1; }
  }
  @media (max-width: 800px) {
    .hero { padding-top: 54px; }
    .hero p { max-width: 540px; }
  }
  @media (max-width: 690px) {
    h1 { font-size: clamp(26px, 8.9vw, 53px); }
    .hero p { font-size: 16px; line-height: 23px; }
    .views { margin-top: 48px; }
  }
</style>
