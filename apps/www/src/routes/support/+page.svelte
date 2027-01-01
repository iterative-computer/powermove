<script lang="ts">
  import { CLOUD, HELP } from '$lib/links';

  /* Support moved to the help site. Powermove 2.0.x opens this page as /support#ticket=…: the ticket goes on to the
     cloud, which signs the browser in to the help site, so those builds keep landing signed in. Anyone else goes
     straight to the help site. It runs inline, before the page loads anything, so the ticket never sits here. */
  const forward = `(function(){var m=location.hash.match(/^#ticket=([A-Za-z0-9_-]{43})$/);location.replace(m?${JSON.stringify(`${CLOUD}/v1/support/open`)}+'#ticket='+m[1]:${JSON.stringify(`${HELP}/support`)});})();`;
  const redirectScript = `<script>${forward}<\/script>`;
</script>

<svelte:head>
  <title>Support · Powermove</title>
  <meta name="robots" content="noindex" />
  <link rel="canonical" href="{HELP}/support" />
  {@html redirectScript}
  <noscript><meta http-equiv="refresh" content="0;url={HELP}/support" /></noscript>
</svelte:head>

<main class="wrap moved">
  <p>Support has moved to <a href="{HELP}/support">the help center</a>.</p>
</main>

<style>
  .moved { padding-block: 120px; font-size: var(--fs-lg); color: var(--tx-2); }
  .moved a { color: var(--tx); text-decoration: underline; text-underline-offset: 3px; }
</style>
