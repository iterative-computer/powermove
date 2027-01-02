<script lang="ts">
  import '@powermove/tokens/tokens.css';
  import '../app.css';
  import { page } from '$app/state';
  import { startSupport } from '$lib/support';
  import { PAPER, themeOf } from '$lib/theme';

  let { children } = $props();

  // Cloudflare Web Analytics. The site token is public but lives in the
  // gitignored .env so the secret scan stays strict; unset means no beacon.
  const beaconToken = import.meta.env.VITE_CF_BEACON_TOKEN;

  const theme = $derived(themeOf(page.url.pathname));
  $effect.pre(() => { document.documentElement.dataset.theme = theme; });

  // Mallo, the support agent, in the corner of every page.
  $effect(() => { void startSupport(); });
</script>

<svelte:head>
  <meta name="theme-color" content={PAPER[theme]} />
  {#if beaconToken}
    {@html `<script defer src="https://static.cloudflareinsights.com/beacon.min.js" data-cf-beacon='${JSON.stringify({ token: beaconToken })}'></script>`}
  {/if}
</svelte:head>

{@render children()}

<style>
  @font-face {
    font-family: Geist;
    src: url('/fonts/geist-latin-variable.woff2') format('woff2');
    font-weight: 100 900;
    font-style: normal;
    font-display: swap;
  }
  @font-face {
    font-family: Geist;
    src: url('/fonts/geist-italic-variable.woff2') format('woff2');
    font-weight: 100 900;
    font-style: italic;
    font-display: swap;
  }
  :global(:root) {
    --font-geist-sans: Geist;
    --font-geist-mono: ui-monospace, 'SF Mono', Menlo, monospace;
  }
</style>
