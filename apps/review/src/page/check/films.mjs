/* Makes the films the stand-in shows, into `.films`: node src/page/check/films.mjs. What is there already stays.
   `count-*` have their frame number burnt in, as figures and as eight fields that a script reads (the lowest bit first, on
   black). The first frame of `count-25-late` stands two frames after 0. */
import { execFile } from 'node:child_process';
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { chromium } from './playwright.mjs';

const run = promisify(execFile), out = join(import.meta.dirname, '../../../.films');
const ffmpeg = (...args) => run('ffmpeg', ['-v', 'error', '-y', ...args]);
mkdirSync(out, { recursive: true });
const missing = (name) => !existsSync(join(out, `${name}.mp4`));
const X264 = ['-c:v', 'libx264', '-profile:v', 'high', '-bf', '2', '-pix_fmt', 'yuv420p', '-c:a', 'aac', '-shortest', '-movflags', '+faststart'];
/** Its picture, and the small ones along it. */
async function pictures(name, cell, at = 1) {
  const film = join(out, `${name}.mp4`);
  await Promise.all([
    ffmpeg('-ss', String(at), '-i', film, '-frames:v', '1', '-q:v', '4', join(out, `${name}.jpg`)),
    ffmpeg('-i', film, '-vf', `select='not(mod(n,12))',scale=${cell},tile=10x14`, '-fps_mode', 'vfr', '-frames:v', '1', '-q:v', '5', join(out, `${name}-strip.jpg`)),
  ]);
}

const counts = [['count-23976', '24000/1001'], ['count-25', '25'], ['count-25-late', '25'], ['count-2997', '30000/1001'], ['count-60', '60']].filter(([name]) => missing(name));
if (counts.length) {
  const browser = await chromium.launch({ channel: 'chrome' }), page = await browser.newPage();
  const sheet = join(out, 'numbers.png');
  const data = await page.evaluate(() => {
    const W = 640, H = 360, c = Object.assign(document.createElement('canvas'), { width: W * 16, height: H * 15 }), g = c.getContext('2d');
    for (let n = 0; n < 240; n++) {
      const x = (n % 16) * W, y = Math.floor(n / 16) * H;
      g.fillStyle = `hsl(${20 + n / 6} 22% 26%)`; g.fillRect(x, y, W, H);
      for (let b = 0; b < 8; b++) { g.fillStyle = (n >> b) & 1 ? '#fff' : '#000'; g.fillRect(x + b * 80, y, 80, 80); }
      g.fillStyle = '#fff'; g.font = '600 190px system-ui'; g.textAlign = 'center'; g.fillText(String(n), x + W / 2, y + 290);
    }
    return c.toDataURL('image/png').split(',')[1];
  });
  void browser.close();
  writeFileSync(sheet, Buffer.from(data, 'base64'));
  await Promise.all(counts.map(async ([name, rate]) => {
    await ffmpeg('-loop', '1', '-framerate', rate, '-i', sheet, '-f', 'lavfi', '-i', 'anullsrc=r=48000:cl=mono', '-vf', "crop=640:360:'mod(n,16)*640':'floor(n/16)*360'", '-frames:v', '240', ...X264, '-g', '48', ...(name.endsWith('late') ? ['-bf', '0', '-output_ts_offset', '0.08'] : []), join(out, `${name}.mp4`));
    await pictures(name, '160:90');
  }));
  rmSync(sheet);
}
// Something that moves, in every shape. Put films of your own in their place to see the page as a client does.
await Promise.all([['garden', '1920x1080', '240:136', 622], ['garden-v1', '1920x1080', '240:136', 622], ['square', '1080x1080', '140:140', 622], ['wide', '1920x804', '240:100', 622], ['tall', '1080x1920', '90:160', 447]].filter(([name]) => missing(name)).map(async ([name, size, cell, frames], i) => {
  await ffmpeg('-f', 'lavfi', '-i', `gradients=s=${size}:r=25:c0=0x3b2a20:c1=0xc98f6b:c2=0x5d6b3a:nb_colors=3:seed=${i + 3}:speed=0.02`, '-f', 'lavfi', '-i', 'sine=f=220:r=48000', '-frames:v', String(frames), ...X264, '-preset', 'veryfast', '-g', '25', join(out, `${name}.mp4`));
  await pictures(name, cell);
}));
