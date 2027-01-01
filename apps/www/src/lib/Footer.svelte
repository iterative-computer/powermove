<script lang="ts">
  import ArrowRight from '@lucide/svelte/icons/arrow-right';
  import BrandMark from '$lib/BrandMark.svelte';
  import { DISCORD, GITHUB, HELP, RELEASES } from '$lib/links';
  import { download, resolveDownload, stars } from '$lib/download.svelte';

  type Link = { label: string; href: string; external?: boolean };

  const year = new Date().getFullYear();
  const columns: { title: string; links: Link[] }[] = [
    {
      title: 'Product',
      links: [
        { label: 'Agent', href: '/#agent' },
        { label: 'Extensions', href: '/#extensions' },
        { label: 'Quanta 3D', href: '/quanta' },
        { label: 'Performance', href: '/#performance' },
        { label: 'Export', href: '/#export' },
        { label: 'Pricing', href: '/#pricing' },
        { label: 'FAQ', href: '/#faq' },
      ],
    },
    {
      title: 'Open source',
      links: [
        { label: 'Source code', href: GITHUB, external: true },
        { label: 'Releases', href: RELEASES, external: true },
      ],
    },
    {
      title: 'Company',
      links: [
        { label: 'Support', href: HELP, external: true },
        { label: 'Iterative Computer', href: 'https://iterative.computer', external: true },
        { label: 'Join our Discord', href: DISCORD, external: true },
        { label: 'hello@iterative.computer', href: 'mailto:hello@iterative.computer' },
        { label: 'Privacy', href: '/privacy' },
        { label: 'Terms', href: '/terms' },
      ],
    },
  ];

  $effect(() => { resolveDownload(); });
</script>

<footer class="site-footer container">
  <div class="foot-lead">
    <a class="brand-link" href="/#top" aria-label="Powermove home">
      <BrandMark variant="powermove" idPrefix="ftr" height={64} />
    </a>
    <p class="foot-line">An open-source video and motion editor for Apple silicon Macs, built for agents.</p>
    <div class="foot-cta">
      <a class="pill" href={download.href} data-sveltekit-reload>Download for Mac</a>
      <a class="pill glass" href={GITHUB} target="_blank" rel="noopener" title={stars.label ? `${stars.label} stars on GitHub` : undefined}>
        Star on GitHub
      </a>
    </div>
  </div>

  <nav class="foot-nav" aria-label="Footer">
    {#each columns as column (column.title)}
      <div>
        <h2>{column.title}</h2>
        <ul>
          {#each column.links as link (link.href)}
            <li>
              {#if link.external}
                <a href={link.href} target="_blank" rel="noopener">{link.label}<ArrowRight size={14} /></a>
              {:else}
                <a href={link.href}>{link.label}</a>
              {/if}
            </li>
          {/each}
        </ul>
      </div>
    {/each}
  </nav>

  <div class="foot-base">
    <span>© <span class="tabular">{year}</span> Iterative Computer</span>
    <span class="foot-meta">
      {#if download.version}<a href={RELEASES} target="_blank" rel="noopener">Version <span class="tabular" data-release-version>{download.version}</span></a>{/if}
      <a href="{GITHUB}/blob/main/LICENSE" target="_blank" rel="noopener">AGPL-3.0</a>
    </span>
  </div>
</footer>

<style>
  footer {
    display: grid;
    grid-template-columns: 618fr 700fr;
    gap: 72px 38px;
    margin-top: 112px;
    padding-block: 68px 28px;
    background: var(--foot);
    /* The band runs to the edges of the window. */
    box-shadow: 0 0 0 100vmax var(--foot);
    clip-path: inset(0 -100vmax);
    font-size: 14px;
  }
  .brand-link { display: block; width: fit-content; }
  .foot-line { margin-block: 16px; max-width: 360px; font-size: 17px; line-height: 24px; color: var(--secondary-text); }
  .foot-cta { display: flex; gap: 8px; flex-wrap: wrap; }
  .pill { min-height: 42px; font-size: 15px; padding-inline: 16px; }
  nav { display: grid; grid-template-columns: repeat(3, 1fr); gap: 38px; }
  h2 { font-size: 15px; font-weight: 500; line-height: 20px; color: var(--secondary-text); margin-bottom: 10px; }
  li { line-height: 30px; }
  li a { display: inline-flex; align-items: center; gap: 4px; }
  a:not(.pill) { transition: opacity 120ms; }
  a:not(.pill):hover { opacity: 0.7; }
  .foot-base, .foot-meta { display: flex; align-items: center; gap: 16px; }
  .foot-base {
    /* Keep the license reachable beside the floating support button. */
    padding-right: 52px;
    grid-column: 1 / -1;
    justify-content: space-between;
    flex-wrap: wrap;
    padding-top: 20px;
    border-top: 1px solid var(--divider);
    font-size: 12px;
    line-height: 19px;
    color: var(--secondary-text);
  }
  @media (max-width: 1170px) {
    footer { grid-template-columns: 1fr 1.6fr; }
    nav { gap: 20px; }
  }
  @media (max-width: 1000px) {
    footer { grid-template-columns: 1fr; gap: 40px; }
  }
  @media (max-width: 800px) { footer { margin-top: 88px; padding-top: 24px; } }
  @media (max-width: 690px) {
    nav { grid-template-columns: 1fr 1fr; }
    .foot-base { flex-direction: column; align-items: start; gap: 8px; }
    nav > div:last-child { grid-column: 1 / -1; }
    .pill { padding-inline: 10px; font-size: 13px; }
  }
</style>
