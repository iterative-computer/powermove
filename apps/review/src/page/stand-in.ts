import type { Page, PageNote, PageVideo, Visitor } from '@powermove/registry/wire';
import type { Net, PageSays } from './api';

/* A server in the page, for working on it and trying it: it answers `ReviewPage` as the contract says. Only `bun run dev` has
   it. `/?demo` names one of SCENES, `&film=tall` another film, `&keep` leaves what an earlier visit wrote; `window.server`
   does what an editor would. */

type Film = { width: number; height: number; num: number; den: number; frames: number; strip: { every: number; columns: number; count: number; width: number; height: number } };
const strip = (every: number, frames: number, width: number, height: number) => ({ every, columns: 10, count: Math.min(140, Math.ceil(frames / every)), width, height });
const FILMS: Record<string, Film> = {
  garden: { width: 1920, height: 1080, num: 25, den: 1, frames: 622, strip: strip(12, 622, 240, 136) },
  'garden-v1': { width: 1920, height: 1080, num: 25, den: 1, frames: 622, strip: strip(12, 622, 240, 136) },
  square: { width: 1080, height: 1080, num: 25, den: 1, frames: 622, strip: strip(12, 622, 140, 140) },
  wide: { width: 1920, height: 804, num: 25, den: 1, frames: 622, strip: strip(12, 622, 240, 100) },
  tall: { width: 1080, height: 1920, num: 25, den: 1, frames: 447, strip: strip(12, 447, 90, 160) },
  ...Object.fromEntries(([['23976', 24000, 1001], ['25', 25, 1], ['25-late', 25, 1], ['2997', 30000, 1001], ['60', 60, 1]] as const).map(([n, num, den]) => [`count-${n}`, { width: 640, height: 360, num, den, frames: 240, strip: strip(12, 240, 160, 90) }])),
};

const uuid = (n: number) => `00000000-0000-4000-8000-${n.toString(16).padStart(12, '0')}`;
const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
const who = (n: number, name: string, face: Visitor['face'], colour: Visitor['colour']): Visitor => ({ id: uuid(9000 + n), name, face, colour });
const THEO = who(1, 'Theo Park', 'fizz', 'red'), MARA = who(2, 'Mara Lind', 'dawn', 'orange'), KIT = who(3, 'Kit Lindqvist', 'clover', 'green'), SAM = who(4, 'Sam Okafor', 'skip', 'blue');
const LONG = who(5, 'Maximiliana Featherstonehaugh-Wolfeschlegelstein', 'nova', 'pink'), NOUR = who(6, 'نور الهاشمي', 'glint', 'yellow'), ONE = who(7, 'Bo', 'pip', 'green');

type Note = Omit<PageNote, 'mine' | 'done' | 'replies' | 'still'> & { still: string | null; done: boolean; replies: Omit<PageNote['replies'][number], 'mine'>[] };
type Data = { title: string; by: string; password: string | null; videos: PageVideo[]; making: PageVideo | null; coming: boolean; notes: Note[]; comments: boolean; download: boolean; visitors: Record<string, Visitor>; gone: boolean };

const ring = (cx: number, cy: number, rx: number, ry: number): [number, number][] =>
  Array.from({ length: 34 }, (_, i) => { const a = -2.2 + i * 0.2, d = 1 + i * 0.003; return [cx + Math.cos(a) * rx * d, cy + Math.sin(a) * ry * d]; });
let count = 100;
const video = (number: number, film: string, minutes: number): PageVideo => {
  const { num, den, strip, ...size } = FILMS[film]!;
  return { id: uuid(number), number, at: ago(minutes), ...size, frameRate: { num, den }, audio: true, src: `/films/${film}.mp4?v=${number}`, poster: `/films/${film}.jpg`, strip: { ...strip, src: `/films/${film}-strip.jpg` }, answers: [] };
};
const note = (videoId: string, by: Visitor, frame: number | null, text: string, more: Partial<Note> = {}): Note =>
  ({ id: uuid(count++), videoId, by, frame, text, ink: [], at: ago(60 - (count % 50)), editedAt: null, replies: [], done: false, still: null, ...more });

const base = (film: string): Data => ({ title: 'Before the Rain', by: 'Ana Reyes', password: null, videos: [video(1, film, 90)], making: null, coming: false, notes: [], comments: true, download: false, visitors: {}, gone: false });
const talk = (id: string): Note[] => [
  note(id, THEO, 52, 'Can the title stay up a second longer? It’s gone before I’ve read it.'),
  note(id, MARA, 96, 'The small line under it is hard to read on my phone. Bigger, or lose it.', { ink: [ring(0.5, 0.875, 0.115, 0.045)], replies: [{ id: uuid(count++), by: THEO, text: 'Bigger, please. Legal wants it there.', at: ago(20) }] }),
  note(id, KIT, 214, 'Love the light on the leaves here.'),
  note(id, THEO, 420, 'Could we stay on this shot until the music ends?'),
];
const two = (film: string): Data => {
  const d = base(film), first = video(1, film === 'garden' ? 'garden-v1' : film, 3000), second = { ...video(2, film, 40), answers: [] };
  const old = talk(first.id).map((n, i) => ({ ...n, at: ago(2800 - i), done: i < 3, still: `/films/still-${i}.jpg` }));
  return { ...d, videos: [second, first], notes: [...old, note(second.id, MARA, 88, 'Much better. I can read all of it now.')] };
};
const SCENES: Record<string, (film: string) => Data> = {
  first: base,
  demo: (film) => { const d = base(film); return { ...d, download: true, notes: talk(d.videos[0]!.id) }; },
  two,
  forty: (film) => {
    const d = base(film), id = d.videos[0]!.id, frames = d.videos[0]!.frames, people = [THEO, MARA, KIT, SAM], says = ['Slower here.', 'Is this the final grade? It looks a little green on her skin compared to the shot before.', 'Yes!', 'Can we lose the flower on the left?', 'The cut comes a beat too early for me.', 'Love this one.', 'Could the music dip here so the leaves are heard?'];
    return { ...d, notes: Array.from({ length: 40 }, (_, i) => note(id, people[(i * 7) % 4]!, i === 0 ? null : Math.round((i / 41) * frames), i === 0 ? 'Overall this is close. Mostly pacing from me.' : says[(i * 3) % says.length]!)) };
  },
  long: (film) => {
    const d = base(film), id = d.videos[0]!.id;
    return { ...d, title: 'Before the Rain, the Director’s Extended Cut for the Spring Campaign in Seven Markets (Subtitled)', by: LONG.name, download: true, notes: [
      note(id, LONG, 40, 'https://example.com/a/very/long/address/that/never/ends/and/has/no/spaces/anywhere/in/it?at=all&really=not'),
      note(id, NOUR, 120, 'أحب الضوء هنا، لكن العنوان يختفي بسرعة كبيرة. هل يمكن أن يبقى ثانية أخرى؟'),
      note(id, ONE, 230, 'No'), note(id, THEO, null, 'First thoughts, before the detail.\n\nThe opening is lovely. The middle drags for me from the second portrait on, and I’d rather see the hands than her face again. The end works, but the last title could wait for the music.\n\nHappy to talk it through.'),
    ] };
  },
  answered: (film) => { const d = SCENES.demo!(film); d.videos[0]!.answers = [THEO, MARA, SAM].map((by, i) => ({ by, answer: i === 1 ? 'changes' as const : 'approved' as const, at: ago(9 - i), mine: false })); return d; },
  coming: (film) => ({ ...base(film), videos: [], coming: true }),
  password: (film) => ({ ...SCENES.demo!(film), password: 'rain' }),
  closed: (film) => ({ ...SCENES.demo!(film), comments: false }),
  removed: (film) => { const d = two(film); d.videos[1]!.src = null; return d; },
  gone: (film) => ({ ...base(film), gone: true }),
};

export function standIn(search: URLSearchParams): Net {
  const scene = Object.keys(SCENES).find((s) => search.has(s)) ?? 'demo', film = search.get('film') ?? 'garden';
  const kept = search.has('keep') ? sessionStorage.getItem('stand-in') : null;
  if (!kept) for (const key of Object.keys(localStorage)) if (key.startsWith('link:') || key === 'name') localStorage.removeItem(key);
  const data: Data = kept ? JSON.parse(kept) : SCENES[scene]!(film);
  const lines = new Set<{ says(what: PageSays): void; ends(): void }>();
  const server = {
    data, offline: false, /** How long an answer takes. */ slow: 40,
    /** Refuses the next request that writes, so. */ refuse: null as string | null,
    say(what: PageSays) { for (const line of lines) line.says(what); },
    /** Another video is sent, and is there after `ms`. */
    send(film = 'garden', ms = 0) {
      const number = Math.max(0, ...data.videos.map((v) => v.number)) + 1;
      data.coming = true; this.say({ look: true });
      setTimeout(() => { data.videos = [video(number, film, 0), ...data.videos]; data.coming = false; this.say({ look: true }); }, ms);
    },
    withdraw(number: number) {
      const taken = data.videos.find((v) => v.number === number);
      if (!taken) return;
      data.videos = data.videos.filter((v) => v !== taken); data.notes = data.notes.filter((n) => n.videoId !== taken.id);
      this.say({ withdrawn: taken.id });
    },
    end() { data.gone = true; this.say({ gone: true }); },
    write(by: Visitor, frame: number | null, text: string) { data.notes.push(note(data.videos[0]!.id, by, frame, text, { at: new Date().toISOString() })); this.say({ look: true }); },
    cut() { this.offline = true; for (const line of [...lines]) line.ends(); },
    people: { THEO, MARA, KIT, SAM },
  };
  Object.assign(window, { server });

  const faces: [Visitor['face'], Visitor['colour']][] = [['torch', 'pink'], ['chime', 'yellow'], ['vault', 'blue']];
  const answer = async (path: string, init: RequestInit): Promise<Response> => {
    await new Promise((r) => setTimeout(r, server.slow));
    if (server.offline) throw new TypeError('offline');
    const headers = init.headers as Record<string, string>, method = init.method ?? 'GET', body = init.body ? JSON.parse(String(init.body)) : {};
    const [, , , what = '', id = '', sub = '', subId = ''] = path.split('?')[0]!.split('/');
    const json = (value: unknown, status = 200) => new Response(status === 204 ? null : JSON.stringify(value), { status });
    const no = (code: string, status: number) => json({ error: { code } }, status);
    const token = headers['X-Visitor'] ?? '', me = data.visitors[token] ?? null;
    if (data.gone) return no('gone', 404);
    if (what === 'open') return body.password === data.password ? json({ pass: 'pass' }) : no('wrong_password', 403);
    if (data.password && headers['X-Pass'] !== 'pass') return no('password', 401);
    if (server.refuse && method !== 'GET') { const code = server.refuse; server.refuse = null; return no(code, { closed: 403, full: 409, unknown_visitor: 401, rate_limited: 429 }[code] ?? 400); }
    const shown = (n: Note): PageNote => ({ ...n, mine: n.by.id === me?.id, replies: n.replies.map((r) => ({ ...r, mine: r.by.id === me?.id })) });
    const page = (): Page => ({ title: data.title, by: data.by, videos: data.videos.map((v) => ({ ...v, answers: v.answers.map((a) => ({ ...a, mine: a.by.id === me?.id })) })), coming: data.coming, notes: data.notes.map(shown), comments: data.comments, download: data.download, me });
    if (!what) return json(page());
    if (what === 'report' || what === 'played') return json(null, 204);
    if (what === 'enter') {
      const n = Object.keys(data.visitors).length, [face, colour] = faces[n % faces.length]!, visitor = me ? { ...me, name: body.name } : who(100 + n, body.name, face, colour), key = me ? token : crypto.randomUUID();
      data.visitors[key] = visitor;
      return json({ token: key, me: visitor });
    }
    if (!me) return no('unknown_visitor', 401);
    if (what === 'answer') {
      const v = data.videos.find((v) => v.id === body.videoId);
      if (v) v.answers = [...v.answers.filter((a) => a.by.id !== me.id), ...(body.answer ? [{ by: me, answer: body.answer, at: ago(0), mine: true }] : [])];
      return json(page());
    }
    const at = data.notes.find((n) => n.id === id);
    if (what === 'notes' && method === 'POST' && !id) {
      if (!data.comments) return no('closed', 403);
      const there = data.notes.find((n) => n.id === body.id);
      if (there) return json(shown(there));
      const made: Note = { ...note(body.videoId, me, body.frame, body.text), id: body.id, ink: body.ink, at: ago(0) };
      data.notes.push(made);
      return json(shown(made));
    }
    if (!at) return no('not_found', 404);
    if (sub === 'replies' && method === 'POST') { if (!at.replies.some((r) => r.id === body.id)) at.replies.push({ id: body.id, by: me, text: body.text, at: ago(0) }); return json(shown(at)); }
    if (sub === 'replies') { at.replies = at.replies.filter((r) => r.id !== subId); return json(shown(at)); }
    if (method === 'PATCH') { at.text = body.text; at.editedAt = ago(0); at.done = false; return json(shown(at)); }
    data.notes = data.notes.filter((n) => n !== at);
    return json(null, 204);
  };
  return {
    fetch: (path, init) => answer(path, init).finally(() => sessionStorage.setItem('stand-in', JSON.stringify(data))),
    line() {
      const line = { onopen: null, onmessage: null, onclose: null, close() { lines.delete(ends); } } as unknown as ReturnType<Net['line']>;
      const ends = { says: (what: PageSays) => line.onmessage?.call(line as WebSocket, new MessageEvent('message', { data: JSON.stringify(what) })), ends: () => { lines.delete(ends); line.onclose?.call(line as WebSocket, new CloseEvent('close')); } };
      setTimeout(() => { if (server.offline) return ends.ends(); lines.add(ends); line.onopen?.call(line as WebSocket, new Event('open')); }, 20);
      return line;
    },
  };
}
