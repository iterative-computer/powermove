import type { Written } from './api';

/* What this browser keeps of a link, since the page has no cookies: who one is there, where one was in each video, and words
   that aren't sent yet. */
export type Draft = { text: string; frame: number | null; whole: boolean; ink: Written['ink'] };
/** Words on their way: a comment, or a reply `to` one. */
export type Out = Written & { to?: string; at: string };
export type Kept = { token?: string; pass?: string; name?: string; spots?: Record<string, number>; drafts?: Record<string, Draft>; out?: Out[] };

const read = <T>(key: string): T | null => { try { return JSON.parse(localStorage.getItem(key) ?? 'null') as T; } catch { return null; } };
const write = (key: string, value: unknown) => { try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* a private window */ } };

export class Keep {
  private readonly key: string;
  private kept: Kept;
  constructor(secret: string) { this.key = `link:${secret}`; this.kept = read<Kept>(this.key) ?? {}; }
  get<K extends keyof Kept>(what: K): Kept[K] { return this.kept[what]; }
  set<K extends keyof Kept>(what: K, value: Kept[K]) { this.kept = { ...this.kept, [what]: value }; write(this.key, this.kept); }
  forget() { this.kept = {}; try { localStorage.removeItem(this.key); } catch { /* nothing was kept */ } }
}
/** Of this browser, whatever the link. */
export const mine = { get volume() { return read<number>('volume') ?? 1; }, set volume(v: number) { write('volume', v); }, get name() { return read<string>('name') ?? ''; }, set name(v: string) { write('name', v); } };
