<script lang="ts">
  /* What is watched, whose it is and which one; and what they say to it in the end. */
  import Face from './Face.svelte';
  import Grow from './Grow.svelte';
  import Icon from './Icon.svelte';
  import type { Link } from './link.svelte';
  import { LAYOUT, still } from './motion';
  import Roll from './Roll.svelte';
  import { day } from './time';

  let { link, onwatch, onask }: { link: Link; onwatch: (id: string) => void; /** Changes are asked for, and which is the next thing to say. */ onask: () => void } = $props();
  let open = $state<'videos' | 'more' | null>(null), reporting = $state<'no' | 'writes' | 'sends' | 'sent'>('no'), reason = $state('');
  let chip = $state<HTMLButtonElement>(), more = $state<HTMLButtonElement>();
  const video = $derived(link.video), page = $derived(link.page!);
  const several = $derived(link.videos.length > 1 || (page.coming && link.videos.length > 0));
  const others = $derived((video?.answers ?? []).filter((a) => !a.mine));
  const groups = $derived((['approved', 'changes'] as const).map((answer) => ({ answer, by: others.filter((a) => a.answer === answer).map((a) => a.by) })).filter(({ by }) => by.length));
  const names = (by: { name: string }[]) => (by.length === 1 ? by[0]!.name : by.length === 2 ? `${by[0]!.name} and ${by[1]!.name}` : `${by[0]!.name} and ${by.length - 1} others`);

  async function report(e: Event, close: () => void) {
    e.preventDefault();
    if (!reason.trim() || reporting === 'sends') return;
    reporting = 'sends';
    try { await link.report(reason.trim()); reporting = 'sent'; reason = ''; setTimeout(close, 1400); } catch { reporting = 'writes'; link.tell({ text: 'Couldn’t send the report' }); }
  }
  const focus = (el: HTMLElement) => el.focus();
  /** What was a word becomes a button. */
  const bloom = (_: Element) => ({ duration: still() ? 0 : LAYOUT.duration, css: (t: number) => `opacity:${Math.min(1, t * 2)};scale:${0.8 + 0.2 * LAYOUT.at(t)}` });
</script>

<header>
  <div class="names">
    <h1 dir="auto">{page.title}</h1>
    <p class="by">From <bdi>{page.by}</bdi>{#if video}, {day(video.at)}{/if}</p>
  </div>
  <div class="tools">
    {#if several && video}
      <button class="chip" bind:this={chip} in:bloom onclick={() => (open = 'videos')} aria-haspopup="dialog" aria-label="Video {video.number} of {link.videos.length}, watch another">{@render which()}</button>
    {:else if video}<span class="chip only figures" title="Video {video.number}">V{video.number}</span>{/if}
    <button class="round more" bind:this={more} onclick={() => { reporting = 'no'; open = 'more'; }} aria-haspopup="dialog" aria-label="More"><Icon name="more" /></button>
  </div>
</header>

{#if video}
  <div class="says" role="group" aria-label="Your answer">
    <button class="pill" class:main={link.answer === 'changes'} class:faint={link.answer === 'approved'} aria-pressed={link.answer === 'changes'} onclick={() => { if (link.answer !== 'changes') onask(); void link.decide(link.answer === 'changes' ? null : 'changes'); }}>
      <Roll check={link.answer === 'changes'} text={link.answer === 'changes' ? 'Changes Requested' : 'Request Changes'} />
    </button>
    <button class="pill" class:main={link.answer !== 'changes'} class:faint={link.answer === 'changes'} aria-pressed={link.answer === 'approved'} onclick={() => link.decide(link.answer === 'approved' ? null : 'approved')}>
      <Roll check={link.answer === 'approved'} text={link.answer === 'approved' ? 'Approved' : 'Approve'} />
    </button>
  </div>
  {#if groups.length}
    <ul class="answers">
      {#each groups as { answer, by } (answer)}
        <li title={by.map((b) => b.name).join(', ')}><span class="stack">{#each by.slice(0, 3) as one (one.id)}<Face of={one} size={20} />{/each}</span><span class="fades" dir="auto">{names(by)} {answer === 'approved' ? 'approved' : 'requested changes'}</span></li>
      {/each}
    </ul>
  {/if}
{/if}

{#snippet which()}<span class="which figures"><Roll text="V{video?.number}" /><Icon name="chevron" size={12} /></span>{/snippet}
{#snippet dots()}<span class="round"><Icon name="more" /></span>{/snippet}

{#if open === 'videos' && chip}
  <Grow from={chip} width={300} says="Videos" label={which} onclosed={() => (open = null)}>
    {#snippet children(close)}
      <ul class="menu">
        {#if page.coming}<li class="film coming"><span class="still"><svg class="turns" viewBox="0 0 20 20"><circle cx="10" cy="10" r="7.5" /></svg></span><span><b>V{(link.newest?.number ?? 0) + 1}</b><small>On its way</small></span></li>{/if}
        {#each link.videos as v (v.id)}
          <li><button class="film" aria-current={v.id === video?.id} data-first={v.id === video?.id || null} onclick={() => { onwatch(v.id); close(); }}>
            <span class="still">{#if v.poster}<img src={v.poster} alt="" />{/if}</span><span><b>V{v.number}</b><small>Sent {day(v.at)}</small></span>{#if v.id === video?.id}<Icon name="check" />{/if}
          </button></li>
        {/each}
      </ul>
    {/snippet}
  </Grow>
{:else if open === 'more' && more}
  <Grow from={more} width={reporting === 'no' ? 220 : 300} says="More" label={dots} onclosed={() => (open = null)}>
    {#snippet children(close)}
      {#if reporting === 'no'}
        <ul class="menu">
          {#if page.download && video?.src}<li><a class="item" href={video.src} download="{page.title} V{video.number}.mp4" onclick={close}><Icon name="download" />Download</a></li>{/if}
          <li><button class="item" onclick={() => (reporting = 'writes')}><Icon name="flag" />Report</button></li>
        </ul>
      {:else if reporting === 'sent'}<p class="thanks" role="status"><Icon name="check" />Thank you. We’ll look at it.</p>
      {:else}
        <form class="report" onsubmit={(e) => report(e, close)}>
          <label for="reason">What’s wrong with this page?</label>
          <textarea id="reason" rows="3" maxlength="1000" dir="auto" bind:value={reason} use:focus></textarea>
          <button class="pill main" disabled={!reason.trim() || reporting === 'sends'}>Report</button>
        </form>
      {/if}
    {/snippet}
  </Grow>
{/if}

<style>
  header { display: flex; align-items: flex-start; gap: 12px; padding: 10px 2px 14px 10px; }
  .names { flex: 1; min-width: 0; }
  h1 { font-size: 19px; line-height: 1.26; font-weight: 600; letter-spacing: -.018em; text-wrap: balance; overflow-wrap: anywhere; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 4; line-clamp: 4; overflow: hidden; }
  .by { margin-top: 2px; color: var(--second); font-size: 14px; line-height: 20px; overflow-wrap: anywhere; }
  .tools { display: flex; align-items: center; gap: 2px; margin-top: -4px; }
  .chip { height: 32px; border-radius: 16px; background: var(--wash); font-size: 13px; font-weight: 600; color: var(--ink); transition: background .14s, scale .14s; }
  button.chip:hover { background: var(--press); } button.chip:active { scale: .96; }
  .which { display: flex; align-items: center; gap: 6px; height: 32px; padding: 0 11px 0 13px; font-size: 13px; font-weight: 600; }
  .only { display: grid; place-items: center; padding: 0 8px; background: none; color: var(--muted); }

  .says { display: flex; gap: 8px; }
  .says .pill { flex: 1 1 0; padding: 0 8px; }
  .faint { color: var(--muted); }
  .answers { display: grid; gap: 8px; padding: 14px 10px 4px; font-size: 13px; line-height: 20px; color: var(--second); }
  .answers li { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .stack { display: flex; } .stack > :global(.face + .face) { margin-left: -6px; box-shadow: 0 0 0 1.5px light-dark(#f6f4f1, #2b2623); }

  .menu { padding: 8px; } .menu > li + li { padding-top: 2px; }
  .item, .film { display: flex; align-items: center; gap: 12px; width: 100%; border-radius: 20px; text-align: left; transition: background .12s; }
  .item { height: 40px; padding: 0 14px; font-weight: 500; }
  .item > :global(span) { color: var(--second); }
  .film { padding: 6px 14px 6px 6px; } .film > :global(.check) { margin-left: auto; }
  .item:hover, button.film:hover { background: var(--wash); } .item:active, button.film:active { background: var(--press); }
  .still { width: 80px; height: 45px; flex: none; border-radius: 14px; overflow: hidden; background: var(--wash); display: grid; place-items: center; }
  .still img { width: 100%; height: 100%; object-fit: cover; }
  .film b { display: block; font-weight: 600; font-size: 14px; line-height: 19px; } .film small { display: block; font-size: 13px; line-height: 18px; color: var(--muted); }
  .turns { width: 18px; animation: turn .9s linear infinite; } .turns circle { fill: none; stroke: var(--second); stroke-width: 2; stroke-linecap: round; stroke-dasharray: 16 100; }
  @keyframes turn { to { rotate: 360deg; } }
  .report { display: grid; gap: 10px; padding: 16px 10px 10px; }
  .report label { padding: 0 8px; font-weight: 600; }
  .report textarea { resize: none; padding: 10px 14px; border-radius: 18px; background: var(--wash); }
  .report .pill:disabled { opacity: .4; }
  .thanks { display: flex; align-items: center; gap: 10px; padding: 20px; font-weight: 500; }
</style>
