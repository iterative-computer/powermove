/* The page a browser opens to prove there is a person: Cloudflare's check inside a card of ours.
   The wordmark on a tinted shelf, and on it a sheet that holds one state at a time. Everything
   is inline but Cloudflare's script. */
import { appIcon, geist, wordmark } from './human-assets';

export type HumanAction = 'email_send' | 'first_publish';
/** What the page's script needs. `left` is how long the ticket still works, in milliseconds. */
export type HumanCheck = { ticket: string; sitekey: string; action: HumanAction; cdata: string; left: number };

const copy = {
  checking: { title: 'Verifying…', foot: ['Making sure you’re human.', 'This only takes a moment.'] },
  slow: { title: 'Verifying…', foot: ['Still checking.', 'Your connection may be slow.'] },
  asking: { title: 'Your turn', foot: ['One more step.', 'Complete the check to continue.'] },
  passed: { title: 'You’re verified', foot: ['Go back to Powermove to continue.', 'You can close this tab.'] },
  failed: { title: 'That didn’t work', reason: 'Try again. If it keeps happening, use another browser.' },
  blocked: { title: 'The check didn’t load', reason: 'Check your connection, or turn off your ad blocker for this page.' },
  busy: { title: 'Too many tries', reason: 'Wait a minute, then try again.' },
  expired: { title: 'This page has expired', reason: 'Go back to Powermove and start again.' },
  unavailable: { title: 'Verification is unavailable', reason: 'Go back to Powermove and try again in a few minutes.' },
  scriptless: { title: 'JavaScript is off', reason: 'Turn it on for this page, then reload.' },
} satisfies Record<string, { title: string; foot?: string[]; reason?: string }>;

/* Radii are concentric: the ring's is the card's plus the gap and the hairline between them. */
const style = `
@font-face{font-family:Geist;src:url(${geist}) format("woff2");font-weight:400 500}
:root{color-scheme:light;--ink:#1B1D23;--ground:#fff;--accent:#FA6310;--success:#148F5E;--ease:cubic-bezier(.22,1,.36,1);--gap:13px;--radius:18px}
@media (prefers-color-scheme:dark){:root{color-scheme:dark;--ink:#F5F5F4;--ground:#141210;--success:#3FCF8E}}
*{box-sizing:border-box}
html,body{height:100%;margin:0}
body{display:grid;grid-template-columns:minmax(0,1fr);place-items:center;align-content:safe center;gap:28px;padding:24px 16px;background:var(--ground);color:var(--ink);font:16px/1.4 Geist,-apple-system,BlinkMacSystemFont,system-ui,sans-serif;-webkit-font-smoothing:antialiased;-moz-osx-font-smoothing:grayscale;-webkit-text-size-adjust:100%}
.ring{--soft:color-mix(in srgb,var(--ink) 66%,var(--ground));width:372px;max-width:100%;padding:var(--gap);border:1px solid color-mix(in srgb,var(--ink) 6%,transparent);border-radius:calc(var(--radius) + var(--gap) + 1px);animation:in .4s var(--ease) backwards}
.card{--line:color-mix(in srgb,var(--ink) 12%,var(--ground));border:1px solid var(--line);border-radius:var(--radius);background:color-mix(in srgb,var(--ink) 3.5%,var(--ground));overflow:hidden}
.wordmark{display:block;width:124px;height:auto;margin:0 auto;padding:14px 0 18px}
.sheet{margin:0 -1px -1px;border:1px solid var(--line);border-radius:var(--radius);background:var(--ground);overflow:hidden}
.state{display:flex;align-items:center;justify-content:center;gap:12px;padding:22px 17px}
.mark{flex:none;width:26px;height:26px;fill:none;stroke-width:3;stroke-linecap:round;stroke-linejoin:round}
.track{stroke:color-mix(in srgb,var(--ink) 9%,transparent)}
.arc{stroke:var(--accent);stroke-dasharray:.2 1;transform-origin:center;animation:spin .9s linear infinite;transition:stroke-dasharray .45s var(--ease),stroke .25s ease,stroke-width .25s ease}
.arc.still{animation:none}
.tick,.bang{stroke:var(--success);stroke-dasharray:1;stroke-dashoffset:1;opacity:0}
.bang{stroke:var(--soft);stroke-width:2.4}
.words{min-width:0}
h1{margin:0;font-size:18px;font-weight:500;line-height:24px;letter-spacing:-.012em;outline:0}
.reason{margin:0;padding-top:4px;font-size:15px;line-height:22px;color:var(--soft);text-wrap:balance}
/* What went wrong stands under its mark. Until then its words take no room beside the title. */
#why{contain:inline-size}
[data-state=failed] .state{flex-direction:column;gap:10px;padding-block:22px 20px;text-align:center}
[data-state=failed] .words{width:100%}
[data-state=failed] .mark{width:32px;height:32px}
.fold{display:grid;grid-template-rows:0fr;opacity:0;visibility:hidden;transition:grid-template-rows .42s var(--ease),opacity .2s ease,visibility .2s}
.fold>*{min-height:0;overflow:hidden}
.open{grid-template-rows:1fr;opacity:1;visibility:visible;transition:grid-template-rows .42s var(--ease),opacity .26s ease .1s}
/* Cloudflare's box fills the sheet: its outline lies under ours, all it says stays in view. */
#widget{margin:-1px;line-height:0}
.again{display:grid;place-items:center;width:calc(100% - 34px);height:44px;margin:0 17px 17px;border:0;border-radius:10px;background:var(--ink);color:var(--ground);font:inherit;font-weight:500;text-decoration:none;transition:opacity .15s ease,scale .15s ease}
@media (hover:hover){.again:hover{opacity:.88}}
.again:active{scale:.98}
.again:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
.foot{margin:0;min-height:44px;font-size:15px;line-height:22px;text-align:center;color:color-mix(in srgb,var(--ink) 64%,var(--ground));transition:opacity .3s ease,visibility .3s;animation:in .4s var(--ease) backwards}
.foot.gone{opacity:0;visibility:hidden}
.said{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%);white-space:nowrap}
[data-state=passed] .arc{stroke-dasharray:1 1;stroke:var(--success)}
[data-state=passed] .tick{opacity:1;stroke-dashoffset:0;transition:stroke-dashoffset .3s var(--ease) .18s,opacity .01s linear .18s}
[data-state=failed] .arc{stroke-dasharray:1 1;stroke:var(--soft);stroke-width:2.4}
[data-state=failed] .bang{opacity:1;stroke-dashoffset:0;transition:stroke-dashoffset .3s var(--ease) .18s,opacity .01s linear .18s}
@keyframes in{from{opacity:0;scale:.985}}
@keyframes spin{to{transform:rotate(1turn)}}
@media (max-width:359px){body{padding-inline:10px}.ring{padding:0;border:0}}
@media (prefers-reduced-motion:reduce){*,.fold,.open{transition:none!important}.ring,.foot{animation:none}.arc{animation-duration:2.4s}}
`;

const mark = `<svg class="mark" viewBox="0 0 32 32" aria-hidden="true"><circle class="track" cx="16" cy="16" r="14"/><circle class="arc" cx="16" cy="16" r="14" pathLength="1"/><path class="tick" pathLength="1" d="m10.5 16.6 3.8 3.8 7.4-8.4"/><path class="bang" pathLength="1" d="M16 9.5v8M16 22v.01"/></svg>`;

const fold = (id: string, open: boolean, inside: string) => `<div class="fold${open ? ' open' : ''}" id="${id}"><div>${inside}</div></div>`;

/** The sheet at rest in a state that ends the visit: nothing on it moves or listens. */
const ended = (state: { title: string; reason: string }, reload = false) => `<div data-state="failed"><div class="state">${mark.replace('class="arc"', 'class="arc still"')}<div class="words"><h1>${state.title}</h1><p class="reason">${state.reason}</p></div></div>${reload ? '<a class="again" href="">Reload</a>' : ''}</div>`;

/* One state at a time: `show` is the only thing that changes the sheet. A check that fails takes its
   widget with it, so a late answer from Cloudflare can't speak over what the page says. */
const json = (value: unknown) => JSON.stringify(value).replaceAll('<', '\\u003c');
const script = (check: HumanCheck) => `
const check=${json(check)},copy=${json(copy)},began=Date.now();
const $=id=>document.getElementById(id),calm=matchMedia('(prefers-reduced-motion:reduce)');
let state='checking',asked=false,widget,timers=[];
const arc=document.querySelector('.arc');
arc.addEventListener('transitionend',()=>arc.classList.toggle('still',state!=='checking'));
function say(element,lines){
  const put=()=>{element.replaceChildren(...lines.flatMap((line,i)=>i?[document.createElement('br'),line]:[line]));};
  if(element.lines===lines.join())return;
  element.lines=lines.join();
  if(calm.matches)return put();
  element.animate({opacity:0,filter:'blur(2px)'},{duration:110,easing:'ease-in',fill:'forwards'}).finished.then(leaving=>{
    put();leaving.cancel();
    element.animate({opacity:[0,1],translate:['0 5px','0 0'],filter:['blur(2px)','blur(0)']},{duration:320,easing:'cubic-bezier(.22,1,.36,1)'});
  });
}
/* Whatever 'change' puts elsewhere goes there instead of jumping. */
function glide(all,change){
  const was=all.map(one=>one.getBoundingClientRect());
  change();
  if(!calm.matches)all.forEach((one,i)=>{
    const is=one.getBoundingClientRect(),x=was[i].x+was[i].width/2-is.x-is.width/2,y=was[i].y-is.y;
    if(x||y)one.animate({transform:['translate('+x+'px,'+y+'px)','none']},{duration:420,easing:'cubic-bezier(.22,1,.36,1)'});
  });
}
function show(name){
  const {title,reason,foot}=copy[name];
  state=name==='slow'?'checking':name;
  if(state==='asking')asked=true;
  const failed=!!reason,again=failed&&name!=='expired';
  glide([document.querySelector('.mark'),$('title')],()=>{$('sheet').dataset.state=failed?'failed':state;});
  if(state==='checking')arc.classList.remove('still');
  say($('title'),[title]);
  if(failed)$('reason').textContent=reason;
  if(foot)say($('foot'),foot);
  $('row').classList.toggle('open',state!=='asking');
  $('box').classList.toggle('open',state==='asking');
  $('why').classList.toggle('open',failed);
  $('retry').classList.toggle('open',again);
  $('foot').classList.toggle('gone',failed);
  $('said').textContent=[title+(title.endsWith('…')?'':'.'),...(foot||[reason])].join(' ');
  document.title=title+' · Powermove';
  if(state!=='checking')timers.forEach(clearTimeout);
  if(failed&&asked)(again?$('again'):$('title')).focus();
}
function stop(name){
  if(widget!==undefined)turnstile.remove(widget);
  widget=undefined;
  show(name==='passed'||Date.now()-began<check.left?name:'expired');
}
async function verify(token){
  if(state==='asking')show('checking');
  try{
    const response=await fetch('/v1/human/verify',{method:'POST',signal:AbortSignal.timeout(20000),headers:{'Content-Type':'application/json'},body:JSON.stringify({ticket:check.ticket,token})});
    stop(response.ok?'passed':response.status===429?'busy':'failed');
  }catch{stop('blocked');}
}
function watch(){timers=[setTimeout(show,8000,'slow'),setTimeout(()=>stop(window.turnstile?'failed':'blocked'),30000)];}
function render(){
  widget=turnstile.render('#widget',{sitekey:check.sitekey,action:check.action,cData:check.cdata,appearance:'interaction-only',theme:'auto',size:'flexible',retry:'never',
    callback:verify,'before-interactive-callback':()=>show('asking'),'error-callback':()=>{stop('failed');return true;},'expired-callback':()=>stop('failed'),'timeout-callback':()=>stop('failed')});
}
$('again').addEventListener('click',()=>{
  if(!window.turnstile)return location.reload();
  show('checking');$('title').focus();watch();render();
});
setTimeout(()=>{if(state!=='passed')stop('expired');},check.left);
watch();
const source=document.createElement('script');
source.src='https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';
source.nonce=document.currentScript.nonce;
source.onload=()=>{if(state==='checking')render();};
source.onerror=()=>stop('blocked');
document.head.append(source);
`;

export function humanPage(nonce: string, view: HumanCheck | 'expired' | 'unavailable'): string {
  const live = typeof view === 'object';
  const title = live ? copy.checking.title : copy[view].title;
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${title} · Powermove</title><link rel="icon" href="${appIcon}"><style nonce="${nonce}">${style}</style>${live ? `<noscript><style nonce="${nonce}">#sheet,#foot{display:none}</style></noscript>` : ''}</head><body>
<main class="ring"><div class="card">${wordmark}
${live ? `<div class="sheet" id="sheet" data-state="checking">${fold('row', true, `<div class="state">${mark}<div class="words"><h1 id="title" tabindex="-1">${title}</h1>${fold('why', false, '<p class="reason" id="reason"></p>')}</div></div>`)}${fold('retry', false, '<button class="again" id="again" type="button">Try again</button>')}${fold('box', false, '<div id="widget"></div>')}</div>
<noscript><div class="sheet">${ended(copy.scriptless, true)}</div></noscript>` : `<div class="sheet">${ended(copy[view])}</div>`}
</div></main>${live ? `
<p class="foot" id="foot">${copy.checking.foot.join('<br>')}</p><p class="said" id="said" role="status"></p>
<script nonce="${nonce}">${script(view)}</script>` : ''}</body></html>`;
}
