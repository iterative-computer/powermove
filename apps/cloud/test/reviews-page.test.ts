/* The page's own Worker and the object of a link: how videos go out, what a browser is told on each answer, who watches, and
   when a round of notes is over. */
import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { PIECE, rangeOf } from '../../review/src/serve';
import { countedAs } from '../../review/src/index';
import { rowsOf } from '../src/db/list';
import { PER_ADDRESS } from '../src/reviews/link-object';
import { QUIET_MS } from '../src/reviews/round';
import { withQueries } from './db';
import { at, mp4, reviewing, type Reviewing } from './reviews-fixture';

const big = mp4('big', { size: 10 * 1024 * 1024 });

test('ranges: a stretch at a time, as a player asks for them', at(async (r) => {
  const link = await r.link();
  await r.send(link, big);
  const nova = await r.visitor(link), src = (await nova.page()).videos[0]!.src!;
  const ask = async (range: string | null, headers = {}) => { const answer = await nova.play(src, range, headers), body = new Uint8Array(await answer.arrayBuffer()); return { status: answer.status, range: answer.headers.get('content-range'), length: Number(answer.headers.get('content-length')), body }; };
  // Safari asks for two bytes first, and plays nothing if they aren't answered as two.
  expect(await ask('bytes=0-1')).toEqual({ status: 206, range: `bytes 0-1/${big.length}`, length: 2, body: big.slice(0, 2) });
  // However much is asked for, no more than a piece goes out at once; going on from there makes the whole file.
  const pieces = [];
  for (let from = 0; from < big.length;) {
    const { status, range, length, body } = await ask(`bytes=${from}-`);
    expect([status, range, length]).toEqual([206, `bytes ${from}-${from + body.length - 1}/${big.length}`, body.length]);
    expect(body.length).toBeLessThanOrEqual(PIECE);
    pieces.push(body); from += body.length;
  }
  expect(pieces).toHaveLength(3); expect(Buffer.concat(pieces).equals(Buffer.from(big))).toBe(true);
  expect((await ask('bytes=-5')).body).toEqual(big.slice(-5));
  expect(await ask(`bytes=${big.length}-`)).toMatchObject({ status: 416, range: `bytes */${big.length}` });
  // Several at once, or nonsense, is the whole file; so is one of a file that isn't this.
  const etag = (await nova.play(src)).headers.get('etag')!;
  for (const [range, headers] of [['bytes=0-1,5-6', {}], ['bytes=5-2', {}], ['pages=1-2', {}], ['bytes=0-1', { 'If-Range': '"another"' }], [null, {}]] as const) expect(await ask(range, headers)).toMatchObject({ status: 200, range: null, length: big.length });
  expect((await ask('bytes=0-1', { 'If-Range': etag })).status).toBe(206);
  expect((await nova.play(src, null, { 'If-None-Match': etag })).status).toBe(304);
  const head = await r.visit(src, { method: 'HEAD' }), part = await r.visit(src, { method: 'HEAD', headers: { Range: 'bytes=0-9' } });
  expect([head.status, head.headers.get('content-length'), (await head.arrayBuffer()).byteLength]).toEqual([200, String(big.length), 0]);
  expect([part.status, part.headers.get('content-length'), (await part.arrayBuffer()).byteLength]).toEqual([206, '10', 0]);
  expect((await r.visit(src, { method: 'HEAD' }, '192.0.2.9')).status).toBe(200);
  expect((await r.visit(src, { method: 'POST' })).status).toBe(405);
}));

test('a range is read as it is written', () => {
  for (const [range, found] of [['bytes=0-1', { start: 0, end: 1 }], ['bytes=9-', { start: 9, end: 9 }], ['bytes=5-999', { start: 5, end: 9 }], ['bytes=-3', { start: 7, end: 9 }], ['bytes=-99', { start: 0, end: 9 }], ['bytes=-0', 'none'], ['bytes=10-', 'none'], ['bytes=-', null], ['bytes=a-b', null], ['', null], [`bytes=${'9'.repeat(400)}-`, 'none']] as const)
    expect([range, rangeOf(range, null, '"x"', 10)]).toEqual([range, found as never]);
});

test('what is on every answer, and nothing of anyone else', at(async (r) => {
  const link = await r.link(r.member, { title: 'A "film" <script>&' });
  await r.send(link);
  const nova = await r.visitor(link, 'Nova'), page = await r.visit(`/${nova.secret}`), html = await page.text(), { videos: [video] } = await nova.page();
  const csp = page.headers.get('content-security-policy')!;
  for (const part of ["default-src 'none'", "script-src 'self'", "frame-ancestors 'none'", "form-action 'none'", "base-uri 'none'", "connect-src 'self' wss://review.trypowermove.com"]) expect(csp).toContain(part);
  expect(csp).not.toMatch(/https?:|script-src[^;]*unsafe|\*/);
  for (const path of [`/${nova.secret}`, '/page.js', '/nothing', `/api/${nova.secret}`, '/api/x', video!.src!, video!.poster!, '/robots.txt']) {
    const { headers } = await r.visit(path);
    expect([path, headers.get('referrer-policy'), headers.get('x-content-type-options'), headers.get('x-robots-tag'), headers.get('set-cookie'), headers.get('access-control-allow-origin')]).toEqual([path, 'no-referrer', 'nosniff', 'noindex, nofollow, noarchive', null, null]);
  }
  expect((await r.visit(video!.src!)).headers.get('cache-control')).toBe('private, no-store');
  // The preview: its name and picture, whatever was typed as text.
  expect(html).toContain('<meta property="og:title" content="A &quot;film&quot; &lt;script&gt;&amp;">');
  expect(html).toContain(`<meta property="og:image" content="https://review.trypowermove.com${video!.poster}">`);
  expect(html).not.toContain('<script>'); expect(html).toContain('<meta name="robots" content="noindex');
  // Whoever looks at the preview hasn't played anything.
  await r.visit(video!.poster!); await r.visit(video!.src!, { method: 'HEAD' });
  const played = async () => (await r.member.ask('GET', `/v2/reviews/${link.id}`)).body.videos[0].played;
  expect(await played()).toBe(false);
  await nova.ask('POST', '/played', { videoId: video!.id });
  expect(await played()).toBe(true);
  expect((await r.visit(`/api/${nova.secret}/notes`, { method: 'POST', headers: { 'Sec-Fetch-Site': 'cross-site', 'X-Visitor': nova.keeps['X-Visitor']! }, body: '{}' })).status).toBe(403);
  expect(await (await r.visit('/robots.txt')).text()).toMatch(/User-agent: \*\nDisallow: \/\n$/);
}));

test('a file is saved only if whoever sent it allows that', at(async (r) => {
  const link = await r.link(r.member, { title: 'Spring: “cut” 2/3\r\nX: y'.replace('\r\n', ' ') });
  await r.send(link);
  const nova = await r.visitor(link), { src, poster } = (await nova.page()).videos[0]!;
  expect((await nova.play(`${src}?save`, null)).status).toBe(403);
  await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { download: true });
  const saved = await nova.play(`${src}?save`, null);
  expect(saved.headers.get('content-disposition')).toBe(`attachment; filename="video.mp4"; filename*=UTF-8''${encodeURIComponent('Spring- “cut” 2-3 X- y')}.mp4`);
  expect(new Uint8Array(await saved.arrayBuffer())).toEqual(mp4());
  expect((await nova.play(`${poster}?save`, null)).status).toBe(403);
}));

test('a player’s requests wake no database, and what they were told by it is asked again once it changed', () => withQueries(async (data, queries) => {
  const r = await reviewing(data), link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), { src } = (await nova.page()).videos[0]!;
  await nova.play(src!);
  const asked = queries.length;
  for (let i = 0; i < 50; i++) expect((await nova.play(src!, `bytes=${i}-`)).status).toBe(206);
  expect(queries.length).toBe(asked);
  // Dropped and back again it knows as much.
  r.links.evict();
  expect((await nova.play(src!)).status).toBe(206);
  expect(queries.length).toBe(asked);
  await r.post(link, `videos/${video}/withdraw`);
  r.links.evict();
  expect((await nova.play(src!)).status).toBe(404);
  expect(queries.length).toBeGreaterThan(asked);
}));

test('a change that a link’s object can’t be told of isn’t answered as made', at(async (r) => {
  const link = await r.link(), nova = await r.visitor(link, 'Nova');
  await r.send(link);
  const { src } = (await nova.page()).videos[0]!;
  r.links.dead.add(nova.hash);
  expect(await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { on: false })).toEqual({ status: 503, body: { error: { code: 'try_again' } } });
  r.links.dead.clear();
  expect((await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { on: false })).status).toBe(200);
  expect((await nova.play(src!)).status).toBe(404);
}));

test('a change that comes while the object asks the database isn’t missed', at(async (r, data) => {
  const link = await r.link(), nova = await r.visitor(link);
  await r.send(link);
  const { src } = (await nova.page()).videos[0]!, execute = data.db.execute.bind(data.db);
  let once = true;
  // The link is read, then turned off before the answer is there.
  data.db.execute = (async (query: never) => { const found = await execute(query); if (once && JSON.stringify(query).includes('review_files f where')) { once = false; await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { on: false }); } return found; }) as never;
  expect((await nova.play(src!)).status).toBe(404);
  expect(once).toBe(false);
  data.db.execute = execute;
}));

test('those who watch are told to look, however long the object slept', at(async (r) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), theo = await r.visitor(link, 'Theo', '192.0.2.2'), other = await r.visitor(await r.link(), 'Ada');
  const [one, two, elsewhere] = [await nova.watch(), await theo.watch(), await other.watch()];
  r.links.evict();
  await nova.write(video);
  expect([one.heard(), two.heard(), elsewhere.heard()]).toEqual([[{ look: true }], [{ look: true }], []]);
  // A line that broke keeps nobody else from hearing.
  one.broken = true;
  await theo.write(video);
  expect(two.heard()).toEqual([{ look: true }]);
  one.broken = false;
  await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { on: false });
  expect([one.heard(), one.closed, two.closed]).toEqual([[{ gone: true }], 4404, 4404]);
  await expect(nova.watch()).rejects.toThrow('no line');
}));

test('one address can’t take all of a link’s lines', at(async (r) => {
  const link = await r.link(), nova = await r.visitor(link);
  for (let i = 0; i < PER_ADDRESS; i++) await nova.watch();
  await expect(nova.watch()).rejects.toThrow('no line: 429');
  await (await r.visitor(link, undefined, '192.0.2.77')).watch();
  expect([countedAs('2001:db8:1:2:3:4:5:6'), countedAs('2001:db8:1:2::9'), countedAs('::1'), countedAs('192.0.2.1')]).toEqual(['2001:db8:1:2', '2001:db8:1:2', '0:0:0:0', '192.0.2.1']);
}));

test('whoever goes through addresses is stopped', at(async (r) => {
  r.gone.left = 3;
  const statuses = [];
  for (let i = 0; i < 5; i++) statuses.push((await r.visit(`/api/${String(i).repeat(22)}`)).status);
  expect(statuses).toEqual([404, 404, 404, 429, 429]);
}));

test('one address reads all of a link only so often; its films play on', at(async (r) => {
  const link = await r.link(r.member, {}), nova = await r.visitor(link);
  await r.send(link);
  const { src } = (await nova.page()).videos[0]!;
  r.looks.left = 1;
  expect([(await nova.ask('GET', '')).status, (await nova.ask('GET', '')).status, (await nova.ask('GET', '/card')).status, (await nova.play(src!)).status]).toEqual([200, 429, 429, 206]);
  // The page itself opens, and says nothing of the link.
  const page = await r.visit(`/${nova.secret}`);
  expect(page.status).toBe(200); expect(await page.text()).not.toContain('Spring');
  // A name every object has is no file.
  for (const name of ['constructor', '__proto__']) expect((await nova.play(`/api/${nova.secret}/file/${name}`, null)).status).toBe(404);
}));

const rounds = async (r: Reviewing, who = r.member) => (await who.ask('GET', '/v2/notices')).body.items.filter(({ kind }: { kind: string }) => kind === 'review_round').map(({ detail }: { detail: { review: object } }) => detail.review);
test('a round is over after five quiet minutes, and says so once', at(async (r) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova');
  await nova.write(video, 'One');
  await r.later(QUIET_MS - 60_000);
  const second = await nova.write(video, 'Two');
  // The object is gone and comes back; its alarm stays.
  r.links.evict();
  await r.later(QUIET_MS - 60_000);
  expect(await rounds(r)).toEqual([]);
  await r.later(61_000); await r.done();
  expect(await rounds(r)).toEqual([{ id: link.id, documentId: 'own-film', client: 'Nova', title: 'Spring', videoId: video, number: 1, notes: 2, answer: null }]);
  await r.later(QUIET_MS * 3);
  expect(await rounds(r)).toHaveLength(1);
  // A note changed later is a round of its own; one written and taken back is none.
  await nova.ask('PATCH', `/notes/${second.id}`, { text: 'Two, really' });
  await r.later(QUIET_MS + 1000); await r.done();
  expect((await rounds(r)).map(({ notes }: { notes: number }) => notes)).toEqual([1, 2]);
  await nova.ask('DELETE', `/notes/${(await nova.write(video, 'Oh no')).id}`);
  await r.later(QUIET_MS + 1000);
  expect(await rounds(r)).toHaveLength(2);
}));

test('a round over two videos counts what is on the one it tells of', at(async (r) => {
  const link = await r.link(), one = await r.send(link), nova = await r.visitor(link, 'Nova');
  await nova.write(one, 'Lower');
  const two = await r.send(link);
  await nova.write(two, 'Longer'); await nova.write(two, 'Louder');
  await nova.ask('PUT', '/answer', { videoId: two, answer: 'changes' });
  expect(await rounds(r)).toMatchObject([{ number: 2, notes: 2, answer: 'changes' }]);
}));

test('an answer ends a round at once, for everyone who reads the link', at(async (r) => {
  const link = await r.link(r.member, { projectId: r.film, documentId: 'film' }), video = await r.send(link), nova = await r.visitor(link, 'Nova');
  await nova.write(video);
  const answered = await nova.ask('PUT', '/answer', { videoId: video, answer: 'changes' });
  expect(answered.body.videos[0].answers).toMatchObject([{ answer: 'changes', mine: true, by: { name: 'Nova' } }]);
  for (const who of [r.member, r.owner, r.guest]) expect(await rounds(r, who)).toMatchObject([{ notes: 1, answer: 'changes' }]);
  expect(await rounds(r, r.stranger)).toEqual([]);
  await r.later(QUIET_MS * 2);
  expect(await rounds(r)).toHaveLength(1);
  // The same again says nothing; another mind does. Taken back, it is quiet.
  await nova.ask('PUT', '/answer', { videoId: video, answer: 'changes' });
  expect(await rounds(r)).toHaveLength(1);
  await nova.ask('PUT', '/answer', { videoId: video, answer: 'approved' });
  expect((await rounds(r))[0]).toMatchObject({ notes: 0, answer: 'approved' });
  expect((await nova.ask('PUT', '/answer', { videoId: video, answer: null })).body.videos[0].answers).toEqual([]);
  expect(await rounds(r)).toHaveLength(2);
}));

test('the app hears of every change by the live line, and nobody else', at(async (r) => {
  const own = await r.link(), shared = await r.link(r.member, { projectId: r.film, documentId: 'film' }), [mine, all] = [await r.send(own), await r.send(shared)];
  await r.done();
  const people = [r.owner, r.member, r.guest, r.stranger];
  for (const who of people) expect((await who.request('GET', '/v1/live', undefined, { Upgrade: 'websocket' })).status).toBe(101);
  const heard = async () => { await r.done(); return people.map(({ id }) => r.live.of(id).at(-1)!.heard()); }, says = (id: string) => [{ review: id }];
  const nova = await r.visitor(own, 'Nova'), theo = await r.visitor(shared, 'Theo');
  await heard();
  await nova.write(mine);
  expect(await heard()).toEqual([[], says(own.id), [], []]);
  await theo.write(all);
  expect(await heard()).toEqual([says(shared.id), says(shared.id), says(shared.id), []]);
  await r.owner.ask('PATCH', `/v2/reviews/${shared.id}`, { title: 'Another' });
  expect(await heard()).toEqual([says(shared.id), says(shared.id), says(shared.id), []]);
  await theo.ask('POST', '/played', { videoId: all });
  expect((await heard())[1]).toEqual(says(shared.id));
  // Neither reading nor what was refused is a change.
  await theo.page(); await r.member.ask('GET', `/v2/reviews/${shared.id}`); await r.guest.ask('PATCH', `/v2/reviews/${shared.id}`, { title: 'x' }); await theo.ask('POST', '/played', { videoId: all });
  expect(await heard()).toEqual([[], [], [], []]);
  // A round ends by the object's own clock, and is heard as a notice: the member reads both links.
  await r.later(QUIET_MS + 1000);
  expect(await heard()).toEqual([[{ you: true }], [{ you: true }, { you: true }], [{ you: true }], []]);
}));

test('nothing a visitor gets says who else is behind the link', at(async (r, data) => {
  const link = await r.link(r.member, { client: 'Secret client', projectId: r.film, documentId: 'film' }), video = await r.send(link), nova = await r.visitor(link, 'Nova');
  await nova.write(video);
  const page = JSON.stringify(await nova.page()), stored = JSON.stringify(rowsOf(await data.db.execute(sql`select * from reviews, review_visitors`)));
  for (const secret of ['Secret client', '@example.com', r.member.id, r.workspace, r.film, link.id, 'film']) expect(page).not.toContain(secret);
  // Neither the link's secret nor a visitor's token is kept as it is.
  expect(stored).not.toContain(nova.secret); expect(stored).not.toContain(nova.keeps['X-Visitor']!);
}));

test('nothing the cloud logs of a request lets anyone in, and the page\'s files are asked about every time', at(async (r) => {
  const link = await r.link(r.member, { password: 'open sesame' }), nova = await r.visitor(link);
  await r.send(link);
  await nova.open('open sesame'); await nova.enter('Nova');
  const [video] = (await nova.page()).videos, note = await nova.write(video!.id);
  expect((await nova.ask('PATCH', `/notes/${note.id}`, { text: 'Shorter' })).status).toBe(200);
  expect((await nova.play(video!.src!)).status).toBe(206);
  await r.visit(`/${nova.secret}`);
  expect(r.asked.length).toBeGreaterThan(6);
  for (const { url, headers } of r.asked) for (const key of [nova.secret, nova.keeps['X-Pass']!, nova.keeps['X-Visitor']!]) expect(`${url}\n${headers}`).not.toContain(key);
  // A build replaces its files under the same names, so an old copy must not be used unasked, nor a miss kept.
  expect((await r.visit('/page.js')).headers.get('Cache-Control')).toBe('public, no-cache');
  expect((await r.visit('/nothing.js')).headers.get('Cache-Control')).toBe('no-store');
}));
