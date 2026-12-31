/* Puts review links on this machine's stack and prints their addresses: one with two videos and notes, one with a password,
   and one whose first video is still on its way. The videos are real ones, made with FFmpeg: ten seconds, with sound. It all goes through the Workers,
   as the app and a browser would send it, but for the plan: Kit's workspace is put on Aero in the database.

   bun run local:review     with both Workers running (`bun run dev:local`, or `bun run local:billing`, which does this by itself) */
import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Pool } from 'pg';
import type { Page, PageNote, Review } from '@powermove/registry/wire';
import { databaseUrl, reviewUrl, workerUrl } from './lib/local-env';

const DOCUMENT = 'local-film', FPS = 24, SECONDS = 10, WIDTH = 1280, HEIGHT = 720;
const pool = new Pool({ connectionString: databaseUrl, max: 1 }), work = mkdtempSync(join(tmpdir(), 'review-'));
const ask = async <T>(url: string, init: RequestInit = {}): Promise<T> => {
  const said = await fetch(url, init);
  if (!said.ok) throw new Error(`${init.method ?? 'GET'} ${new URL(url).pathname}: ${said.status} ${await said.text()}`);
  return (said.status === 204 ? undefined : await said.json()) as T;
};
const json = (body: unknown, headers: Record<string, string> = {}, method = 'POST'): RequestInit => ({ method, headers: { 'Content-Type': 'application/json', ...headers }, body: JSON.stringify(body) });

/** Kit, on Aero: review links are a part of it. */
async function kit(): Promise<{ token: string; workspaceId: string }> {
  const { rows: [user] } = await pool.query<{ id: string }>(`insert into "user" (id, name, email, email_verified, username, display_username) values ($1, 'Kit', 'kit@example.com', true, 'kit', 'kit') on conflict (email) do update set email_verified = true returning id`, [randomUUID()]);
  const token = randomBytes(32).toString('hex');
  await pool.query(`insert into "session" (id, token, user_id, expires_at, created_at, updated_at) values ($1, $2, $3, now() + interval '90 days', now(), now())`, [randomUUID(), token, user!.id]);
  // Being asked makes the account's first workspace.
  await ask(`${workerUrl}/v2/billing`, { headers: { Authorization: `Bearer ${token}` } });
  const { rows: [workspace] } = await pool.query<{ id: string }>('select id from workspaces where personal_of = $1', [user!.id]);
  await pool.query(`insert into subscriptions (id, user_id, workspace_id, stripe_customer_id, stripe_price_id, plan, status, current_period_start, current_period_end, stripe_updated_at) values ('sub_local_kit', $1, $2, 'cus_local_kit', 'price_local', 'aero', 'active', now(), now() + interval '1 year', now())
    on conflict (id) do update set current_period_start = now(), current_period_end = now() + interval '1 year'`, [user!.id, workspace!.id]);
  await pool.query(`insert into credit_ledger (user_id, workspace_id, kind, idempotency_key, credits, subscription_id, period_start, period_end) values ($1, $2, 'grant', $3, 0, 'sub_local_kit', now(), now() + interval '1 year')`, [user!.id, workspace!.id, `invoice:local-${randomUUID()}`]);
  return { token, workspaceId: workspace!.id };
}

interface Film { video: Buffer; poster: Buffer; strip: Buffer }
async function film(name: string, hue: number): Promise<Film> {
  const at = (file: string) => join(work, `${name}.${file}`);
  const run = async (...args: string[]) => { const child = Bun.spawn(['ffmpeg', '-v', 'error', '-y', ...args], { stderr: 'pipe' }); if (await child.exited !== 0) throw new Error(`ffmpeg failed: ${await new Response(child.stderr).text()}`); };
  await run('-f', 'lavfi', '-i', `testsrc2=size=${WIDTH}x${HEIGHT}:rate=${FPS}:duration=${SECONDS},hue=h=${hue}`, '-f', 'lavfi', '-i', `sine=frequency=330:beep_factor=4:duration=${SECONDS}:sample_rate=48000`,
    '-c:v', 'libx264', '-preset', 'veryfast', '-crf', '23', '-pix_fmt', 'yuv420p', '-g', String(FPS), '-frames:v', String(FPS * SECONDS), '-c:a', 'aac', '-b:a', '128k', '-movflags', '+faststart', at('mp4'));
  await Promise.all([run('-i', at('mp4'), '-frames:v', '1', '-q:v', '3', at('poster.jpg')), run('-i', at('mp4'), '-vf', `select=not(mod(n\\,${FPS})),scale=160:90,tile=5x2`, '-frames:v', '1', '-fps_mode', 'passthrough', '-q:v', '4', at('strip.jpg'))]);
  return { video: readFileSync(at('mp4')), poster: readFileSync(at('poster.jpg')), strip: readFileSync(at('strip.jpg')) };
}

try {
  const { token, workspaceId } = await kit(), signed = { Authorization: `Bearer ${token}` }, links = `${workerUrl}/v2/reviews`;
  const make = (client: string, title: string, more: object = {}) => ask<Review>(`${workerUrl}/v2/workspaces/${workspaceId}/reviews`, json({ id: randomUUID(), documentId: DOCUMENT, comp: 'main', client, title, ...more }, signed));
  const announce = async (review: Review, done: string[] = []) => {
    const id = randomUUID();
    await ask(`${links}/${review.id}/videos`, json({ id, width: WIDTH, height: HEIGHT, frameRate: { num: FPS, den: 1 }, frames: FPS * SECONDS, audio: true, commit: null, comp: 'main', range: { start: 0, end: SECONDS * 1000 }, done }, signed));
    return id;
  };
  const send = async (review: Review, { video, poster, strip }: Film, done: string[] = []) => {
    const id = await announce(review, done), sha256 = createHash('sha256').update(video).digest('hex'), picture = (body: Buffer) => ({ method: 'PUT', headers: { ...signed, 'Content-Type': 'image/jpeg' }, body: new Uint8Array(body) });
    await ask(`${links}/${review.id}/videos/${id}/poster`, picture(poster)); await ask(`${links}/${review.id}/videos/${id}/strip`, picture(strip));
    const upload = await ask<{ state: string; id: string; partBytes: number; partCount: number }>(`${links}/${review.id}/uploads`, json({ kind: 'review', sha: sha256, size: video.length }, signed));
    if (upload.state !== 'stored') {
      for (let part = 1; part <= upload.partCount; part++) await ask(`${links}/${review.id}/uploads/${upload.id}/parts/${part}`, { method: 'PUT', headers: signed, body: new Uint8Array(video.subarray((part - 1) * upload.partBytes, part * upload.partBytes)) });
      await ask(`${links}/${review.id}/uploads/${upload.id}/finish`, { method: 'POST', headers: signed });
    }
    await ask(`${links}/${review.id}/videos/${id}/ready`, json({ sha256, strip: { every: FPS, columns: 5, count: SECONDS, width: 160, height: 90 } }, signed));
    return id;
  };

  const [first, second] = await Promise.all([film('v1', 0), film('v2', 150)]);
  const open = await make('Nova', 'Spring film', { download: true }), v1 = await send(open, first), page = `${reviewUrl}/api/${open.url!.split('/').at(-1)}`;
  const { token: visitor } = await ask<{ token: string }>(`${page}/enter`, json({ name: 'Nova' })), there = { 'X-Visitor': visitor };
  const write = (videoId: string, frame: number | null, text: string, ink: [number, number][][] = []) => ask<PageNote>(`${page}/notes`, json({ id: randomUUID(), videoId, frame, text, ink }, there));
  const title = await write(v1, 36, 'The title could stay a little longer here.');
  await write(v1, 120, 'Can this part be brighter?', [[[0.3, 0.3], [0.6, 0.3], [0.6, 0.6], [0.3, 0.6], [0.3, 0.3]]]);
  await write(v1, null, 'Love the music.');
  await ask(`${links}/${open.id}/notes/${title.id}/state`, json({ state: 'done' }, signed));
  const v2 = await send(open, second, [title.id]);
  await write(v2, 200, 'This cut comes a bit early.');
  const seen = await ask<Page>(page, { headers: there });
  if (seen.videos.length !== 2 || seen.notes.length !== 4) throw new Error('The link does not show what was sent.');

  const locked = await make('Theo', 'Teaser', { password: 'open sesame' });
  await send(locked, first);
  const waiting = await make('Ada', 'Second cut');
  await announce(waiting);

  console.log(`
Review links (project ${DOCUMENT}, workspace ${workspaceId})
  V1 and V2, with notes       ${open.url}
  password: open sesame       ${locked.url}
  its video is on the way     ${waiting.url}
  Kit (Aero), who sent them   ${token}`);
} finally { await pool.end(); rmSync(work, { recursive: true, force: true }); }
