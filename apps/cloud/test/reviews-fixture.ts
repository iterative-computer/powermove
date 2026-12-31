/* Review links from end to end, for their tests: the cloud's Worker, the page's own Worker over it (apps/review), and the
   link's objects between them, which the runtime may drop at any moment. */
import { setSystemTime } from 'bun:test';
import { sha256Hex } from '@powermove/registry/git';
import type { Page, PageNote, Review, ReviewNote } from '@powermove/registry/wire';
import review, { type Bindings } from '../../review/src/index';
import { createReviewPage } from '../src/routes/review-page';
import { ReviewLink, type LinkState } from '../src/reviews/link-object';
import type { Data } from '../src/db/client';
import { withData } from './db';
import { afterwards } from './env';
import { FakeLive, Line } from './live';
import type { FakeR2 } from './r2';
import { studio } from './sync-fixture';

const box = (type: string, ...inside: Uint8Array[]) => {
  const size = 8 + inside.reduce((sum, { length }) => sum + length, 0), made = new Uint8Array(size);
  new DataView(made.buffer).setUint32(0, size); made.set(new TextEncoder().encode(type), 4);
  let at = 8;
  for (const one of inside) { made.set(one, at); at += one.length; }
  return made;
};
const u32 = (...values: number[]) => { const made = new DataView(new ArrayBuffer(values.length * 4)); values.forEach((value, i) => made.setUint32(i * 4, value)); return new Uint8Array(made.buffer); };
const text = (value: string) => new TextEncoder().encode(value);
export interface Film { width: number; height: number; frames: number; rate: number; audio: boolean }
export const FILM: Film = { width: 64, height: 36, frames: 48, rate: 24, audio: true };
/** An MP4 with everything the server looks at in it. `seed` makes it another file; `size` is how much picture there is. */
export function mp4(seed = 'a', film: Partial<Film & { codec: string; indexLast: boolean; turned: boolean; uneven: boolean; fragmented: boolean; size: number }> = {}): Uint8Array<ArrayBuffer> {
  const { width, height, frames, rate, audio, codec = 'avc1', size = 4000, ...odd } = { ...FILM, ...film }, scale = 24_000, delta = scale / rate;
  const track = (handler: string, entry: Uint8Array, turned = false) => box('trak',
    box('tkhd', u32(0, 0, 0, 1, 0, 0, 0, 0, 0, 0), u32(...(turned ? [0, 0x10000, 0, 0xffff0000, 0, 0] : [0x10000, 0, 0, 0, 0x10000, 0]), 0, 0, 0x40000000), u32(width << 16, height << 16)),
    box('mdia', box('mdhd', u32(0, 0, 0, scale, frames * delta, 0)), box('hdlr', u32(0, 0), text(handler), u32(0, 0, 0)),
      box('minf', box('stbl', box('stsd', u32(0, 1), entry), box('stts', ...(odd.uneven ? [u32(0, 2, frames / 2, delta * 2, frames / 2, 0)] : [u32(0, 1, frames, delta)])), box('stsz', u32(0, 0, frames), new Uint8Array(frames * 4))))));
  const picture = new Uint8Array(78); new DataView(picture.buffer).setUint16(24, width); new DataView(picture.buffer).setUint16(26, height);
  const index = box('moov', box('mvhd', new Uint8Array(100)), track('vide', box(codec, picture, box('avcC', new Uint8Array(20))), odd.turned), ...audio ? [track('soun', box('mp4a', new Uint8Array(28)))] : [], ...odd.fragmented ? [box('mvex')] : []);
  const pictures = new Uint8Array(size).map((_, i) => (seed.charCodeAt(i % seed.length) + i * 7) & 0xff), media = box('mdat', pictures), first = box('ftyp', text('isom'), u32(512), text('isom'));
  const all = odd.indexLast ? [first, media, index] : [first, index, media], made = new Uint8Array(all.reduce((sum, { length }) => sum + length, 0));
  let at = 0;
  for (const one of all) { made.set(one, at); at += one.length; }
  return made;
}
export const jpeg = (seed = 1) => new Uint8Array([0xff, 0xd8, 0xff, 0xe0, seed & 0xff, seed >> 8, 1, 2, 3, 0xff, 0xd9]);

/** The objects of links. `evict` drops one: its memory is gone, and what it stored, its lines and its alarm stay. */
export class FakeLinks {
  private readonly stored = new Map<string, Map<string, unknown>>();
  readonly alarms = new Map<string, number>();
  private readonly lines = new Map<string, Line[]>();
  private readonly awake = new Map<string, ReviewLink>();
  /** Objects that don't answer. */
  readonly dead = new Set<string>();
  constructor(private readonly env: CloudflareBindings, private readonly data: Data) {}
  idFromName(name: string) { return { name, toString: () => name, equals: (other: { name: string }) => other.name === name }; }
  get({ name }: { name: string }) { return { fetch: async (input: string, init?: RequestInit) => { if (this.dead.has(name)) throw new Error('object is gone'); return this.object(name).fetch(new Request(input, init)); } }; }
  of(name: string): Line[] { return this.lines.get(name) ?? []; }
  evict(name?: string) { if (name) this.awake.delete(name); else this.awake.clear(); }
  private object(name: string): ReviewLink {
    const there = this.awake.get(name);
    if (there) return there;
    const kept = this.stored.get(name) ?? new Map<string, unknown>(), { alarms, lines } = this;
    this.stored.set(name, kept);
    const state: LinkState = {
      acceptWebSocket: (line) => { lines.set(name, [...lines.get(name) ?? [], line as unknown as Line]); }, getWebSockets: () => (lines.get(name) ?? []) as unknown as WebSocket[],
      storage: { get: async <T>(key: string) => structuredClone(kept.get(key)) as T | undefined, put: async (key, value) => { kept.set(key, structuredClone(value)); }, delete: async (key) => kept.delete(key), setAlarm: async (at) => { alarms.set(name, at); } },
    };
    const made = new ReviewLink(state, this.env, () => this.data);
    this.awake.set(name, made);
    return made;
  }
  /** Fires the alarms that are due by now, as the runtime would. */
  async ring(): Promise<void> { for (const [name, at] of [...this.alarms]) if (at <= Date.now()) { this.alarms.delete(name); await this.object(name).alarm(); } }
}

export async function reviewing(data: Data, queries?: string[]) {
  /** What the page's Worker asked the cloud, as a log would have it. */
  const asked: { url: string; headers: string }[] = [];
  const logged = (request: Request) => { const headers: string[] = []; request.headers.forEach((value, name) => { if (!/auth|jwt|key|secret|token|^cookie$/.test(name)) headers.push(`${name}: ${value}`); }); return { url: request.url, headers: headers.join('\n') }; };
  const s = await studio(data), { env } = s, { ctx, done: told } = afterwards(), links = new FakeLinks(env, data), live = new FakeLive(), files = env.REVIEWS as unknown as FakeR2;
  Object.assign(env, { REVIEW_LINKS: links, LIVE: live });
  const cloud = createReviewPage({ data: () => data }), gone = { left: Infinity }, looks = { left: Infinity };
  const bindings: Bindings = {
    ORIGIN: env.REVIEW_ORIGIN, REVIEWS: env.REVIEWS, CLOUD: { fetch: async (request: Request) => { asked.push(logged(request)); return cloud.fetch(request, env, ctx); } } as unknown as Fetcher,
    ASSETS: { fetch: async (request: Request) => new URL(request.url).pathname === '/index.html' ? new Response('<!doctype html><html><head><title>Review</title></head><body></body></html>', { headers: { 'Content-Type': 'text/html; charset=utf-8', ETag: '"page"' } }) : new URL(request.url).pathname === '/page.js' ? new Response('0', { headers: { 'Content-Type': 'text/javascript' } }) : new Response(null, { status: 404 }) } as unknown as Fetcher,
    RL_PAGE: { limit: async () => ({ success: true }) } as RateLimit, RL_LOOK: { limit: async () => ({ success: looks.left-- > 0 }) } as RateLimit, RL_GONE: { limit: async () => ({ success: gone.left-- > 0 }) } as RateLimit,
  };
  const url = 'https://review.trypowermove.com', visit = (path: string, init: RequestInit = {}, from = '192.0.2.1') => review.fetch(new Request(url + path, { ...init, headers: { 'CF-Connecting-IP': from, ...init.headers as Record<string, string> } }), bindings);
  const said = async (response: Response) => { const body = await response.text(); return { status: response.status, body: (body ? JSON.parse(body) : null) as any }; };

  type Who = typeof s.owner;
  /** A link of the owner's, in a project of their own unless one is named. */
  const link = async (who: Who = s.member, more: object = {}): Promise<Review> => {
    const { status, body } = await who.ask('POST', `/v2/workspaces/${s.workspace}/reviews`, { id: crypto.randomUUID(), documentId: 'own-film', comp: 'main', client: 'Nova', title: 'Spring', ...more });
    if (status !== 201) throw new Error(`no link: ${status} ${JSON.stringify(body)}`);
    return body;
  };
  const announce = async (at: Review, who: Who = s.member, more: Partial<Film> & { done?: string[]; id?: string } = {}) => {
    const { rate, done: seen = [], id = crypto.randomUUID(), ...film } = { ...FILM, ...more };
    const answer = await who.ask('POST', `/v2/reviews/${at.id}/videos`, { id, ...film, frameRate: { num: rate, den: 1 }, commit: null, comp: 'main', range: { start: 0, end: 1000 }, done: seen });
    if (answer.status !== 200) throw new Error(`not sent: ${answer.status} ${JSON.stringify(answer.body)}`);
    return id;
  };
  const picture = (at: Review, path: string, who: Who = s.member, bytes = jpeg()) => who.ask('PUT', `/v2/reviews/${at.id}/${path}`, bytes, { 'content-type': 'image/jpeg' });
  const upload = async (at: Review, bytes: Uint8Array, who: Who = s.member) => {
    const sha = await sha256Hex(bytes), base = `/v2/reviews/${at.id}/uploads`, started = await who.ask('POST', base, { kind: 'review', sha, size: bytes.length });
    if (started.status !== 200) throw new Error(`no upload: ${started.status} ${JSON.stringify(started.body)}`);
    if (started.body.state === 'stored') return sha;
    const put = await who.ask('PUT', `${base}/${started.body.id}/parts/1`, bytes, { 'content-length': String(bytes.length) }), finished = await who.ask('POST', `${base}/${started.body.id}/finish`);
    if (put.status !== 204 || finished.status !== 200) throw new Error(`not up: ${JSON.stringify([put, finished])}`);
    return sha;
  };
  const ready = (at: Review, video: string, sha256: string, who: Who = s.member, strip: object | null = null) => who.ask('POST', `/v2/reviews/${at.id}/videos/${video}/ready`, { sha256, strip });
  /** Sends a whole video. */
  const send = async (at: Review, bytes = mp4(), who: Who = s.member, more: Parameters<typeof announce>[2] = {}) => {
    const video = await announce(at, who, more);
    await picture(at, `videos/${video}/poster`, who);
    const answer = await ready(at, video, await upload(at, bytes, who), who);
    if (answer.status !== 200) throw new Error(`not ready: ${answer.status} ${JSON.stringify(answer.body)}`);
    return video;
  };
  const post = (at: Review, what: string, who: Who = s.member) => who.ask('POST', `/v2/reviews/${at.id}/${what}`, {});
  const secretOf = (at: Review) => at.url!.split('/').at(-1)!;

  /** Someone at a link, with the browser's header for each thing it keeps. */
  const visitor = (at: Review | string, name?: string, from?: string) => {
    const secret = typeof at === 'string' ? at : secretOf(at), keeps: Record<string, string> = {};
    const bare = (method: string, path: string, body?: unknown) => visit(`/api/${secret}${path}`, { method, headers: { ...keeps, ...body !== undefined && { 'content-type': 'application/json' } }, ...body !== undefined && { body: JSON.stringify(body) } }, from);
    const ask = async (method: string, path: string, body?: unknown) => said(await bare(method, path, body));
    const enter = async (as: string) => { const answer = await ask('POST', '/enter', { name: as }); if (answer.status === 200) keeps['X-Visitor'] = answer.body.token; return answer; };
    const me = {
      secret, keeps, ask, bare, enter, page: async () => (await ask('GET', '')).body as Page,
      open: async (password: string) => { const answer = await ask('POST', '/open', { password }); if (answer.status === 200) keeps['X-Pass'] = answer.body.pass; return answer; },
      write: async (videoId: string, words = 'Longer, please.', more: object = {}): Promise<PageNote> => { const answer = await ask('POST', '/notes', { id: crypto.randomUUID(), videoId, frame: 3, text: words, ...more }); if (answer.status !== 200) throw new Error(`not written: ${answer.status} ${JSON.stringify(answer.body)}`); return answer.body; },
      /** The first bytes of an address the page gave. */
      play: (address: string, range: string | null = 'bytes=0-1', headers: Record<string, string> = {}) => visit(address, { headers: { ...range !== null && { Range: range }, ...headers } }, from),
      watch: async () => { const before = links.of(hash).length, answer = await Promise.resolve(cloud.fetch(new Request('https://cloud/live', { headers: { ...keeps['X-Pass'] && { 'X-Pass-Secret': keeps['X-Pass'] }, Upgrade: 'websocket', 'X-Secret': secret, 'X-From': from ?? '192.0.2.1' } }), env, ctx)).catch((error: unknown) => { if (error instanceof RangeError) return null; throw error; }); const line = links.of(hash)[before]; if (!line) throw new Error(`no line: ${answer?.status}`); return line; },
    };
    let hash = '';
    return (async () => { hash = await sha256Hex(text(secret)); if (name) await enter(name); return { ...me, hash }; })();
  };
  const notes = async (at: Review, who: Who = s.member): Promise<ReviewNote[]> => (await who.ask('GET', `/v2/reviews/${at.id}/notes`)).body.items;
  /** So much later, with whatever was to ring in between. */
  const later = async (ms: number) => { setSystemTime(new Date(Date.now() + ms)); await links.ring(); };
  const done = async () => { await told(); await s.done(); };
  return { ...s, asked, done, files, links, live, bindings, gone, looks, visit, link, announce, picture, upload, ready, send, post, visitor, notes, later, secretOf, queries };
}
export type Reviewing = Awaited<ReturnType<typeof reviewing>>;
export const at = (run: (r: Reviewing, data: Data) => Promise<void>) => () => withData(async (data) => { const r = await reviewing(data); try { await run(r, data); } finally { await r.done(); setSystemTime(); } });
