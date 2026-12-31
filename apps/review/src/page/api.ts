import type { Ink, Page, PageNote, PageSays as Says, Visitor } from '@powermove/registry/wire';

/* `ReviewPage` of the contract, as the page asks for it. */
export type PageSays = (typeof Says)['_output'];

/** `offline`: no answer, so worth asking again. `refused`: an answer the contract doesn't name. */
export type Code = 'gone' | 'password' | 'wrong_password' | 'unknown_visitor' | 'closed' | 'full' | 'rate_limited' | 'offline' | 'refused';
const CODES: readonly string[] = ['gone', 'password', 'wrong_password', 'unknown_visitor', 'closed', 'full', 'rate_limited'];
export class Refused extends Error {
  /** `after`: how many seconds to wait. */
  constructor(readonly code: Code, readonly after = 0) { super(code); }
}
export const codeOf = (error: unknown): Code => (error instanceof Refused ? error.code : 'refused');

export type Line = Pick<WebSocket, 'close' | 'onmessage' | 'onclose' | 'onopen'>;
/** What the page reaches the server by; the stand-in is another. */
export interface Net { fetch(path: string, init: RequestInit): Promise<Response>; line(path: string): Line }
export const net: Net = {
  fetch: (path, init) => fetch(path, init),
  line: (path) => new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}${path}`),
};

export type Written = { id: string; videoId: string; frame: number | null; text: string; ink: Ink };

export class Api {
  token: string | null = null;
  pass: string | null = null;
  constructor(readonly secret: string, private readonly net: Net) {}

  private async ask<T>(method: string, path: string, body?: unknown, keepalive = false): Promise<T> {
    const headers: Record<string, string> = {};
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    if (this.token) headers['X-Visitor'] = this.token;
    if (this.pass) headers['X-Pass'] = this.pass;
    let answer: Response;
    try {
      answer = await this.net.fetch(`/api/${this.secret}${path}`, { method, headers, keepalive, body: body === undefined ? null : JSON.stringify(body) });
    } catch { throw new Refused('offline'); }
    if (answer.status >= 500) throw new Refused('offline');
    if (!answer.ok) {
      const code = ((await answer.json().catch(() => null)) as { error?: { code?: string } } | null)?.error?.code ?? '';
      throw new Refused(CODES.includes(code) ? (code as Code) : answer.status === 404 && !path ? 'gone' : 'refused', Number(answer.headers.get('Retry-After')) || 0);
    }
    if (answer.status === 204) return undefined as T;
    try { return (await answer.json()) as T; } catch { throw new Refused('offline'); }
  }

  page = () => this.ask<Page>('GET', '');
  open = (password: string) => this.ask<{ pass: string }>('POST', '/open', { password });
  enter = (name: string) => this.ask<{ token: string; me: Visitor }>('POST', '/enter', { name });
  write = ({ id, videoId, frame, text, ink }: Written) => this.ask<PageNote>('POST', '/notes', { id, videoId, frame, text, ink });
  edit = (id: string, text: string) => this.ask<PageNote>('PATCH', `/notes/${id}`, { text });
  /** `leaving`: the page is closing, and this still goes out. */
  remove = (id: string, leaving = false) => this.ask<void>('DELETE', `/notes/${id}`, undefined, leaving);
  reply = (note: string, id: string, text: string) => this.ask<PageNote>('POST', `/notes/${note}/replies`, { id, text });
  removeReply = (note: string, id: string, leaving = false) => this.ask<PageNote>('DELETE', `/notes/${note}/replies/${id}`, undefined, leaving);
  answer = (videoId: string, answer: 'approved' | 'changes' | null) => this.ask<Page>('PUT', '/answer', { videoId, answer });
  played = (videoId: string) => this.ask<void>('POST', '/played', { videoId });
  report = (reason: string) => this.ask<void>('POST', '/report', { reason });

  /** Tells what the server says for as long as it isn't closed. It comes back by itself, later each time it can't. */
  listen(says: (what: PageSays | 'back') => void): () => void {
    let line: Line | null = null, tries = 0, timer = 0, over = false;
    const connect = () => {
      clearTimeout(timer);
      if (over || line) return;
      const mine = (line = this.net.line(`/api/${this.secret}/live${this.pass ? `?pass=${encodeURIComponent(this.pass)}` : ''}`));
      // Whatever was said while it was away wasn't heard.
      mine.onopen = () => { if (tries) says('back'); tries = 0; };
      mine.onmessage = ({ data }) => { try { says(JSON.parse(String(data)) as PageSays); } catch { /* not for us */ } };
      mine.onclose = () => {
        if (line === mine) line = null;
        if (!over) timer = window.setTimeout(connect, Math.min(60_000, 1000 * 2 ** tries++) * (0.75 + Math.random() / 2));
      };
    };
    const now = () => { if (document.visibilityState === 'visible') connect(); };
    addEventListener('online', now);
    document.addEventListener('visibilitychange', now);
    connect();
    return () => {
      over = true; clearTimeout(timer); line?.close(); line = null;
      removeEventListener('online', now); document.removeEventListener('visibilitychange', now);
    };
  }
}
