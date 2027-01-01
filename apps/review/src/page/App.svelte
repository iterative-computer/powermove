<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import type { Ink } from '@powermove/registry/wire';
  import { codeOf, type Net } from './api';
  import Box from './Box.svelte';
  import Comment from './Comment.svelte';
  import Dock from './Dock.svelte';
  import Film from './Film.svelte';
  import Gate from './Gate.svelte';
  import Glow from './Glow.svelte';
  import Head from './Head.svelte';
  import Icon from './Icon.svelte';
  import { Link, type Said } from './link.svelte';
  import { LAYOUT, Spring, still } from './motion';
  import { Player } from './player.svelte';
  import { CRAMPED, ROOM } from './room';

  let { secret, net }: { secret: string; net: Net } = $props();
  // One page is one link for as long as it is open.
  // svelte-ignore state_referenced_locally
  const link = new Link(secret, net), player = new Player();

  let film = $state<Film>(), glow = $state<Glow>(), box = $state<Box>(), list = $state<HTMLDivElement>();
  let pen = $state(false), composing = $state(false), drawing = $state.raw<{ frame: number; ink: Ink } | null>(null);
  /** The comment that was opened, whose drawing shows. */
  let opened = $state.raw<Said | null>(null);
  /** A phone held sideways: the picture has all of it. A window too narrow for two things side by side. */
  let low = $state(false), narrow = $state(false), talks = $state(true);
  const over = $derived(player.full || low);
  const video = $derived(link.video), ratio = $derived(video ? video.width / video.height : 16 / 9), inside = $derived(link.state === 'open' && !!link.me);
  const ink = $derived(drawing && (pen || composing || !opened) ? drawing : opened && opened.frame !== null && opened.ink.length ? { frame: opened.frame, ink: opened.ink } : drawing);
  // The one being talked about right now: the last that was passed, for four seconds.
  const near = $derived(opened && !player.playing ? opened.id : link.here.findLast((n) => n.frame !== null && player.frame >= n.frame - 1 && player.frame < n.frame + player.rate * 4)?.id);

  /* ---- the film ---- */
  let jump: number | null = null, was = '';
  $effect.pre(() => {
    const next = video;
    if (!next?.src) return void (player.film && player.load(null));
    const spots = link.keep.get('spots') ?? {}, spot = spots[next.id] ?? 0;
    // Another video goes on where this one was, since that is what somebody compares.
    const same = was && was !== next.id && player.film ? Math.round(player.second ? (player.frame / player.rate) * (next.frameRate.num / next.frameRate.den) : 0) : null;
    const at = jump ?? (was === next.id ? player.frame : same ?? (spot < next.frames - 2 * 25 ? spot : 0));
    jump = null; was = next.id;
    player.load(next, at);
  });
  let played = '';
  $effect(() => { if (player.playing && video && player.second > 0 && played !== video.id) { played = video.id; link.played(video.id); } });
  // Until somebody does something the film shows its poster; words and lines are about a real frame.
  $effect(() => { if (composing || pen) player.real(); });
  $effect(() => { if (link.state === 'gone' || link.taken !== null) player.pause(); });
  player.onplay = () => (opened = null);
  player.onrest = (frame) => { if (video) link.keep.set('spots', { ...link.keep.get('spots'), [video.id]: frame }); glow?.look(); };
  $effect(() => { void player.frame; if (!player.playing && player.shows) glow?.look(); });
  // Sideways the page itself scrolls, for that is when a phone's browser puts its bars away.
  $effect(() => { document.documentElement.classList.toggle('lying', low); if (!low) scrollTo(0, 0); });
  $effect(() => { document.title = link.page ? link.page.title : 'Powermove'; });

  function open(note: Said) {
    if (note.videoId !== video?.id) {
      const of = link.videos.find((v) => v.id === note.videoId);
      if (!of?.src) return;
      jump = note.frame ?? 0; pen = false; player.pause(); link.watch(note.videoId); opened = note;
      return;
    }
    if (note.frame === null) return;
    pen = false; player.pause(); player.seek(note.frame); player.rest(); opened = note;
    bring(note.id);
  }
  function watch(id: string) { opened = null; hushed = null; link.watch(id); }

  /* ---- a newer one ---- */
  let hushed = $state<string | null>(null), arrived = $state<string | null>(null), first = '';
  $effect.pre(() => { const n = link.newest?.id; if (!n) return; if (first && n !== first && video?.id !== n) arrived = n; first = n; });
  const news = $derived(!link.newest || !video || video.id === link.newest.id || hushed === link.newest.id + video.id ? null
    : arrived === link.newest.id ? { says: `V${link.newest.number} is here`, does: 'Watch' } : { says: `This is V${video.number}`, does: `Back to V${link.newest.number}` });

  /* ---- the list ---- */
  let reading = false, side = $state<HTMLElement>(), glides: Spring | null = null;
  /** Puts a comment in sight, if it isn't: a quarter in from the edge it was beyond. A hand on the list takes over. */
  function bring(id: string) {
    const row = list?.querySelector<HTMLElement>(`[data-id="${id}"]`), on = narrow ? side : list;
    if (!row || !on || low) return;
    const r = row.getBoundingClientRect(), o = on.getBoundingClientRect(), pad = o.height / 4;
    const by = r.top < o.top + 8 ? r.top - o.top - pad : r.bottom > o.bottom - 8 ? r.bottom - o.bottom + pad : 0;
    if (!by) return;
    glides?.stop();
    const from = on.scrollTop, to = Math.min(Math.max(from + by, 0), on.scrollHeight - on.clientHeight);
    glides = new Spring(0, (v) => { on.scrollTop = from + (to - from) * v; }, { stiffness: 260, damping: 30 });
    glides.to(1);
  }
  $effect(() => { if (near && player.playing && !reading) bring(near); });
  /** Another video has other comments: the panel goes from the height it had to the one it needs. */
  let tall = 0;
  $effect.pre(() => { void video?.id; tall = untrack(() => list?.offsetHeight ?? 0); });
  const swap = (el: HTMLElement) => {
    const to = el.offsetHeight;
    if (!settled || still() || !tall || !to) return { duration: 0 };
    const from = tall;
    return { duration: LAYOUT.duration, css: (t: number) => `flex:none;height:${from + (to - from) * LAYOUT.at(t)}px;opacity:${Math.min(1, t * 1.6)}` };
  };
  /** A sent comment: its face goes from the box to its place, and what it says comes up there. */
  async function sent(id: string, from: HTMLElement) {
    if (player.playing === false) opened = link.here.find((n) => n.id === id) ?? null;
    await tick();
    const row = list?.querySelector<HTMLElement>(`[data-id="${id}"]`), face = row?.querySelector<HTMLElement>('.face');
    if (!row || !face || !list) return;
    bring(id);
    if (still()) return;
    const start = from.getBoundingClientRect(), copy = face.cloneNode(true) as HTMLElement, words = row.querySelector<HTMLElement>('.body');
    Object.assign(copy.style, { position: 'fixed', left: '0', top: '0', zIndex: '15', transformOrigin: '0 0', pointerEvents: 'none' });
    document.body.append(copy); face.style.opacity = '0';
    words?.animate({ opacity: [0, 0, 1], transform: ['translateY(8px)', 'translateY(8px)', 'none'] }, { duration: 340, easing: 'cubic-bezier(.2,.9,.25,1)' });
    const size = face.offsetWidth, fly = new Spring(0, (v) => {
      const to = face.getBoundingClientRect(), k = start.width / size;
      copy.style.transform = `translate(${start.left + (to.left - start.left) * v}px,${start.top + (to.top - start.top) * v}px) scale(${k + (1 - k) * v})`;
    }, { stiffness: 380, damping: 32 }, () => { copy.remove(); face.style.opacity = ''; });
    fly.snap(0); fly.to(1);
  }
  /** Room for a row opens and closes; what is beside it moves with that. */
  const unfold = (row: HTMLElement) => {
    const high = row.offsetHeight;
    return { duration: still() || !settled ? 0 : LAYOUT.duration, css: (t: number) => `height:${high * LAYOUT.at(t)}px;opacity:${t * t};overflow:hidden` };
  };
  let settled = false;

  // As at the gate: without room over the keyboard it goes again, and why is said beside the box.
  $effect(() => { if (composing && high < CRAMPED) { (document.activeElement as HTMLElement).blur(); link.tell({ text: ROOM }); } });

  /* ---- keys ---- */
  let space = false;
  function keydown(e: KeyboardEvent) {
    const on = e.target as HTMLElement;
    if (!inside || on.closest('input:not([type=range]), textarea, [role=dialog]') || e.metaKey || e.ctrlKey || e.altKey) return;
    const k = e.key.toLowerCase();
    if (k === ' ') {
      if (on.closest('button, a') && on.matches(':focus-visible')) return;
      e.preventDefault();
      if (!e.repeat && !space) { space = true; player.hold(e); }
      return;
    }
    if (on.closest('input')) return;
    if (k === 'arrowup') player.louder(0.05);
    else if (k === 'arrowdown') player.louder(-0.05);
    else if (k === 'arrowright') player.skip(5, 15, e.timeStamp);
    else if (k === 'arrowleft') player.skip(-5, 15, e.timeStamp);
    else if (k === ',' || k === '.') player.step(k === ',' ? -1 : 1);
    else if (k === 'j' || k === 'l') { if (!e.repeat) player.shuttle(k === 'j' ? -1 : 1); }
    else if (k === 'k') player.pause();
    else if (k === 'i') player.float();
    else if (k === 'f') player.fullscreen();
    else if (k === 'm') player.mute(true);
    else if (k === 'c') { if (player.full) player.fullscreen(); talks = true; void tick().then(() => requestAnimationFrame(() => requestAnimationFrame(() => box?.focus()))); }
    else if (k === 'escape' && pen) pen = false;
    else return;
    e.preventDefault();
  }
  function keyup(e: KeyboardEvent) { if (e.key !== ' ' || !space) return; space = false; if (!player.normal(e)) player.tap(); }

  /* ---- in ---- */
  async function enter(text: string): Promise<string | null> {
    try {
      if (link.state === 'password') return (await link.unlock(text)) ? null : 'That isn’t it. Try again.';
      await link.enter(text);
      if (low) scrollTo(0, 0);
      return null;
    } catch (error) { return codeOf(error) === 'offline' ? 'You seem to be offline.' : codeOf(error) === 'rate_limited' ? 'Too many tries. Wait a minute.' : 'That didn’t work. Try again.'; }
  }
  /* On a phone the film gives way as one reads on, down to a third of the screen. The keyboard leaves only what is over it. */
  let read = $state(0), wide = $state(innerWidth), high = $state(innerHeight), top = $state(0), hand = $state(0);
  function scrolled(e: Event) { if (narrow) read = Math.max(0, (e.currentTarget as HTMLElement).scrollTop); }
  const most = $derived(Math.min(wide / ratio, high - 84 - (composing ? hand : Math.max(hand, 58) + 84))), now = $derived(Math.max(Math.min(most, high * 0.34), most - read));
  function fit() {
    // Only a cursor in a field brings a keyboard, and without one Safari can go on leaving out room for it.
    const v = document.activeElement?.matches('input, textarea') && visualViewport && visualViewport.scale < 1.05 ? visualViewport : null;
    wide = innerWidth; high = v?.height ?? innerHeight; top = v?.offsetTop ?? 0;
  }
  onMount(() => {
    // Safari can still have the old sizes when it says that something changed, and doesn't say so again.
    let later: number[] = [];
    // Not at once: a field that is taken away says so in the middle of an update.
    const turned = () => { queueMicrotask(fit); later.forEach(clearTimeout); later = [120, 400, 1000].map((ms) => window.setTimeout(fit, ms)); };
    const from: [EventTarget | null, string][] = [[visualViewport, 'resize'], [visualViewport, 'scroll'], [window, 'resize'], [window, 'focusin'], [window, 'focusout']];
    fit(); turned(); for (const [on, name] of from) on?.addEventListener(name, turned);
    return () => { later.forEach(clearTimeout); for (const [on, name] of from) on?.removeEventListener(name, turned); };
  });
  onMount(() => {
    void link.open().then(() => setTimeout(() => (settled = true), 400));
    const lying = matchMedia('(max-height: 480px) and (orientation: landscape)'), thin = matchMedia('(max-width: 1024px) and (orientation: portrait)'), turned = () => { low = lying.matches; narrow = thin.matches; };
    turned(); lying.addEventListener('change', turned); thin.addEventListener('change', turned);
    const leave = () => { if (video) link.keep.set('spots', { ...link.keep.get('spots'), [video.id]: player.frame }); };
    addEventListener('pagehide', leave);
    return () => { lying.removeEventListener('change', turned); thin.removeEventListener('change', turned); removeEventListener('pagehide', leave); };
  });
  const slip = (_: Element) => ({ duration: still() ? 0 : LAYOUT.duration, css: (t: number) => { const e = 1 - LAYOUT.at(t); return `opacity:${Math.min(1, t * 1.8)};transform:translateY(${e * -26}px) scale(${1 - e * 0.12})`; } });
</script>

<svelte:window onkeydown={keydown} onkeyup={keyup} onblur={() => (space = false)} />

<Glow bind:this={glow} source={() => (player.shows ? (film?.element() ?? null) : null)} playing={player.playing} poster={video?.poster ?? null} bare={link.state !== 'opening' && !video?.poster} />

{#snippet write()}
  {#if link.me && video}<Box bind:this={box} {link} {player} {video} me={link.me} bind:pen bind:drawing bind:composing onsent={sent} />{/if}
{/snippet}

{#if link.state === 'gone' || link.state === 'away'}
  <main class="alone">
    <picture><source srcset="/app-icon-dark.svg" media="(prefers-color-scheme: dark)" /><img src="/app-icon-light.svg" alt="Powermove" width="76" height="76" /></picture>
    <h1>{link.state === 'gone' ? 'This link isn’t available' : 'You seem to be offline'}</h1>
    {#if link.state === 'away'}<button class="pill main" onclick={() => { link.state = 'opening'; void link.open(); }}>Try Again</button>{/if}
  </main>
{:else if link.page}
  <main class="room" class:low class:narrow class:writes={composing && high < 480} class:alone-film={!talks} style:--ratio={ratio} style:--film={narrow ? `${now}px` : null} style:--gone={narrow ? `${most - now}px` : null} style:height={narrow ? `${high}px` : null} style:top={narrow ? `${top}px` : null} inert={!inside}>
    <section class="stage" aria-label="Video">
      {#if video?.src}
        <div class="fit">
          <Film bind:this={film} {player} {pen} {composing} drawing={ink} {over} onink={(at, next) => box?.drew(at, next)}>
            {#if news}
              <div class="news over" transition:slip role="status">
                <span class="figures">{news.says}</span>
                <button class="pill main" onclick={() => link.newest && watch(link.newest.id)}>{news.does}</button>
                <button class="round" aria-label="Not Now" onclick={() => { if (link.newest && video) hushed = link.newest.id + video.id; }}><Icon name="close" size={14} /></button>
              </div>
            {/if}
          </Film>
        </div>
        <div class="under"><Dock {player} notes={link.here} {near} {over} talks={narrow ? null : low || talks} ontalks={() => { if (low) scrollTo({ top: high * 0.86, behavior: still() ? 'auto' : 'smooth' }); else talks = !talks; }} onopen={open} /></div>
      {:else}
        <div class="empty" role="status">
          {#if link.taken !== null}<h2>V{link.taken} was taken back</h2>{#if link.newest}<button class="pill" onclick={() => link.newest && watch(link.newest.id)}>Watch V{link.newest.number}</button>{/if}
          {:else if video}<h2>This video isn’t here any more</h2>{#if link.newest !== video && link.newest?.src}<button class="pill" onclick={() => link.newest && watch(link.newest.id)}>Watch V{link.newest.number}</button>{/if}
          {:else}<svg class="turns" viewBox="0 0 40 40" aria-hidden="true"><circle cx="20" cy="20" r="17" /></svg><h2>The video is on its way</h2>{/if}
        </div>
      {/if}
    </section>

    <aside class="side" bind:this={side} onwheel={() => glides?.stop()} onpointerdown={() => glides?.stop()} onscroll={scrolled} inert={!talks && !narrow && !low}>
      <section class="head glass"><Head {link} onwatch={watch} onask={() => { if (!link.here.some((n) => n.mine)) box?.focus(); }} /></section>
      {#if video && (link.here.length || link.earlier.length || link.page.comments)}
        <section class="talk glass" aria-label="Comments">
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          {#if link.here.length || link.earlier.length}
            {#key video.id}<div class="list" in:swap|global bind:this={list} onpointerenter={() => (reading = true)} onpointerleave={() => (reading = false)}>
              <ol>{#each link.here as note (note.id)}<li transition:unfold><Comment {note} {link} rate={player.rate} {ratio} near={near === note.id} closed={!link.page.comments} onopen={open} /></li>{/each}</ol>
              {#each link.earlier as { video: v, notes } (v.id)}
                <h3 class="figures">On V{v.number}</h3>
                <ol>{#each notes as note (note.id)}<li><Comment {note} {link} old rate={v.frameRate.num / v.frameRate.den} ratio={v.width / v.height} near={false} closed onopen={open} /></li>{/each}</ol>
              {/each}
            </div>{/key}
          {/if}
          {#if link.notice}
            <div class="notice" transition:slip role="status"><span>{link.notice.text}</span>{#if link.notice.undo}<button class="quiet" onclick={() => { link.notice?.undo?.(); link.tell(null); }}>Undo</button>{/if}</div>
          {/if}
          {#if link.page.comments}{#if !narrow}{@render write()}{/if}
          {:else if !link.page.comments}<p class="shut">Comments are closed</p>{/if}
        </section>
      {/if}
    </aside>
    {#if narrow && video && link.page.comments}<div class="hand" class:busy={composing} bind:clientHeight={hand}>{@render write()}</div>{/if}
  </main>
{/if}
{#if link.state === 'password' || (link.state === 'open' && !link.me)}<Gate asks={link.state === 'password' ? 'password' : 'name'} {top} {high} onenter={enter} />{/if}

<style>
  .room { --side: 348px; --gap: 12px; position: fixed; inset: 0; display: grid; grid-template-columns: minmax(0, 1fr) var(--side); column-gap: var(--gap); padding: var(--gap); transition: grid-template-columns .36s var(--ease), column-gap .36s var(--ease); }
  .stage { container-type: size; min-width: 0; display: flex; flex-direction: column; justify-content: center; align-items: center; gap: var(--gap); }
  .fit { flex: none; width: min(100cqw, (100cqh - 52px - var(--gap)) * var(--ratio)); aspect-ratio: var(--ratio); border-radius: 18px; overflow: hidden; box-shadow: 0 24px 80px -24px rgb(0 0 0 / .45); }
  .fit > :global(.film) { width: 100%; height: 100%; }
  .under { flex: none; width: 100%; }
  .side { width: var(--side); min-height: 0; display: flex; flex-direction: column; justify-content: space-between; gap: var(--gap); transition: opacity .2s, translate .36s var(--ease), visibility .36s; }
  .alone-film:not(.narrow, .low) { grid-template-columns: minmax(0, 1fr) 0px; column-gap: 0; }
  .alone-film:not(.narrow, .low) .side { opacity: 0; translate: 40px 0; visibility: hidden; }
  .head, .talk { border-radius: var(--round); padding: var(--inset); }
  .head { flex: none; }
  .talk { position: relative; min-height: 0; display: flex; flex-direction: column; }
  .list { position: relative; min-height: 0; overflow-y: auto; overscroll-behavior: contain; scrollbar-width: none; margin: calc(var(--inset) * -1) 0 0; padding: var(--inset) 0; -webkit-mask: linear-gradient(transparent, #000 12px calc(100% - 14px), transparent); mask: linear-gradient(transparent, #000 12px calc(100% - 14px), transparent); }
  /* The comment beside the one that is lit keeps its own edge. */
  ol > li + li { padding-top: 2px; }
  h3 { padding: 16px 10px 6px; font-size: 13px; line-height: 18px; font-weight: 600; color: var(--muted); }
  .shut { padding: 12px 10px 10px; text-align: center; color: var(--muted); font-size: 14px; }
  .notice { display: flex; justify-content: space-between; padding: 4px 10px 12px; font-size: 13px; line-height: 18px; color: var(--second); }
  .notice .quiet { color: var(--ink); }

  .news { position: absolute; top: 14px; left: 50%; translate: -50% 0; display: flex; align-items: center; gap: 4px; height: 44px; padding: 6px; border-radius: 22px; font-weight: 500; white-space: nowrap; }
  .news span:first-child { padding: 0 10px 0 12px; } .news .pill { height: 32px; padding: 0 14px; font-size: 14px; }

  .empty { display: grid; justify-items: center; gap: 20px; } .empty h2 { font-size: 19px; font-weight: 600; letter-spacing: -.018em; }
  .empty svg { width: 40px; animation: turn 1s linear infinite; } .empty circle { fill: none; stroke: var(--second); stroke-width: 2.5; stroke-linecap: round; stroke-dasharray: 34 200; }
  @keyframes turn { to { rotate: 360deg; } }
  .alone { position: fixed; inset: 0; display: grid; place-content: center; justify-items: center; gap: 20px; padding: 24px; text-align: center; } .alone h1 { font-size: 21px; font-weight: 600; letter-spacing: -.02em; }

  /* A phone: the film on top, everything else scrolls under it, and the box stays at hand. */
  .narrow { --gap: 8px; display: flex; flex-direction: column; gap: 0; padding: env(safe-area-inset-top) 0 0; bottom: auto; }
  .narrow .stage { container-type: normal; flex: none; }
  .narrow .fit { width: calc(var(--film) * var(--ratio)); height: var(--film); aspect-ratio: auto; border-radius: 0; box-shadow: none; }
  .narrow .under { padding: 0 8px; }
  .narrow .side { width: auto; flex: 1; justify-content: flex-start; gap: 0; overflow-y: auto; overscroll-behavior: contain; scrollbar-width: none; padding: calc(var(--gone) + 8px) 8px 0; --fade: linear-gradient(transparent, #000 12px calc(100% - 24px), transparent); -webkit-mask: var(--fade); mask: var(--fade); }
  .narrow .head, .narrow .talk { background: none; box-shadow: none; padding: 0; border-radius: 0; }
  .narrow .talk { flex: 1 0 auto; padding-top: 8px; }
  .narrow .list { overflow: visible; margin: 0; padding: 0 0 16px; -webkit-mask: none; mask: none; }
  .narrow .side > :global(*) { width: 100%; max-width: 640px; margin: 0 auto; }
  .hand { flex: none; width: min(100% - 16px, 640px); margin: 0 auto max(8px, env(safe-area-inset-bottom)); border-radius: var(--inner); background: var(--glass); box-shadow: var(--depth); }
  .hand.busy { margin-bottom: 8px; }
  /* Between a keyboard and the film is room for the box only. */
  .narrow .side { transition: opacity .16s; } .narrow.writes .side { opacity: 0; }
  /* On black, whatever the room. */
  .low .stage, .stage:fullscreen { color-scheme: dark; color: var(--ink); }
  .low { display: block; position: relative; padding: 0; }
  .low .stage { height: 100dvh; position: relative; background: #000; }
  .low .fit { width: min(100cqw, 100cqh * var(--ratio)); border-radius: 0; box-shadow: none; }
  .low .under { position: absolute; bottom: 12px; left: max(16px, env(safe-area-inset-left)); right: max(16px, env(safe-area-inset-right)); width: auto; }
  .low .side { width: auto; padding: 12px max(16px, env(safe-area-inset-right)) 16px max(16px, env(safe-area-inset-left)); }
  .low .list { overflow: visible; }

  .stage:fullscreen { background: #000; }
  .stage:fullscreen .fit { width: 100cqw; height: 100cqh; aspect-ratio: auto; border-radius: 0; box-shadow: none; }
  .stage:fullscreen .under { position: absolute; left: 24px; right: 24px; bottom: 24px; width: auto; }
</style>
