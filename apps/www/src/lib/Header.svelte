<script lang="ts">
  import ArrowRight from '@lucide/svelte/icons/arrow-right';
  import Menu from '@lucide/svelte/icons/menu';
  import X from '@lucide/svelte/icons/x';
  import BrandMark from '$lib/BrandMark.svelte';
  import { DISCORD, GITHUB, HELP, RELEASES } from '$lib/links';
  import { download } from '$lib/download.svelte';

  /** `quiet` gives phones a menu (the Quanta page). */
  let { quiet = false }: { quiet?: boolean } = $props();
  let open = $state(false);

  const links = [
    { name: 'Releases', href: RELEASES },
    { name: 'Community', href: DISCORD },
    { name: 'Support', href: HELP },
  ];
</script>

<header id="top" class:quiet>
  <div class="container">
    <nav aria-label="Main navigation">
      <a class="brand" href="/#top" aria-label="Powermove home">
        <BrandMark idPrefix="hdr" height={45} />
      </a>
      {#each links as link (link.href)}
        <a class="link" href={link.href} target="_blank" rel="noopener">
          {link.name}<ArrowRight size={14} color="var(--icon-dim)" />
        </a>
      {/each}
    </nav>
    <a class="pill glass" href={GITHUB} target="_blank" rel="noopener">GitHub <ArrowRight size={14} /></a>
    <a class="pill" href={download.href} data-sveltekit-reload>Download for Mac</a>
    {#if quiet}
      <button class="menu" aria-expanded={open} aria-controls="site-menu" aria-label={open ? 'Close menu' : 'Open menu'} onclick={() => (open = !open)}>
        {#if open}<X size={22} />{:else}<Menu size={22} />{/if}
      </button>
    {/if}
  </div>
  {#if quiet && open}
    <div class="sheet" id="site-menu">
      {#each links as link (link.href)}
        <a href={link.href} target="_blank" rel="noopener">{link.name}<ArrowRight size={14} color="var(--icon-dim)" /></a>
      {/each}
      <a class="pill glass" href={GITHUB} target="_blank" rel="noopener">GitHub <ArrowRight size={14} /></a>
    </div>
  {/if}
</header>

<style>
  .container, nav, .link { display: flex; align-items: center; }
  .container {
    height: 80px;
    gap: 10px;
    font-size: 14px;
    font-weight: 500;
  }
  nav { gap: 26px; margin-right: auto; }
  .brand { transform: translateY(-5px); }
  .link { gap: 5px; min-height: 36px; transition: opacity 120ms; }
  .link:hover { opacity: 0.6; }
  .menu, .sheet { display: none; }
  @media (max-width: 900px) { nav { gap: 14px; } }
  @media (max-width: 800px) {
    .link { display: none; }
    .quiet .container { height: 76px; gap: 8px; }
    .menu { display: grid; place-items: center; width: 44px; height: 44px; margin-right: -11px; }
    .sheet {
      display: flex;
      flex-direction: column;
      align-items: start;
      padding: 12px clamp(20px, 3vw, 42px);
      background: var(--card);
      font-size: 14px;
      font-weight: 500;
    }
    .sheet a { display: inline-flex; align-items: center; gap: 5px; min-height: 44px; }
  }
  @media (max-width: 690px) {
    .glass { display: none; }
    .pill { padding-inline: 10px; font-size: 13px; }
  }
</style>
