<script lang="ts">
  /* The way in: a password where there is one, and a name, once. */
  import { mine } from './keep';
  import { still } from './motion';
  import { CRAMPED, ROOM } from './room';
  let { asks, top, high, onenter }: { asks: 'name' | 'password'; /** What of the screen a phone's keyboard leaves. */ top: number; high: number; onenter: (text: string) => Promise<string | null> } = $props();
  let text = $state(''), wrong = $state<string | null>(null), sends = $state(false), form = $state<HTMLFormElement>();
  const question = $derived(asks === 'name' ? 'What’s your name?' : 'What’s the password?');
  /** A phone held sideways, with its keyboard and its tabs, leaves a strip: the field and the button have all of it. */
  const bare = $derived(high < 190);
  $effect(() => { text = asks === 'name' ? mine.name : ''; wrong = null; });
  /** With all its bars there, an iPhone held sideways leaves nothing over the keyboard. They go when somebody scrolls, which
      no page can do for them: the keyboard waits until then. */
  let cramped = $state(false);
  $effect(() => {
    if (high >= 330) cramped = false;
    else if (high < CRAMPED && form?.contains(document.activeElement)) { cramped = true; (document.activeElement as HTMLElement).blur(); }
  });
  async function go(e: Event) {
    e.preventDefault();
    if (!text.trim() || sends) return;
    sends = true; wrong = null;
    wrong = await onenter(text.trim());
    sends = false;
    if (wrong && !still()) form?.animate({ translate: ['0', '-7px', '6px', '-4px', '2px', '0'] }, 320);
  }
  /** Not on a phone: it brings no keyboard for a page that asks by itself, and an iPhone then ignores the first tap too. */
  const focus = (el: HTMLInputElement) => { if (matchMedia('(hover: hover)').matches) el.focus(); };
  /** The page behind it comes into focus. */
  const leave = (gate: Element) => { const ground = getComputedStyle(gate).backgroundColor; return { duration: still() ? 0 : 340, css: (t: number) => { const e = t * t * (3 - 2 * t); return `-webkit-backdrop-filter:blur(${34 * e}px);backdrop-filter:blur(${34 * e}px);background:color-mix(in srgb, ${ground} ${100 * e}%, transparent)`; } }; };
  const shrink = (_: Element) => ({ duration: still() ? 0 : 200, css: (t: number) => `opacity:${t};transform:scale(${0.94 + t * 0.06})` });
</script>

<div class="gate" out:leave><div class="seen" style:top="{top}px" style:height="{high}px">
  <form class="glass" class:tight={high < 330} class:bare style:--field={bare ? `${Math.min(44, high - 16)}px` : null} bind:this={form} onsubmit={go} out:shrink>
    <picture><source srcset="/app-icon-dark.svg" media="(prefers-color-scheme: dark)" /><img src="/app-icon-light.svg" alt="Powermove" width="76" height="76" /></picture>
    {#key asks}
      <h1><label for="answer">{question}</label></h1>
      {#if asks === 'name'}<input id="answer" autocomplete="name" autocapitalize="words" maxlength="60" dir="auto" enterkeyhint="go" placeholder={bare ? question : null} required bind:value={text} use:focus />
      {:else}<input id="answer" type="password" autocomplete="current-password" maxlength="200" enterkeyhint="go" placeholder={bare ? question : null} required aria-invalid={!!wrong} bind:value={text} use:focus />{/if}
    {/key}
    <!-- The cursor stays: a phone's keyboard would go, and the button with it, from under the finger. -->
    <button class="pill main" disabled={sends} onmousedown={(e) => e.preventDefault()}>{asks === 'name' ? 'Continue as Guest' : 'Continue'}</button>
    {#if wrong}<p role="alert">{wrong}</p>{:else if cramped}<p class="calm" role="status">{ROOM}</p>{/if}
  </form>
</div></div>

<style>
  .seen { position: absolute; left: 0; right: 0; display: grid; place-items: safe center; padding: 12px 20px; overflow-y: auto; }
  .gate { position: fixed; inset: 0; z-index: 30; background: light-dark(rgb(250 248 245 / .3), rgb(12 10 9 / .3)); -webkit-backdrop-filter: blur(34px); backdrop-filter: blur(34px); }
  form { display: grid; justify-items: center; width: min(332px, 100%); padding: 34px var(--inset) var(--inset); border-radius: var(--round); --glass: light-dark(rgb(255 255 255 / .78), rgb(32 28 26 / .74)); }
  .tight { padding-top: var(--inset); } .tight picture, .bare h1 { display: none; } .tight h1 { margin: 10px 0 14px; } .bare { grid-template-columns: 1fr auto; gap: 4px; width: min(520px, 100%); padding: 4px; border-radius: calc(var(--field) / 2 + 4px); } .bare .pill { margin: 0; width: auto; height: var(--field); } .bare input { height: var(--field); text-align: start; }
  .seen:has(.bare) { padding: 4px max(12px, env(safe-area-inset-left)); overflow: hidden; }
  img { display: block; }
  h1 { margin: 18px 0 22px; font-size: 21px; line-height: 1.24; font-weight: 600; letter-spacing: -.02em; }
  input { width: 100%; height: 44px; padding: 0 18px; border-radius: 22px; background: var(--well); box-shadow: inset 0 0 0 .5px var(--line); font-size: 16px; text-align: center; transition: box-shadow .14s; }
  input:focus { box-shadow: inset 0 0 0 1.5px var(--muted); }
  .pill { width: 100%; margin-top: 8px; }
  p { padding: 12px 8px 6px; font-size: 14px; color: var(--bad); text-align: center; }
  .calm { color: var(--second); }
</style>
