<script lang="ts">
  import Header from '$lib/Header.svelte';
  import Footer from '$lib/Footer.svelte';
  import Seo from '$lib/Seo.svelte';
  import { DISCORD, GITHUB, RELEASES, SUPPORT_EMAIL } from '$lib/links';
  import { download, resolveDownload } from '$lib/download.svelte';
  import { openSupport, startSupport } from '$lib/support';

  const DESCRIPTION = 'Get help with Powermove: ask Mallo, our support agent, talk to the community on Discord, or email the team.';

  $effect(() => {
    resolveDownload();
    void startSupport({ handoff: true });
  });
</script>

<Seo title="Support · Powermove" description={DESCRIPTION} path="/support" />

<Header />

<main class="wrap support">
  <h1>Support</h1>
  <p class="intro">Ask Mallo, Powermove’s support agent. Mallo knows the editor, your plan and your billing, and hands you to the team when a person should look. To ask about your own account, open Help ▸ Contact Support in Powermove: you arrive here signed in.</p>

  <div class="actions">
    <button class="pill light" type="button" onclick={() => openSupport()}>Ask Mallo</button>
    <a class="pill dark" href={DISCORD} target="_blank" rel="noopener">Join the Discord</a>
  </div>

  <h2>Other ways to reach us</h2>
  <ul class="contact">
    <li><span>Community</span><a href={DISCORD} target="_blank" rel="noopener">Discord</a></li>
    <li><span>Email</span><a href="mailto:{SUPPORT_EMAIL}">{SUPPORT_EMAIL}</a></li>
    <li><span>Bugs and ideas</span><a href="{GITHUB}/issues" target="_blank" rel="noopener">GitHub issues</a></li>
  </ul>

  <h2>Links</h2>
  <ul class="contact">
    <li><span>Download</span><a href={download.href}>{download.version ? `Powermove ${download.version} for Mac` : 'Powermove for Mac'}</a></li>
    <li><span>Release notes</span><a href={RELEASES} target="_blank" rel="noopener">Releases on GitHub</a></li>
    <li><span>Privacy</span><a href="/privacy">Privacy Policy</a></li>
    <li><span>Terms</span><a href="/terms">Terms of Service</a></li>
  </ul>
</main>

<Footer />

<style>
  .support { max-width: 68ch; padding-block: 120px 96px; }
  .support h1 { font-size: clamp(30px, 4vw, 44px); }
  .intro { margin-top: 12px; font-size: var(--fs-lg); line-height: 1.6; color: var(--tx-2); text-wrap: pretty; }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 24px; }
  .support h2 { margin-top: 48px; font-size: var(--fs-xl); letter-spacing: -0.01em; }
  .contact { margin-top: 8px; }
  .contact li { display: flex; justify-content: space-between; gap: 16px; padding-block: 12px; font-size: var(--fs-lg); }
  .contact li + li { box-shadow: inset 0 1px 0 var(--line); }
  .contact span { color: var(--tx-3); }
  .contact a { color: var(--tx); text-align: right; text-decoration: underline; text-decoration-color: var(--line-strong); text-underline-offset: 3px; }
  .contact a:hover { text-decoration-color: var(--tx); }
</style>
