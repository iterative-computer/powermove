import type { Page, PageNote, PageVideo, Visitor } from '@powermove/registry/wire';
import { Api, codeOf, Refused, type Code, type Net } from './api';
import { Keep, mine, type Draft, type Out } from './keep';

/** A comment as it is shown: the server's, or one that isn't there yet. */
export type Said = PageNote & { sending?: true; stuck?: string };
export type Reply = PageNote['replies'][number] & { sending?: true; stuck?: string };
type Notice = { text: string; undo?: () => void };

/** How long a deleted comment can be brought back, before the server hears of it. */
const REGRET = 6000;
const WHY: Partial<Record<Code, string>> = { closed: 'Comments are closed', full: 'No room for more comments', refused: 'Not sent' };

export class Link {
  readonly api: Api;
  readonly keep: Keep;
  /** `away`: no answer to the very first question. */
  state = $state<'opening' | 'away' | 'password' | 'gone' | 'open'>('opening');
  page = $state.raw<Page | null>(null);
  /** The video being watched, which stays though a newer one arrives. */
  private watching = $state<string | null>(null);
  /** The number of the one that was taken back while it was watched. */
  taken = $state<number | null>(null);
  notice = $state.raw<Notice | null>(null);
  private out = $state.raw<(Out & { stuck?: string })[]>([]);
  private leaving = $state.raw<Record<string, { timer: number; go: (closing: boolean) => void }>>({});

  constructor(secret: string, net: Net) {
    this.api = new Api(secret, net);
    this.keep = new Keep(secret);
    this.api.token = this.keep.get('token') ?? null;
    this.api.pass = this.keep.get('pass') ?? null;
    this.out = this.keep.get('out') ?? [];
  }

  /* ---- what is shown ---- */
  readonly me = $derived(this.page?.me ?? null);
  readonly videos = $derived(this.page?.videos ?? []);
  readonly video = $derived<PageVideo | null>(this.taken !== null ? null : (this.videos.find((v) => v.id === this.watching) ?? this.videos[0] ?? null));
  readonly newest = $derived(this.videos[0] ?? null);
  private readonly notes = $derived.by<Said[]>(() => {
    const page = this.page, me = page?.me;
    if (!page) return [];
    const { leaving, out } = this, there = new Set(page.notes.map((n) => n.id));
    const own = (o: Out & { stuck?: string }, by: Visitor) => ({ id: o.id, by, text: o.text, at: o.at, mine: true, ...(o.stuck ? { stuck: o.stuck } : { sending: true as const }) });
    const waiting = me ? out.filter((o) => !o.to && !there.has(o.id)).map((o): Said => ({ ...own(o, me), videoId: o.videoId, frame: o.frame, ink: o.ink, editedAt: null, replies: [], done: false, still: null })) : [];
    return [...page.notes, ...waiting].filter((n) => !(n.id in leaving)).map((n) => {
      const replies = n.replies.filter((r) => !(r.id in leaving)), more = me ? out.filter((o) => o.to === n.id && !n.replies.some((r) => r.id === o.id)).map((o) => own(o, me)) : [];
      return replies.length === n.replies.length && !more.length ? n : { ...n, replies: [...replies, ...more] };
    });
  });
  /** On the video that is watched, by its moments; what is about all of it comes first. */
  readonly here = $derived(this.notes.filter((n) => n.videoId === this.video?.id).sort((a, b) => (a.frame ?? -1) - (b.frame ?? -1) || a.at.localeCompare(b.at)));
  /** On the videos before it, the latest first. */
  readonly earlier = $derived(this.videos.filter((v) => v.number < (this.video?.number ?? 0)).map((video) => ({ video, notes: this.notes.filter((n) => n.videoId === video.id).sort((a, b) => (a.frame ?? -1) - (b.frame ?? -1)) })).filter(({ notes }) => notes.length));
  readonly answer = $derived(this.video?.answers.find((a) => a.mine)?.answer ?? null);

  /* ---- coming in ---- */
  async open() {
    try { await this.look(); } catch (error) {
      if (codeOf(error) === 'offline' && this.state === 'opening') this.state = 'away';
    }
    if (this.state !== 'open') return;
    this.stop = this.api.listen((says) => {
      if (says === 'back') void this.look().catch(() => {}), this.resume();
      else if ('gone' in says) this.gone();
      else if ('withdrawn' in says) {
        if (says.withdrawn === this.video?.id) this.taken = this.video.number;
        void this.look().catch(() => {});
      } else void this.look().catch(() => {});
    });
    addEventListener('online', this.resume);
    addEventListener('pagehide', this.settle);
    void this.flush();
  }
  private stop: (() => void) | null = null;
  private gone() { this.stop?.(); this.stop = null; this.state = 'gone'; this.page = null; }

  /** Every change of ours counts it up: an answer that was asked for before it is old. */
  private changes = 0;
  private looking: Promise<void> | null = null;
  private again = false;
  look(): Promise<void> {
    if (this.looking) { this.again = true; return this.looking; }
    return (this.looking = (async () => {
      try {
        for (;;) {
          this.again = false;
          const before = this.changes, page = await this.api.page();
          if (before !== this.changes || this.again) continue;
          return this.take(page);
        }
      } catch (error) {
        const code = codeOf(error);
        if (code === 'gone') this.gone();
        else if (code === 'password') { this.stop?.(); this.stop = null; this.api.pass = null; this.keep.set('pass', undefined); this.state = 'password'; this.page = null; }
        else throw error;
      } finally { this.looking = null; }
    })());
  }
  private take(page: Page) {
    // Taken back while nobody could tell us.
    if (this.watching && this.taken === null && !page.videos.some((v) => v.id === this.watching)) this.taken = this.videos.find((v) => v.id === this.watching)?.number ?? null;
    this.page = page;
    this.state = 'open';
    if (this.taken === null) this.watching ??= page.videos[0]?.id ?? null;
  }

  /** False when that isn't the password. */
  async unlock(password: string) {
    try { this.api.pass = (await this.api.open(password)).pass; } catch (error) {
      if (codeOf(error) === 'wrong_password') return false;
      if (codeOf(error) === 'gone') { this.gone(); return true; }
      throw error;
    }
    this.keep.set('pass', this.api.pass);
    await this.open();
    return true;
  }
  async enter(name: string) {
    this.api.token = null;
    const { token, me } = await this.api.enter(name);
    this.api.token = token;
    this.keep.set('token', token); this.keep.set('name', name); mine.name = name;
    this.changes++;
    if (this.page) this.page = { ...this.page, me };
    void this.look().catch(() => {});
  }
  /** Does `what`; a visitor the server doesn't know any more comes in again under the same name. */
  private async as<T>(what: () => Promise<T>): Promise<T> {
    try { return await what(); } catch (error) {
      const code = codeOf(error), name = this.keep.get('name');
      if (code === 'gone') this.gone();
      if (code === 'password') void this.look().catch(() => {});
      if (code === 'closed' && this.page) this.page = { ...this.page, comments: false };
      if (code !== 'unknown_visitor' || !name) throw error;
      await this.enter(name);
      return what();
    }
  }

  /* ---- which video ---- */
  watch(id: string) { this.taken = null; this.watching = id; }

  /* ---- writing ---- */
  draft(videoId: string): Draft | null { return this.keep.get('drafts')?.[videoId] ?? null; }
  hold(videoId: string, draft: Draft | null) {
    const { [videoId]: _, ...others } = this.keep.get('drafts') ?? {};
    this.keep.set('drafts', draft ? { ...others, [videoId]: draft } : others);
  }
  private put(note: PageNote) {
    this.changes++;
    if (!this.page) return;
    const there = this.page.notes.some((n) => n.id === note.id);
    this.page = { ...this.page, notes: there ? this.page.notes.map((n) => (n.id === note.id ? note : n)) : [...this.page.notes, note] };
  }
  send(words: Omit<Out, 'id' | 'at'>) {
    const id = crypto.randomUUID();
    this.queue([...this.out, { ...words, id, at: new Date().toISOString() }]);
    void this.flush();
    return id;
  }
  private queue(out: typeof this.out) { this.out = out; this.keep.set('out', out.map(({ stuck: _, ...o }) => o)); }
  retry(id: string) { this.out = this.out.map(({ stuck, ...o }) => (o.id === id || !stuck ? o : { ...o, stuck })); void this.flush(); }
  drop(id: string) { this.queue(this.out.filter((o) => o.id !== id)); }

  private flushing = false;
  private wait = 0;
  private waits = 0;
  /** Sends what waits, one after the other. What finds no server waits on, and is tried again. */
  flush = async () => {
    if (this.flushing || !this.me) return;
    this.flushing = true; clearTimeout(this.wait);
    try {
      for (let next; (next = this.out.find((o) => !o.stuck)); ) {
        const one = next;
        try {
          const note = await this.as(() => (one.to ? this.api.reply(one.to, one.id, one.text) : this.api.write(one)));
          this.put(note);
          this.queue(this.out.filter((o) => o.id !== one.id));
          this.waits = 0;
        } catch (error) {
          const code = codeOf(error);
          if (this.state !== 'open') return;
          if (code === 'offline' || code === 'rate_limited') {
            this.out = this.out.map((o) => (o.stuck ? o : { ...o, stuck: 'Not sent yet' }));
            const after = error instanceof Refused && error.after ? error.after * 1000 : Math.min(60_000, 4000 * 2 ** this.waits++);
            this.wait = window.setTimeout(this.resume, after);
            return;
          }
          this.out = this.out.map((o) => (o.id === one.id ? { ...o, stuck: WHY[code] ?? 'Not sent' } : o));
        }
      }
    } finally { this.flushing = false; }
  };
  private resume = () => { this.free(); void this.flush(); };
  private free() { this.out = this.out.map(({ stuck, ...o }) => (stuck === 'Not sent yet' ? o : { ...o, ...(stuck ? { stuck } : {}) })); }

  /** Throws where it didn't work, so that the words stay in their field. */
  async edit(id: string, text: string) { this.put(await this.as(() => this.api.edit(id, text))); }

  /** Goes at once, and can be brought back for a while; only then the server is told. */
  remove(id: string, from?: string) {
    if (this.out.some((o) => o.id === id)) return this.drop(id);
    const go = (closing: boolean) => {
      clearTimeout(this.leaving[id]?.timer);
      const sent = from ? this.api.removeReply(from, id, closing) : this.api.remove(id, closing);
      if (closing) return void sent.catch(() => {});
      sent.then((note) => {
        if (note) this.put(note);
        else { this.changes++; if (this.page) this.page = { ...this.page, notes: this.page.notes.filter((n) => n.id !== id) }; }
      }).catch((error) => { if (codeOf(error) !== 'gone') this.tell({ text: 'Couldn’t delete the comment' }); }).finally(() => this.back(id));
    };
    this.leaving = { ...this.leaving, [id]: { go, timer: window.setTimeout(go, REGRET, false) } };
    this.tell({ text: from ? 'Reply deleted' : 'Comment deleted', undo: () => this.back(id) }, REGRET);
  }
  private back(id: string) { clearTimeout(this.leaving[id]?.timer); const { [id]: _, ...others } = this.leaving; this.leaving = others; }
  private settle = () => { for (const { go } of Object.values(this.leaving)) go(true); this.leaving = {}; };

  async decide(answer: 'approved' | 'changes' | null) {
    const { page, video, me } = this;
    if (!page || !video || !me) return;
    // Shown at once; the server's word replaces it.
    const others = video.answers.filter((a) => !a.mine);
    this.changes++;
    this.page = { ...page, videos: page.videos.map((v) => (v.id === video.id ? { ...v, answers: answer ? [...others, { by: me, answer, at: new Date().toISOString(), mine: true }] : others } : v)) };
    try { const after = await this.as(() => this.api.answer(video.id, answer)); this.changes++; this.take(after); } catch (error) {
      if (this.state !== 'open') return;
      this.tell({ text: codeOf(error) === 'offline' ? 'You’re offline. Try again in a moment.' : 'That didn’t go through' });
      this.changes++;
      if (this.page) this.page = { ...this.page, videos: this.page.videos.map((v) => (v.id === video.id ? { ...v, answers: video.answers } : v)) };
    }
  }
  played(id: string) { void this.api.played(id).catch(() => {}); }
  report(reason: string) { return this.api.report(reason); }

  private quiet = 0;
  tell(notice: Notice | null, ms = 5000) {
    clearTimeout(this.quiet);
    this.notice = notice;
    if (notice) this.quiet = window.setTimeout(() => (this.notice = null), ms);
  }
}
