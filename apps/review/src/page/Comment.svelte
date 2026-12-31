<script lang="ts">
  import Face from './Face.svelte';
  import Icon from './Icon.svelte';
  import type { Link, Reply, Said } from './link.svelte';
  import { line } from './ink';
  import { clock } from './time';

  let { note, link, rate, ratio, near, closed, old = false, onopen }: {
    note: Said; link: Link; rate: number; ratio: number;
    /** The film is there right now. */
    near: boolean;
    /** No new words are taken. */
    closed: boolean;
    /** On an earlier video: it shows what was seen then, and whether it is done. */
    old?: boolean;
    onopen: (note: Said) => void;
  } = $props();

  let writes = $state<'reply' | 'edit' | null>(null), text = $state(''), sends = $state(false), failed = $state(false);
  const when = $derived(note.frame === null ? 'Whole Video' : clock(note.frame / rate));

  function start(what: 'reply' | 'edit') { writes = what; failed = false; text = what === 'edit' ? note.text : ''; }
  async function done(e: Event) {
    e.preventDefault();
    const words = text.trim();
    if (!words || sends) return;
    if (writes === 'reply') { link.send({ videoId: note.videoId, to: note.id, frame: null, text: words, ink: [] }); writes = null; return; }
    if (words === note.text) return void (writes = null);
    // The words stay in the field until the server has them.
    sends = true; failed = false;
    try { await link.edit(note.id, words); writes = null; } catch { failed = true; } finally { sends = false; }
  }
  function key(e: KeyboardEvent) {
    if (e.key === 'Escape') { e.stopPropagation(); writes = null; }
    else if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) void done(e);
  }
  const focus = (el: HTMLTextAreaElement) => { el.focus(); el.setSelectionRange(el.value.length, el.value.length); };
  function press(e: MouseEvent) { if (!(e.target as HTMLElement).closest('button, form, a') && !getSelection()?.toString()) onopen(note); }
</script>

{#snippet field()}
  <form onsubmit={done}>
    <textarea rows="1" maxlength="4000" dir="auto" enterkeyhint="send" placeholder={writes === 'reply' ? 'Write a reply' : ''} aria-label={writes === 'reply' ? 'Write a reply' : 'Edit your comment'} bind:value={text} use:focus onblur={() => { if (!text.trim() || (writes === 'edit' && text === note.text)) writes = null; }} onkeydown={key}></textarea>
    <button class="round" class:ready={text.trim()} disabled={!text.trim() || sends} aria-label={writes === 'reply' ? 'Send Reply' : 'Save'} onmousedown={(e) => e.preventDefault()}><Icon name={writes === 'reply' ? 'arrow' : 'check'} size={14} /></button>
  </form>
  {#if failed}<p class="stuck">Not saved. Try again.</p>{/if}
{/snippet}
{#snippet unsent(what: { id: string; stuck?: string })}
  {#if what.stuck}<p class="stuck" role="status">{what.stuck}<button class="quiet" onclick={() => link.retry(what.id)}>Try Again</button><button class="quiet" onclick={() => link.drop(what.id)}>Remove</button></p>{/if}
{/snippet}

<!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
<div class="one" class:near class:old data-id={note.id} onclick={press}>
  {#if old && note.still}
    <button class="still" aria-label="Show it on V{link.videos.find((v) => v.id === note.videoId)?.number}" onclick={() => onopen(note)} style:aspect-ratio={Math.max(ratio, 0.75)}><img src={note.still} alt="" loading="lazy" />
      {#if note.ink.length}<svg viewBox="0 0 1000 {1000 / ratio}" preserveAspectRatio="xMidYMid slice" aria-hidden="true">{#each note.ink as stroke}<path d={line(stroke, ratio)} />{/each}</svg>{/if}
    </button>
  {:else}<Face of={note.by} />{/if}
  <div class="body">
    <p class="top">
      <b class="fades" dir="auto" title={note.by.name}>{note.mine ? 'You' : note.by.name}</b>
      <button class="when figures" onclick={() => onopen(note)} aria-label={note.frame === null ? 'About the whole video' : `Go to ${when}`}>{when}{#if note.ink.length && !old}<Icon name="draw" size={11} />{/if}</button>
      <span class="does">
        {#if old}{#if note.done}<span class="done"><Icon name="check" size={12} />Done</span>{/if}
        {:else if note.sending || note.stuck}<!-- not there yet -->
        {:else if note.mine}{#if !closed}<button class="quiet" onclick={() => start('edit')}>Edit</button>{/if}<button class="quiet" onclick={() => link.remove(note.id)}>Delete</button>
        {:else if !closed}<button class="quiet" onclick={() => start('reply')}>Reply</button>{/if}
      </span>
    </p>
    {#if writes === 'edit'}{@render field()}{:else}<p class="text" dir="auto" class:faint={note.sending}>{note.text}</p>{/if}
    {@render unsent(note)}
    {#each note.replies as Reply[] as r (r.id)}
      <div class="reply">
        <Face of={r.by} size={22} />
        <div class="body">
          <p class="top"><b class="fades" dir="auto" title={r.by.name}>{r.mine ? 'You' : r.by.name}</b><span class="does">{#if r.mine && !r.sending && !r.stuck && !old}<button class="quiet" onclick={() => link.remove(r.id, note.id)}>Delete</button>{/if}</span></p>
          <p class="text" dir="auto" class:faint={r.sending}>{r.text}</p>
          {@render unsent(r)}
        </div>
      </div>
    {/each}
    {#if writes === 'reply'}{@render field()}{/if}
    {#if note.mine && note.replies.some((r) => !r.mine) && writes !== 'reply' && !closed && !old}<button class="quiet back" onclick={() => start('reply')}>Reply</button>{/if}
  </div>
</div>

<style>
  .one { position: relative; display: flex; gap: 12px; padding: 10px; border-radius: var(--inner); transition: background .16s; }
  @media (hover: hover) { .one:hover { background: var(--wash); } }
  .one.near { background: var(--wash); }
  .body { flex: 1; min-width: 0; }
  .top { display: flex; align-items: baseline; font-size: 14px; line-height: 19px; }
  .top b { font-weight: 600; flex: 0 1 auto; } .top b:dir(rtl) { margin-right: 14px; }
  .when { flex: none; display: inline-flex; align-items: center; gap: 5px; margin-left: -4px; color: var(--muted); font-size: 13px; font-weight: 500; transition: color .14s; }
  .when:hover, .near .when { color: var(--ink); }
  .does { display: flex; gap: 12px; margin-left: auto; padding-left: 10px; flex: none; }
  .text { line-height: 21px; white-space: pre-wrap; overflow-wrap: anywhere; text-wrap: pretty; transition: opacity .2s; }
  .faint { opacity: .6; }
  .done { display: inline-flex; align-items: center; gap: 5px; font-size: 13px; font-weight: 500; color: var(--second); }
  @media (hover: hover) {
    .does .quiet { opacity: 0; transition: opacity .14s, color .14s; }
    .one:hover > .body > .top .quiet, .one:focus-within > .body > .top .quiet, .reply:hover .quiet, .reply:focus-within .quiet { opacity: 1; }
  }
  .reply { display: flex; gap: 9px; margin-top: 10px; }
  .back { margin-top: 8px; }
  form { display: flex; align-items: flex-end; margin-top: 8px; border-radius: 18px; background: var(--well); }
  textarea { flex: 1; min-width: 0; resize: none; padding: 8px 0 7px 13px; line-height: 21px; field-sizing: content; max-height: 160px; }
  form .round { width: 28px; height: 28px; margin: 4px; }
  form .round:disabled { opacity: .35; }
  .ready { background: var(--ink); color: var(--page); } .ready:hover { background: var(--ink); color: var(--page); }
  .stuck { display: flex; gap: 12px; margin-top: 4px; font-size: 13px; line-height: 18px; color: var(--bad); }
  .still { position: relative; width: 92px; align-self: flex-start; flex: none; border-radius: 12px; overflow: hidden; background: var(--wash); }
  .still img { display: block; width: 100%; height: 100%; object-fit: cover; }
  .still svg { position: absolute; inset: 0; width: 100%; height: 100%; } .still path { fill: none; stroke: var(--mark); stroke-width: 2px; stroke-linecap: round; vector-effect: non-scaling-stroke; }
</style>
