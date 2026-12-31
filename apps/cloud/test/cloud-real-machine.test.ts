/* This server and a real `pm-machine`, which know each other only from wire/cloud-renders.ts otherwise. It runs by hand:

     PM_REAL_MACHINE   a command that starts one, with POWERMOVE_TICKET and POWERMOVE_ORIGIN (http://127.0.0.1:<port>) in its
                       environment, and that ends with it. It needs root's rights on a Linux machine: a container will do.
     PM_REAL_SENT      a folder a Mac packed (docs/engine/sent-folder.md), with a file longer than 32 MiB, so that one comes in
                       pieces, and one layer called `clip` that shows it. The machine has the engine that packed it.
     PM_REAL_VIDEO     where the video goes that it hands in, to be looked at. */
import { beforeAll, expect, test } from 'bun:test';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { spawn, type ChildProcess } from 'node:child_process';
import { sha256Hex } from '@powermove/registry/git';
import { studio } from './cloud-fixture';
import { withData } from './db';
import { mediaForm, settings } from './sync-fixture';
import type { Data } from '../src/db/client';
import type { Door } from '../src/cloud/door';
import { tick } from '../src/cloud/drive';

const { PM_REAL_MACHINE: command, PM_REAL_SENT: folder, PM_REAL_VIDEO: out } = process.env;
const real = test.skipIf(!command || !folder), SMALL = 8 * 2 ** 20, wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
type Studio = Awaited<ReturnType<typeof studio>> & { data: Data };
const text = (bytes: Uint8Array) => new TextDecoder().decode(bytes);

/** Machines of this Mac's own, one process each. */
class RealDoor implements Door {
  readonly here = new Map<string, { key: string; process: ChildProcess }>();
  origin = '';
  async start({ key, order }: Parameters<Door['start']>[0]) {
    const before = [...this.here].find(([, m]) => m.key === key);
    if (before) return { id: before[0] };
    const process_ = spawn('sh', ['-c', command!], { stdio: ['ignore', 'inherit', 'inherit'], env: { ...process.env, POWERMOVE_TICKET: order.ticket, POWERMOVE_ORIGIN: this.origin } }), id = `real-${this.here.size + 1}`;
    this.here.set(id, { key, process: process_ });
    return { id };
  }
  private runs = (id: string) => { const one = this.here.get(id); return !!one && one.process.exitCode === null && one.process.signalCode === null; };
  async look(id: string) { return this.runs(id) ? 'running' as const : 'gone' as const; }
  async end(id: string) { if (this.runs(id)) this.here.get(id)!.process.kill('SIGTERM'); }
  async list() { return [...this.here].filter(([id]) => this.runs(id)).map(([id, { key }]) => ({ id, key })); }
}

let files: Uint8Array[] = [], engine = '';
beforeAll(() => {
  if (!command || !folder) return;
  const manifest = new Uint8Array(readFileSync(`${folder}/manifest.json`));
  engine = JSON.parse(text(manifest)).engine;
  files = [manifest, ...readdirSync(`${folder}/files`).map((name) => new Uint8Array(readFileSync(`${folder}/files/${name}`)))];
});

/** The render of these files, sent as the app sends them, and driven until `until` says so. */
async function drawn(s: Studio, door: RealDoor, bytes: Uint8Array[], until: (state: string) => boolean | Promise<boolean>) {
  const { member } = s, asked = { engine, weight: { frameMicros: 10_000 }, settings: { ...settings, format: { kind: 'h264' } } };
  s.priced((prices) => { prices.engines[engine] = 'image'; });
  const price = await member.ask('POST', '/v2/cloud-renders/price', s.asking(asked));
  const { id } = await s.press(member, { ...asked, maximum: price.body.maximum }), named = await s.naming(bytes);
  const { missing } = (await member.ask('POST', s.at(id, '/files'), { files: named })).body as { missing: string[] };
  for (const [n, one] of bytes.entries()) {
    const sha = named[n]!.sha256;
    if (one.length <= SMALL || !missing.includes(sha)) continue;
    const { id: upload, partBytes, partCount } = (await member.ask('POST', s.at(id, '/uploads'), { sha })).body;
    for (let part = 1; part <= partCount; part++) {
      const piece = one.slice((part - 1) * partBytes, part * partBytes);
      expect((await member.request('PUT', s.at(id, `/uploads/${upload}/parts/${part}`), piece, { 'content-length': String(piece.length) })).status).toBe(204);
    }
    for (let state = 'checking'; state !== 'stored';) state = (await member.ask('POST', s.at(id, `/uploads/${upload}/finish`))).body.state;
  }
  const rest = bytes.filter((one, n) => one.length <= SMALL && missing.includes(named[n]!.sha256));
  if (rest.length) expect((await member.ask('POST', s.at(id, '/media'), await mediaForm(rest))).status).toBe(200);
  expect((await member.ask('POST', s.at(id, '/ready'), { manifest: named[0]!.sha256, files: bytes.length })).body.state).toBe('waiting');
  const stages: string[] = [];
  for (const end = Date.now() + 100_000; Date.now() < end; await wait(200)) {
    await tick(s.data, s.env, door, new Date(0));
    const { state } = await s.row(id);
    if (stages.at(-1) !== state) stages.push(state);
    if (await until(state)) return { id, stages };
  }
  throw new Error(`it never got there: ${stages}`);
}

/** The server as machines reach it, and a studio in it. */
async function open(run: (s: Studio, door: RealDoor, heard: string[]) => Promise<void>) {
  await withData(async (data) => {
    const s = { ...await studio(data), data }, door = new RealDoor(), heard: string[] = [];
    s.env.MACHINES = door;
    const server = Bun.serve({ hostname: '127.0.0.1', port: 0, maxRequestBodySize: 2 ** 30, idleTimeout: 120, fetch: async (request) => {
      const { pathname } = new URL(request.url);
      const answer = await s.app.fetch(request, s.env, { waitUntil() {}, passThroughOnException() {}, props: {} } as unknown as ExecutionContext);
      heard.push(`${request.method} ${pathname.replace(/[0-9a-f-]{36,64}/, '*').replace(/parts\/\d+/, 'parts/*')} ${answer.status}`);
      return answer;
    } });
    door.origin = `http://127.0.0.1:${server.port}`;
    try { await run(s, door, heard); } finally { for (const [id] of door.here) await door.end(id); await server.stop(true); }
  });
}
const over = async (door: RealDoor) => { for (let n = 0; n < 100 && (await door.list()).length; n++) await wait(100); return door.list(); };

real('a real machine takes a job from this server and hands in its video', () => open(async (s, door, heard) => {
  const { id, stages } = await drawn(s, door, files, (state) => ['done', 'failed', 'cancelled'].includes(state));
  expect([stages.at(-1), (await s.row(id)).failure]).toEqual(['done', null]);
  expect(heard.filter((one) => !/ 20[046]$/.test(one) && one !== 'POST /v2/machine/exchange 409')).toEqual([]);
  const video = new Uint8Array(await (await s.member.request('GET', s.at(id, '/video'))).arrayBuffer());
  expect(text(video.slice(4, 8))).toBe('ftyp');
  if (out) writeFileSync(out, video);
  expect(await over(door)).toEqual([]);
}), 110_000);

real('the layer it stopped at is known by its short id, and to nobody by its name', () => open(async (s, door) => {
  // The longest file under the name of what it is now, damaged from just behind its start: the video shows only that.
  const footage = [...files].sort((a, b) => b.length - a.length)[0]!, damaged = footage.slice().fill(0x55, footage.length / 50, footage.length * 2 / 3);
  const names = await Promise.all([footage, damaged].map(sha256Hex)), said = JSON.parse(text(files[0]!).replaceAll(names[0]!, names[1]!));
  // A manifest lists its files in order.
  said.files = Object.fromEntries(Object.entries(said.files).sort(([a], [b]) => a < b ? -1 : 1));
  const manifest = new TextEncoder().encode(JSON.stringify(said));
  const { id } = await drawn(s, door, [manifest, ...files.slice(1).map((one) => one === footage ? damaged : one)], (state) => state === 'failed');
  const failure = (await s.member.ask('GET', s.at(id))).body.failure;
  expect(failure).toMatchObject({ reason: 'cannot_draw', layer: (await sha256Hex(new TextEncoder().encode('clip'))).slice(0, 16) });
  expect(await over(door)).toEqual([]);
}), 110_000);

real('a machine whose render was cancelled ends', () => open(async (s, door) => {
  const { id } = await drawn(s, door, files, (state) => state === 'drawing');
  expect((await s.member.ask('POST', s.at(id, '/cancel'))).status).toBe(200);
  // Not told by the provider: it hears it from this server.
  expect(await over(door)).toEqual([]);
}), 110_000);
