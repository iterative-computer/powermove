/* Tries everything the page does, in a hidden Chrome of its own: node src/page/check/check.mjs [part …], while `bun run dev`
   runs. PICTURES=/some/folder keeps what it saw. */
import { chromium } from './playwright.mjs';

const SITE = process.env.SITE ?? 'http://localhost:5189', PICTURES = process.env.PICTURES, asked = process.argv.slice(2);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
let bad = 0, good = 0;
const say = (what, ok, more = '') => { if (ok) good++; else { bad++; console.log('FAIL', what, more); } };
const browser = await chromium.launch({ channel: 'chrome', args: ['--autoplay-policy=no-user-gesture-required', '--mute-audio', '--use-angle=metal', '--ignore-gpu-blocklist'] });

async function open(query, { width = 1440, height = 900, phone = false, scheme = 'dark', enter = true, still = false } = {}) {
  const context = await browser.newContext({ viewport: { width, height }, colorScheme: scheme, hasTouch: phone, isMobile: phone, deviceScaleFactor: phone ? 2 : 1, reducedMotion: still ? 'reduce' : 'no-preference' });
  const p = await context.newPage();
  p.setDefaultTimeout(9000);
  p.on('pageerror', (e) => say(`${query}: no error`, false, e.message)); p.on('console', (m) => ['error', 'warning'].includes(m.type()) && !/404|ERR_/.test(m.text()) && say(`${query}: a quiet console`, false, m.text()));
  await p.goto(`${SITE}/?${query}`, { waitUntil: 'domcontentloaded' });
  p.come = async () => { await p.fill('#answer', 'Robin Vale'); await p.keyboard.press('Enter'); await p.waitForSelector('.gate', { state: 'detached' }); };
  if (enter) { await p.come(); await p.waitForFunction(() => { const v = document.querySelector('video'); return !v || v.readyState > 2; }); await wait(300); }
  p.v = (key) => p.evaluate((key) => document.querySelector('video')[key], key);
  p.has = (what) => p.locator(what).count().then((n) => n > 0);
  p.text = (what) => p.locator(what).first().innerText().then((t) => t.replace(/\s+/g, ' ').trim());
  /** Is it so within a moment? */
  p.till = (what, arg) => p.waitForFunction(what, arg, { timeout: 4000 }).then(() => true, () => false);
  p.see = async (name) => { if (PICTURES) await p.screenshot({ path: `${PICTURES}/${name}.png` }); };
  // Both halves are sent at once, so that a busy computer can't stretch a press into a hold.
  p.tapKey = (key) => Promise.all([p.keyboard.down(key), p.keyboard.up(key)]);
  p.tapAt = async (x, y) => { await p.mouse.move(x, y); await Promise.all([p.mouse.down(), p.mouse.up()]); };
  p.server = (what, arg) => p.evaluate(what, arg);
  p.write = async (text) => { await p.fill('form textarea[placeholder="Write a comment"]', text); await p.keyboard.press('Enter'); await p.till((t) => server.data.notes.some((n) => n.text === t), text); };
  return p;
}
const note = (text) => `.one:has(.text:text-is(${JSON.stringify(text)}))`;

const parts = {
  async gate() {
    const p = await open('demo&keep', { enter: false });
    await p.waitForSelector('#answer');
    say('the name is asked, ready to type', await p.evaluate(() => document.activeElement.id === 'answer' && document.querySelector('main').inert));
    await p.keyboard.press('Enter'); say('no way in without a name', await p.has('.gate'));
    await p.keyboard.type('Robin Vale'); say('a space in the name plays nothing', await p.v('paused'));
    await p.keyboard.press('Enter'); await p.waitForSelector('.gate', { state: 'detached' });
    say('in as a guest', await p.server(() => !document.querySelector('main').inert && Object.values(server.data.visitors)[0].name === 'Robin Vale'));
    await p.keyboard.press('ArrowRight'); await p.keyboard.press('ArrowRight'); await p.till(() => document.querySelector('video').currentTime > 10); await wait(200);
    await p.click('textarea'); await p.keyboard.type('Half a th'); await p.reload(); await p.waitForSelector('.dock');
    say('never asked again', !(await p.has('.gate')));
    say('words are kept', (await p.inputValue('textarea')) === 'Half a th');
    say('takes up where one left', await p.till(() => Math.abs(document.querySelector('video').currentTime - 10) < 0.1), await p.v('currentTime'));
  },
  async password() {
    const p = await open('password', { enter: false });
    say('a password is asked first, and nothing else is told', (await p.text('h1')) === 'What’s the password?' && !(await p.has('main')));
    await p.fill('#answer', 'sun'); await p.keyboard.press('Enter'); say('a wrong one stays out', (await p.text('[role=alert]')).startsWith('That isn’t it'));
    await p.fill('#answer', 'rain'); await p.keyboard.press('Enter'); await p.waitForSelector('text=What’s your name?'); await p.come(); say('the right one lets in', await p.has('.dock'));
  },
  async playing() {
    const p = await open('demo');
    await p.tapKey('Space'); say('space plays', await p.till(() => !document.querySelector('video').paused));
    await p.keyboard.down('Space'); say('held: 2×', await p.till(() => document.querySelector('video').playbackRate === 2)); say('2× is said', (await p.text('.hint')) === '2×');
    await p.keyboard.up('Space'); say('let go: 1×, and plays on', await p.till(() => document.querySelector('video').playbackRate === 1 && !document.querySelector('video').paused));
    await p.mouse.move(500, 400); await p.mouse.down(); say('mouse held: 2×', await p.till(() => document.querySelector('video').playbackRate === 2)); await p.mouse.up(); say('mouse let go: 1×', await p.till(() => document.querySelector('video').playbackRate === 1 && !document.querySelector('video').paused));
    await p.tapAt(500, 400); say('a click pauses', await p.till(() => document.querySelector('video').paused)); await wait(250);
    await p.tapKey('ArrowDown'); await p.tapKey('ArrowDown'); say('volume, with its level', Math.abs((await p.v('volume')) - 0.9) < 0.01 && (await p.text('.hint')) === '90');
    await p.tapKey('m'); say('m mutes', await p.v('muted')); await p.tapKey('m');
    const from = await p.v('currentTime'), told = [];
    for (let i = 0; i < 4; i++) { await p.tapKey('ArrowRight'); await wait(50); told.push(await p.text('.hint')); }
    say('skips add up to 15, then count anew', told.join() === '+5 s,+10 s,+15 s,+5 s', told.join()); await wait(300);
    say('and go there', Math.abs((await p.v('currentTime')) - from - 20) < 0.3 || (await p.v('currentTime')) > 24, `${from} ${await p.v('currentTime')}`);
    await p.tapKey('ArrowLeft'); await wait(800); await p.tapKey('j'); const back = await p.v('currentTime'); say('j goes back', await p.till((t) => document.querySelector('video').currentTime < t - 0.3, back));
    await p.tapKey('k'); await wait(300); const at = await p.v('currentTime'); await wait(200); say('k stops', at === (await p.v('currentTime')));
    await p.tapKey('.'); await wait(200); say('. is one frame', Math.abs((await p.v('currentTime')) - at - 0.04) < 0.021, `${at} ${await p.v('currentTime')}`);
    await p.tapKey('l'); await p.till(() => !document.querySelector('video').paused); await p.tapKey('l'); say('l plays, and l again is 2×', await p.till(() => document.querySelector('video').playbackRate === 2)); await p.tapKey('k');
    await p.mouse.dblclick(500, 300); say('double-click: full screen', await p.till(() => !!document.fullscreenElement)); await p.see('full'); await p.tapKey('f'); say('f leaves it', await p.till(() => !document.fullscreenElement));
    await p.tapKey('i'); say('i: picture in picture', await p.till(() => !!document.pictureInPictureElement)); await p.evaluate(() => document.exitPictureInPicture().catch(() => {}));
  },
  async scrubbing() {
    const p = await open('demo'), t = await p.locator('.track').boundingBox(), x = (f) => t.x + (f / 621) * t.width, y = t.y + 20;
    await p.mouse.move(x(96) + 3, y); say('the comment by its time', (await p.text('.peek')).includes('hard to read')); await p.see('peek');
    await p.mouse.move(x(300), y); say('the picture there', await p.till(() => document.querySelector('.peek .time')?.textContent === '0:12' && document.querySelector('.peek .frame').style.backgroundImage.includes('strip')));
    await p.mouse.down(); for (let f = 300; f <= 520; f += 10) await p.mouse.move(x(f), y); await p.mouse.up();
    say('scrubbing lands', await p.till(() => Math.abs(document.querySelector('video').currentTime - 520.5 / 25) < 0.06), await p.v('currentTime'));
    await p.mouse.click(x(214) + 2, y); say('a dot pressed goes there, and opens it', await p.till(() => Math.abs(document.querySelector('video').currentTime - 214.5 / 25) < 0.03 && document.querySelector('.one.near')?.textContent.includes('Love the light')), await p.evaluate(() => [document.querySelector('video').currentTime, document.querySelector('.one.near')?.textContent].join()));
    say('a dot for each comment', (await p.locator('.dot').count()) === 4);
  },
  async pins() {
    const p = await open('demo'), orange = 'rgb(250, 99, 16)', colours = (q) => q.locator('.dot').evaluateAll((all) => all.map((e) => getComputedStyle(e).backgroundColor));
    say('faces on the line while there is room', (await p.locator('.pin .stands').count()) === 4);
    const m = await open('forty'); say('dots where they would touch', !(await m.has('.pin .stands')) && (await m.locator('.dot').count()) > 30);
    await m.mouse.move(700, 20); await wait(300); say('and none of them orange', !(await colours(m)).includes(orange));
    const t = await m.locator('.track').boundingBox(), dot = await m.locator('.dot').nth(30).boundingBox(); await m.mouse.move(dot.x + dot.width / 2, t.y + t.height / 2); await wait(400); say('but the one pointed at', (await colours(m)).filter((c) => c === orange).length === 1);
    await m.mouse.down(); await m.mouse.up(); say('pressed, its comment comes in sight', await m.till(() => { const r = document.querySelector('.one.near')?.getBoundingClientRect(), l = document.querySelector('.list').getBoundingClientRect(); return r && r.top >= l.top && r.bottom <= l.bottom && document.querySelector('.list').scrollTop > 0; })); say('and its card gives way to it', await m.till(() => !document.querySelector('.peek')));
  },
  async writing() {
    const p = await open('demo');
    await p.tapKey('Space'); await wait(400); await p.click('textarea'); await p.evaluate(() => addEventListener('input', () => { window.first ??= document.querySelector('video').currentTime; }, true)); await p.keyboard.press('N'); const first = await p.evaluate(() => first);
    await p.keyboard.type('ice, but slower', { delay: 40 }); say('plays on while one writes', !(await p.v('paused')) && (await p.v('currentTime')) > first + 0.4);
    say('the placeholder is what it is', (await p.getAttribute('.write textarea', 'placeholder')) === 'Write a comment');
    await p.keyboard.press('Enter'); await p.till(() => server.data.notes.length === 5);
    const made = await p.server(() => server.data.notes.at(-1)); say('it belongs to its first letter', Math.abs(made.frame / 25 - first) < 0.13, `${made.frame / 25} ${first}`);
    say('its dot appears', await p.till(() => document.querySelectorAll('.dot').length === 5)); say('nothing is left flying', await p.till(() => !document.querySelector('body > .face')));
    say('one’s own can’t be answered', !(await p.has(`${note('Nice, but slower')} .top >> text=Reply`)));
    // Drawing.
    await p.click('[aria-label^="Draw"]'); say('the pen pauses it', await p.till(() => document.querySelector('video').paused)); await wait(300);
    const film = await p.locator('.film').boundingBox(), cx = film.x + film.width / 2, cy = film.y + film.height / 2;
    await p.mouse.move(cx + 90, cy); await p.mouse.down(); for (let i = 0; i < 26; i++) await p.mouse.move(cx + Math.cos(i / 4) * 90, cy + Math.sin(i / 4) * 50); await p.mouse.up();
    await p.keyboard.type('Lose this'); say('and the words go on', (await p.inputValue('textarea')) === 'Lose this'); await p.see('drawing');
    await p.keyboard.press('Enter'); await p.till(() => server.data.notes.length === 6); const drawn = await p.server(() => server.data.notes.at(-1)); say('a drawing goes along', drawn.ink.length === 1 && drawn.ink[0].length > 8 && drawn.ink[0].flat().every((v) => v >= 0 && v <= 1));
    say('it shows while its frame does', await p.has('.ink path')); await p.keyboard.press('Escape'); await p.locator('.track').focus(); await p.tapKey('Space'); say('and goes when the film does', await p.till(() => !document.querySelector('.ink path'))); await p.tapKey('Space');
    // The whole video.
    await p.click('text=Whole Video >> nth=0'); await p.write('All good'); say('about the whole video', (await p.server(() => server.data.notes.at(-1).frame)) === null && (await p.text(`${note('All good')} .when`)) === 'Whole Video'); say('which has no dot', (await p.locator('.dot').count()) === 6);
  },
  async words() {
    const p = await open('demo');
    say('no field for an answer until asked', (await p.locator('textarea').count()) === 1);
    const kit = note('Love the light on the leaves here.'); await p.hover(kit); await p.click(`${kit} >> text=Reply`); await p.keyboard.type('So do I'); await p.keyboard.press('Enter');
    say('an answer', await p.till(() => server.data.notes[2].replies[0]?.text === 'So do I') && (await p.text(`${kit} .reply`)).includes('So do I'));
    await p.write('Teh end'); const own = note('Teh end'); await p.hover(own); await p.click(`${own} >> text=Edit`); await p.keyboard.press('Meta+A'); await p.keyboard.type('The end'); await p.keyboard.press('Enter'); say('edited', await p.till(() => server.data.notes.at(-1).text === 'The end'));
    const now = note('The end'); await p.waitForSelector(now); await p.hover(now); await p.click(`${now} >> text=Delete`); say('deleted at once', await p.locator(now).waitFor({ state: 'detached' }).then(() => true)); await p.click('text=Undo'); say('and back', await p.locator(now).waitFor().then(() => true)); say('which the server never heard of', await p.server(() => server.data.notes.length === 5));
    await p.hover(now); await p.click(`${now} >> text=Delete`); await p.evaluate(() => dispatchEvent(new Event('pagehide'))); say('leaving makes it so', await p.till(() => server.data.notes.length === 4));
    // The answer.
    await p.click('text=Approve'); say('approved', await p.till(() => server.data.videos[0].answers[0]?.answer === 'approved') && (await p.has('text=Approved'))); await p.click('text=Request Changes'); say('changes: which ones, is asked next', await p.till(() => document.activeElement.matches('.write textarea'))); say('or not', await p.till(() => server.data.videos[0].answers[0]?.answer === 'changes')); await p.click('text=Changes Requested'); say('or neither', await p.till(() => server.data.videos[0].answers.length === 0));
    // More.
    await p.click('[aria-label="More"]'); const file = p.locator('a[download]'); say('download', (await file.getAttribute('href')).includes('/films/garden.mp4')); await p.click('text=Report'); await p.keyboard.type('Not theirs'); await p.click('.report .pill'); say('reported', await p.has('text=Thank you') || (await p.waitForSelector('text=Thank you')) !== null);
    await p.locator('[role=dialog]').waitFor({ state: 'detached' }); await p.click('[aria-label="More"]'); await p.keyboard.press('Escape'); await p.locator('[role=dialog]').waitFor({ state: 'detached' }); say('a menu gives the focus back', await p.evaluate(() => document.activeElement.ariaLabel === 'More'));
  },
  async trouble() {
    const p = await open('demo&keep');
    await p.server(() => { server.offline = true; }); await p.fill('.write textarea', 'From a train'); await p.keyboard.press('Enter'); say('offline: it says so', (await p.waitForSelector('text=Not sent yet')) !== null); await p.see('offline');
    await p.reload(); await p.waitForSelector('.dock'); say('it is sent later, once, though the page was closed', await p.till(() => server.data.notes.filter((n) => n.text === 'From a train').length === 1) && (await p.locator(note('From a train')).count()) === 1);
    await p.server(() => { server.refuse = 'full'; }); await p.fill('.write textarea', 'One more'); await p.keyboard.press('Enter'); await p.waitForSelector('text=No room for more comments'); await p.click('text=Try Again'); say('refused, and tried again', await p.till(() => server.data.notes.some((n) => n.text === 'One more')));
    await p.server(() => { server.data.visitors = {}; }); await p.fill('.write textarea', 'Who am I'); await p.keyboard.press('Enter'); say('forgotten by the server: in again, unasked', await p.till(() => server.data.notes.at(-1).text === 'Who am I' && server.data.notes.at(-1).by.name === 'Robin Vale') && !(await p.has('.gate')));
    await p.server(() => { server.data.comments = false; }); await p.fill('.write textarea', 'Too late'); await p.keyboard.press('Enter'); say('closed meanwhile', (await p.waitForSelector('text=Comments are closed')) !== null && (await p.has(note('Too late'))));
    await p.server(() => { server.data.title = 'Renamed'; server.cut(); server.offline = false; }); say('the line comes back by itself', await p.waitForSelector('h1:text-is("Renamed")', { timeout: 6000 }).then(() => true, () => false));
    await p.server(() => server.end()); say('the link ends while it is open', (await p.waitForSelector('text=This link isn’t available')) !== null && !(await p.has('video')));
  },
  async versions() {
    const p = await open('two');
    say('earlier comments, their pictures and whether they are done', (await p.locator('.one.old img').count()) === 4 && (await p.locator('.done >> text=Done').count()) === 3 && (await p.has('text=On V1')));
    await p.click('button.chip'); await p.waitForTimeout(400); await p.see('versions'); await p.click('[role=dialog] button:has-text("V1")'); say('V1, a press away', await p.till(() => document.querySelector('video').src.includes('v=1')) && (await p.text('.news')).startsWith('This is V1'));
    await p.click('text=Back to V2'); say('and back', await p.till(() => document.querySelector('video').src.includes('v=2')));
    await p.click('.one.old .still >> nth=1'); say('an earlier comment shows what was seen', await p.till(() => { const v = document.querySelector('video'); return v.src.includes('v=1') && Math.abs(v.currentTime - 96.5 / 25) < 0.03 && !!document.querySelector('.ink path'); }));
    await p.click('text=Back to V2'); await p.till(() => document.querySelector('video').readyState > 2); await p.locator('.track').focus(); await p.tapKey('Space'); await wait(300); await p.server(() => server.send('garden')); await p.waitForSelector('text=V3 is here'); say('a new one takes nothing away', (await p.v('src')).includes('v=2') && !(await p.v('paused'))); await p.see('news');
    await p.click('.news >> text=Watch'); say('until one wants it, and plays on', await p.till(() => document.querySelector('video').src.includes('v=3') && !document.querySelector('video').paused));
    await p.server(() => server.withdraw(3)); say('taken back while it plays', (await p.waitForSelector('text=V3 was taken back')) !== null && !(await p.has('video'))); await p.click('text=Watch V2'); say('the one before', await p.till(() => document.querySelector('video')?.src.includes('v=2')));
    const c = await open('coming'); say('the first on its way', (await c.has('text=The video is on its way')) && !(await c.has('.says')) && !(await c.has('textarea'))); await c.server(() => server.send('garden')); say('comes by itself', (await c.waitForSelector('video')) !== null && !(await c.has('.news')));
    const r = await open('removed'); await r.click('button.chip'); await r.click('[role=dialog] button:has-text("V1")'); say('a file that is gone', (await r.waitForSelector('text=This video isn’t here any more')) !== null && (await r.has(note('Love the light on the leaves here.'))));
  },
  async states() {
    const f = await open('first'); say('a first visit shows nothing made-up', !(await f.has('.one')) && !(await f.has('.dot')) && !(await f.has('.list')) && (await f.locator('.write textarea').count()) === 1);
    await f.click('[aria-label="Comments"]'); await wait(500); say('without the comments the film has the window', (await f.locator('.fit').boundingBox()).width > 1380 && (await f.evaluate(() => document.querySelector('.side').inert))); await f.tapKey('c'); say('c brings them, to write', await f.till(() => document.activeElement.matches('.write textarea')));
    const g = await open('gone', { enter: false }); say('a link that is gone', (await g.waitForSelector('text=This link isn’t available')) !== null);
    const c = await open('closed'); say('no new comments', (await c.has('text=Comments are closed')) && !(await c.has('textarea')) && !(await c.has('text=Reply')) && (await c.has('text=Approve')));
  },
  async keyboard() {
    const p = await open('demo', { still: true }); await p.keyboard.press('Tab'); const seen = [];
    for (let i = 0; i < 40; i++) { const at = await p.evaluate(() => { const e = document.activeElement; return e === document.body ? null : { name: e.ariaLabel || e.innerText?.trim() || e.placeholder, ring: e.matches('textarea, input') || getComputedStyle(e.querySelector('.head b') ?? e).outlineStyle !== 'none' || getComputedStyle(e).outlineStyle !== 'none', shown: e.checkVisibility({ opacityProperty: true }) || !!e.closest('.sound') }; }); if (!at) break; seen.push(at); await p.keyboard.press('Tab'); await wait(30); }
    const names = seen.map((s) => s.name); say('Tab reaches everything', ['Play', 'Time', 'Volume', 'Mute', 'Full Screen', 'Comments', 'More', 'Request Changes', 'Approve', 'Reply', 'Write a comment', 'Whole Video', 'Draw on the Picture', 'Send Comment'].every((n) => names.includes(n)), names.join(' | '));
    say('each has a name, a ring, and is seen', seen.every((s) => s.name && s.ring && s.shown), JSON.stringify(seen.filter((s) => !s.name || !s.ring || !s.shown)));
    await p.locator('.track').focus(); await p.keyboard.press('End'); say('the time by keys', await p.till(() => +document.querySelector('.track').ariaValueNow >= 24));
    await p.locator('[aria-label="More"]').focus(); await p.keyboard.press('Enter'); say('a menu by keys', await p.till(() => document.activeElement.textContent.includes('Download')));
  },
  async phone() {
    const p = await open('demo', { width: 390, height: 664, phone: true });
    say('the film is as wide as the phone, on top', await p.evaluate(() => { const r = document.querySelector('.fit').getBoundingClientRect(); return r.top === 0 && r.left === 0 && Math.round(r.width) === 390; }));
    say('the box is at hand', await p.evaluate(() => Math.abs(innerHeight - 8 - document.querySelector('.write').closest('form').getBoundingClientRect().bottom) < 1)); say('plays in its place', await p.evaluate(() => document.querySelector('video').playsInline));
    await p.tap('.big[aria-label="Play"] >> nth=0'); say('plays', await p.till(() => !document.querySelector('video').paused)); say('and leaves the picture alone', await p.till(() => !document.querySelector('.film .big')));
    await p.touchscreen.tap(195, 60); say('a tap shows the controls, and it plays on', await p.till(() => !!document.querySelector('.film .big')) && !(await p.v('paused'))); await p.touchscreen.tap(195, 40); await wait(400);
    const at = await p.v('currentTime'); await p.touchscreen.tap(350, 90); await p.touchscreen.tap(350, 90); say('two taps: 10 s on', await p.till((t) => document.querySelector('video').currentTime > t + 9.5, at) && (await p.text('.hint')) === '+10 s');
    say('nothing zooms on focus', await p.evaluate(() => parseFloat(getComputedStyle(document.querySelector('textarea')).fontSize) >= 16));
    // The keyboard, as an iPhone has it: over the page, of which less is seen.
    await p.tap('.write textarea'); await p.evaluate(() => { Object.defineProperty(visualViewport, 'height', { configurable: true, get: () => 330 }); visualViewport.dispatchEvent(new Event('resize')); }); await p.keyboard.type('Higher'); await wait(350); await p.see('phone-keyboard');
    say('film, controls and box over the keyboard', await p.evaluate(() => { const b = document.querySelector('.send').getBoundingClientRect(), d = document.querySelector('.dock').getBoundingClientRect(), f = document.querySelector('.fit').getBoundingClientRect(), w = document.querySelector('.write').getBoundingClientRect(); return b.bottom < 330 && d.bottom <= w.top && f.height > 90; }));
    await p.tap('.send'); say('sent by a tap', await p.till(() => server.data.notes.at(-1).text === 'Higher'));
    const l = await open('demo', { width: 844, height: 390, phone: true }); say('sideways the picture has the screen', await l.evaluate(() => Math.round(document.querySelector('.fit').getBoundingClientRect().height) === 390)); await l.tap('[aria-label="Comments"]'); say('and the comments are below', await l.till(() => document.querySelector('.head').getBoundingClientRect().top < 200));
  },
  async sizes() {
    const p = await open('long');
    const fits = () => p.evaluate(() => { const f = document.querySelector('.fit').getBoundingClientRect(), d = document.querySelector('.dock').getBoundingClientRect(), s = document.querySelector('.side').getBoundingClientRect(), b = document.querySelector('.write').getBoundingClientRect(); return [f.top >= 0 && f.left >= 0, f.bottom <= d.top || d.bottom > innerHeight - 40, d.bottom <= innerHeight, b.bottom <= innerHeight, f.right <= s.left || s.top >= d.bottom - 1, document.documentElement.scrollWidth <= innerWidth].map(Number).join(''); });
    for (const film of ['garden', 'square', 'wide', 'tall']) { await p.goto(`${SITE}/?long&film=${film}`); await p.come(); for (const [w, h] of [[1024, 700], [1510, 1085], [2560, 1300], [390, 664], [320, 568], [820, 1180]]) { await p.setViewportSize({ width: w, height: h }); await wait(420); const ok = await fits(); say(`${film} at ${w}×${h}`, ok === '111111', ok); } await p.setViewportSize({ width: 1440, height: 900 }); }
    say('no style that a strict policy refuses', !(await (await p.request.get(`${SITE}/`)).text()).includes('style='));
  },
};
const kill = setTimeout(() => { console.log('FAIL time limit'); process.exit(1); }, 58_000), began = Date.now();
await Promise.all(Object.entries(parts).filter(([name]) => !asked.length || asked.includes(name)).map(([name, part]) => part().catch((e) => { bad++; console.log('FAIL', name, 'stopped:', e.message.split('\n').slice(0, 3).join(' ')); })));
clearTimeout(kill);
console.log(`${good} right, ${bad} wrong, ${Math.round((Date.now() - began) / 1000)} s`);
process.exit(bad ? 1 : 0); // closing a Chrome that plays a film can hang; it goes with this process
