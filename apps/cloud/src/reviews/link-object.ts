/* One review link while people watch it, in a Durable Object named by the hash of its secret.

   It knows what may be watched, so that a video's many range requests never ask the database (which is far away, and paid for
   while it is awake). Every change to the link is told to it before whoever made the change is answered (`tellLinks` in
   live.ts): it forgets what it knew, and the next request is asked of the database again. A link that is off is not
   remembered as one: it is looked for and not found, like an address that never was.

   It also holds the visitors' lines, asleep while nothing happens, and notices when a round of notes is over. What it has to
   remember is stored: it may be gone at any moment, and is as it was when it is back. */
import { openLink } from '../access';
import { dataFor, type Data } from '../db/client';
import { rowsOf } from '../db/list';
import { tellingAfter } from '../live';
import { sql } from 'drizzle-orm';
import { constantTimeEqual } from '../constant-time';
import { endRound, QUIET_MS } from './round';

/** A file that may be had here: its key in the bucket, its size, and whether it is a video. */
export interface WatchedFile { key: string; size: number; video: boolean }
interface Watched { pass: string | null; endsAt: number | null; title: string; download: boolean; videos: string[]; files: Record<string, WatchedFile> }
interface Kept { at: number; watched: Watched | null }
interface Line { pass: string | null; from: string }
/** All of a DurableObjectState there is here. */
export interface LinkState extends Pick<DurableObjectState, 'acceptWebSocket' | 'getWebSockets'> {
  storage: { get<T>(key: string): Promise<T | undefined>; put(key: string, value: unknown): Promise<void>; delete(key: string): Promise<boolean>; setAlarm(at: number): Promise<void> };
}
/** What it knows counts for so long, in case word of a change was lost. A link that isn't there is asked for sooner. */
const KNOWN_MS = 15 * 60_000, NOT_THERE_MS = 60_000;
export const PER_LINK = 300, PER_ADDRESS = 30;
/** The link is gone; the password is a new one. After any other close the page connects again. */
export const GONE = 4404, NEW_PASSWORD = 4401;

const refuse = (status: number, code: string, headers?: Record<string, string>) => Response.json({ error: { code } }, { status, headers });

export async function watched(data: Data, env: CloudflareBindings, hash: string): Promise<Watched | null> {
  const link = await openLink(data.db, env, hash);
  if (!link) return null;
  const videos = rowsOf<{ id: string }>(await data.db.execute(sql`select id from review_videos where review_id = ${link.id}::uuid and state <> 'withdrawn'`));
  const shown = sql`v.review_id = ${link.id}::uuid and v.state in ('ready', 'removed')`;
  const files = rowsOf<{ id: string; key: string; size: string; video: boolean }>(await data.db.execute(sql`select f.id, f.key, f.size, f.kind = 'video' as video from review_files f where f.review_id = ${link.id}::uuid and f.taken_at is null and f.id in (
    select unnest(array[v.file_id, v.poster_id, v.strip_id]) from review_videos v where ${shown} union all select n.still_id from review_notes n join review_videos v on v.review_id = n.review_id and v.id = n.video_id where ${shown})`));
  return { pass: link.pass, endsAt: link.endsAt === null ? null : Date.parse(link.endsAt), title: link.title, download: link.download, videos: videos.map(({ id }) => id), files: Object.fromEntries(files.map(({ id, size, ...file }) => [id, { ...file, size: Number(size) }])) };
}

export class ReviewLink {
  private kept?: Kept;
  /** Counts the changes: an answer from the database that was asked for before one is out of date. */
  private turn = 0;
  constructor(private readonly ctx: LinkState, private readonly env: CloudflareBindings, private readonly data: (env: CloudflareBindings) => Data = dataFor) {}

  async fetch(request: Request): Promise<Response> {
    const link = request.headers.get('X-Link')!, pass = request.headers.get('X-Pass-Secret');
    switch (new URL(request.url).pathname) {
      case '/changed': await this.changed(link); return new Response(null, { status: 204 });
      case '/stirred': await this.stirred(link); return new Response(null, { status: 204 });
    }
    const now = await this.know(link);
    if (!now) return refuse(404, 'gone');
    if (now.pass !== null && !constantTimeEqual(now.pass, pass ?? '')) return refuse(401, 'password');
    if (request.headers.get('Upgrade')?.toLowerCase() === 'websocket') return this.open(link, now, request.headers.get('X-From') ?? '');
    const id = request.headers.get('X-File') ?? '', file = Object.hasOwn(now.files, id) ? now.files[id] : undefined;
    return file ? Response.json({ ...file, title: now.title, download: now.download }) : refuse(404, 'gone');
  }

  private async know(link: string): Promise<Watched | null> {
    const kept = this.kept ?? await this.ctx.storage.get<Kept>('kept'), now = Date.now();
    if (kept && kept.at > now - (kept.watched ? KNOWN_MS : NOT_THERE_MS) && !(kept.watched?.endsAt && kept.watched.endsAt <= now)) return (this.kept = kept).watched;
    for (;;) {
      const turn = this.turn, found = await this.ask((data) => watched(data, this.env, link));
      if (turn !== this.turn) continue;
      this.kept = { at: now, watched: found };
      if (found) await this.ctx.storage.put('kept', this.kept); else await this.ctx.storage.delete('kept');
      return found;
    }
  }
  private async ask<T>(what: (data: Data) => Promise<T>): Promise<T> {
    const data = this.data(this.env);
    try { return await what(data); } finally { await data.end(); }
  }

  private lines() {
    return this.ctx.getWebSockets().filter((socket) => socket.readyState === WebSocket.OPEN).map((socket) => ({ socket, ...socket.deserializeAttachment() as Line }));
  }
  private async open(link: string, now: Watched, from: string): Promise<Response> {
    const lines = this.lines();
    if (lines.length >= PER_LINK || lines.filter((line) => line.from === from).length >= PER_ADDRESS) return refuse(429, 'rate_limited', { 'Retry-After': '60' });
    const [client, server] = Object.values(new WebSocketPair()) as [WebSocket, WebSocket];
    this.ctx.acceptWebSocket(server);
    server.serializeAttachment({ pass: now.pass, from } satisfies Line);
    await this.ctx.storage.put('link', link);
    await this.wake();
    return new Response(null, { status: 101, webSocket: client });
  }

  private async changed(link: string): Promise<void> {
    this.turn++;
    const lines = this.lines(), before = lines.length ? (this.kept ?? await this.ctx.storage.get<Kept>('kept'))?.watched : null;
    this.kept = undefined;
    await this.ctx.storage.delete('kept');
    // Nobody is there: whoever comes next asks.
    if (!lines.length) return;
    // Not known now, they look for themselves.
    let now: Watched | null | undefined;
    try { now = await this.know(link); } catch (error) { console.error('review link', (error as Error)?.name); }
    const back = now ? before?.videos.filter((id) => !now.videos.includes(id)) ?? [] : [];
    for (const { socket, pass } of lines) {
      try {
        if (now === null) { say(socket, { gone: true }); socket.close(GONE, 'gone'); continue; }
        for (const withdrawn of back) say(socket, { withdrawn });
        say(socket, { look: true });
        if (now && now.pass !== pass) socket.close(NEW_PASSWORD, 'password');
      } catch { /* It is on its way out. */ }
    }
    if (now === null) this.kept = undefined;
    await this.wake();
  }

  /** Someone wrote: the round is over once they have been quiet. */
  private async stirred(link: string): Promise<void> {
    await this.ctx.storage.put('link', link);
    await this.ctx.storage.put('round', Date.now() + QUIET_MS);
    await this.wake();
  }
  /** Sets the one alarm there is for whatever comes first: the end of the round, or the link's own while someone watches. */
  private async wake(): Promise<void> {
    const round = await this.ctx.storage.get<number>('round'), ends = this.lines().length ? this.kept?.watched?.endsAt : null;
    const next = Math.min(round ?? Infinity, ends ?? Infinity);
    if (next < Infinity) await this.ctx.storage.setAlarm(next);
  }
  async alarm(): Promise<void> {
    const link = await this.ctx.storage.get<string>('link'), round = await this.ctx.storage.get<number>('round'), now = Date.now();
    if (!link) return;
    if (round && round <= now) {
      const open = () => this.data(this.env);
      let later: number | null = null;
      await tellingAfter(this.env, open, () => this.ask(async (data) => { later = await data.tx((tx) => endRound(tx, sql`r.secret_hash = ${link}`)); }));
      if (later) await this.ctx.storage.put('round', later); else await this.ctx.storage.delete('round');
    }
    if (this.lines().length && !await this.know(link)) await this.changed(link);
    await this.wake();
  }

  /** The page has nothing to say here. */
  webSocketMessage(socket: WebSocket) { socket.close(1008, 'nothing is read here'); }
  webSocketClose() {}
  webSocketError() {}
}
const say = (socket: WebSocket, what: object) => socket.send(JSON.stringify(what));
