/* Proves that a comment's frame is the picture somebody saw, in three browsers, on films with their frame number burnt in:
   node src/page/check/frames.mjs [chrome|webkit|firefox …], while `bun run dev` runs. */
import { chromium, firefox, webkit } from './playwright.mjs';

const SITE = process.env.SITE ?? 'http://localhost:5189', FILMS = process.env.FILMS?.split(',') ?? ['23976', '25', '25-late', '2997', '60'];
const BROWSERS = { chrome: () => chromium.launch({ channel: 'chrome', args: ['--mute-audio', '--autoplay-policy=no-user-gesture-required'] }), webkit: () => webkit.launch(), firefox: () => firefox.launch({ firefoxUserPrefs: { 'media.autoplay.default': 0, 'media.volume_scale': '0' } }) };
const asked = process.argv.slice(2), wait = (ms) => new Promise((r) => setTimeout(r, ms));
let bad = 0;

async function film(browser, name, which) {
  const page = await (await browser.newContext({ viewport: { width: 1280, height: 800 } })).newPage();
  page.setDefaultTimeout(15000);
  await page.goto(`${SITE}/?first&film=count-${which}`, { waitUntil: 'domcontentloaded' });
  await page.fill('#answer', 'Robin Vale'); await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.querySelector('video')?.readyState > 1 && !document.querySelector('.gate'));
  await page.evaluate(() => {
    const c = Object.assign(document.createElement('canvas'), { width: 80, height: 45 }), g = c.getContext('2d', { willReadFrequently: true });
    /** The number in the picture. */
    window.seen = () => { g.drawImage(document.querySelector('video'), 0, 0, 80, 45); const { data } = g.getImageData(0, 5, 80, 1); let n = 0; for (let b = 0; b < 8; b++) if (data[(b * 10 + 5) * 4] > 128) n |= 1 << b; return n; };
    addEventListener('input', (e) => { (window.trail ??= []).push(`${e.target.value}@${document.querySelector('video').currentTime.toFixed(3)}`); if (window.typedAt !== undefined) return; window.typedAt = seen(); window.clock = document.querySelector('video').currentTime; }, true);
  });
  const seen = () => page.evaluate(() => seen()), wrong = [];
  /** Waits for the picture to be `frame`, and stay it. */
  const is = async (what, frame) => { let n; for (let i = 0; i < 40; i++) { n = await seen(); if (n === frame) { await wait(60); n = await seen(); if (n === frame) return; } await wait(50); } wrong.push(`${what} ${frame}: shows ${n}`); };
  const said = (text) => page.waitForFunction((t) => server.data.notes.find((n) => n.text === t)?.frame, text).then((h) => h.jsonValue());

  // Going to a comment shows its frame, and a step is one frame.
  const at = [1, 7, 48, 96, 97, 143, 200, 238];
  await page.evaluate((at) => at.forEach((f) => server.write(server.people.KIT, f, `At ${f}`)), at);
  for (const f of [143, 7, 238, 97, 96, 1, 200, 48]) { await page.locator(`.one:has(.text:text-is("At ${f}"))`).locator('.when').click(); await is('comment', f); }
  for (const [key, to] of [['.', 49], ['.', 50], ['.', 51], [',', 50], [',', 49], [',', 48], [',', 47]]) { await page.keyboard.press(key); await is(key, to); }
  await page.locator('.track').focus(); await page.keyboard.press('Home'); await is('Home', 0); await page.keyboard.press('End'); await is('End', 239);
  // Written while it stands, and while it plays: where the first letter was.
  await page.keyboard.press('Home'); await is('Home', 0);
  await page.keyboard.press('Space'); await wait(700); await page.keyboard.press('Space'); await wait(400);
  const stood = await seen(); await page.click('textarea'); await page.keyboard.type('Stood'); await page.keyboard.press('Enter');
  const one = await said('Stood'); if (one !== stood) wrong.push(`paused on ${stood}: comment on ${one}, now shows ${await seen()} at ${await page.evaluate(() => document.querySelector('video').currentTime)}`);
  await page.locator('.track').focus(); await page.keyboard.press('Space'); await wait(500);
  await page.evaluate(() => { window.typedAt = undefined; }); await page.click('textarea'); await page.keyboard.type('Ran', { delay: 60 }); await page.keyboard.press('Enter');
  const two = await said('Ran'), ran = await page.evaluate(() => typedAt); if (Math.abs(two - ran) > Math.max(1, Number(which === '60') * 2)) wrong.push(`playing at ${ran}: comment on ${two}, clock ${await page.evaluate(() => clock + ' ' + trail.slice(-3).join(' '))}`);
  bad += wrong.length;
  console.log(wrong.length ? 'FAIL' : 'ok  ', name.padEnd(8), which.padEnd(8), wrong.join('; ') || `paused ${stood} = ${one}, playing ${ran} ~ ${two}`);
}
const kill = setTimeout(() => { console.log('FAIL time limit'); process.exit(1); }, 100_000);
await Promise.all(Object.entries(BROWSERS).filter(([name]) => !asked.length || asked.includes(name)).map(async ([name, launch]) => {
  const browser = await launch();
  // Safari doesn't tell when the first frame stands, and Firefox puts it elsewhere: in both a film has to begin at 0, as
  // every one that Powermove exports does.
  await Promise.all(FILMS.filter((which) => name === 'chrome' || which !== '25-late').map((which) => film(browser, name, which).catch((error) => { bad++; console.log('FAIL', name, which, error.message.split('\n')[0]); })));
}));
clearTimeout(kill); process.exit(bad ? 1 : 0);
