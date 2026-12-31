/* Review links: what is sent, what the page shows of it and to whom, and what is refused. */
import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { admins, projectGuests, reviewVisitors } from '../src/db/schema';
import { Admin } from '@powermove/registry/wire';
import { rowsOf } from '../src/db/list';
import { onPanel } from './helpers';
import { endReviewsOf } from '../src/reviews/files';
import { WRITTEN_BYTES } from '../src/reviews/page';
import { at, FILM, jpeg, mp4 } from './reviews-fixture';

test('a link works at once, counts its videos up, and shows each when it is there', at(async (r) => {
  const link = await r.link(), nova = await r.visitor(link, 'Nova');
  expect(link).toMatchObject({ state: 'on', may: 'send', password: false, projectId: null, client: 'Nova', videos: [], notes: { open: 0, all: 0 } });
  expect(link.url).toMatch(/^https:\/\/review\.trypowermove\.com\/[A-Za-z0-9_-]{22}$/);
  expect(await nova.page()).toMatchObject({ title: 'Spring', by: 'Jude', videos: [], coming: false, me: { name: 'Nova' } });
  // Who it is for is the sender's to know.
  expect(JSON.stringify(await (await r.visitor(link)).page())).not.toContain('Nova');

  const v1 = await r.announce(link);
  expect(await nova.page()).toMatchObject({ videos: [], coming: true });
  await r.picture(link, `videos/${v1}/poster`); await r.picture(link, `videos/${v1}/strip`);
  const file = mp4('one'), sent = await r.ready(link, v1, await r.upload(link, file), r.member, { every: 24, columns: 2, count: 2, width: 160, height: 90 });
  expect(sent.body.videos).toMatchObject([{ number: 1, state: 'ready', video: { size: file.length }, strip: { every: 24 }, played: false }]);
  const [shown] = (await nova.page()).videos;
  expect(shown).toMatchObject({ id: v1, number: 1, width: FILM.width, height: FILM.height, frames: FILM.frames, audio: true, strip: { count: 2 } });
  const whole = await nova.play(shown!.src!, null);
  expect(whole.headers.get('content-type')).toBe('video/mp4');
  expect(new Uint8Array(await whole.arrayBuffer())).toEqual(file);
  expect((await nova.play(shown!.poster!, null)).headers.get('content-type')).toBe('image/jpeg');
  expect((await nova.play(shown!.strip!.src, null)).status).toBe(200);

  const v2 = await r.announce(link);
  expect(await nova.page()).toMatchObject({ videos: [{ number: 1 }], coming: true });
  await r.picture(link, `videos/${v2}/poster`);
  await r.ready(link, v2, await r.upload(link, mp4('two')));
  expect(await nova.page()).toMatchObject({ videos: [{ number: 2 }, { number: 1 }], coming: false });
}));

test('asking again after a lost answer makes nothing twice', at(async (r) => {
  const id = crypto.randomUUID(), link = await r.link(r.member, { id }), again = await r.link(r.member, { id });
  expect(again.url).toBe(link.url);
  expect((await r.owner.ask('POST', `/v2/workspaces/${r.workspace}/reviews`, { id, documentId: 'x', comp: 'main', client: 'A', title: 'B' })).body.error.code).toBe('review_exists');
  const video = await r.send(link), sha = await r.upload(link, mp4());
  await r.announce(link, r.member, { id: video });
  expect((await r.ready(link, video, sha)).body.videos).toHaveLength(1);
  const nova = await r.visitor(link, 'Nova'), note = crypto.randomUUID();
  await nova.write(video, 'Once', { id: note }); await nova.write(video, 'Once', { id: note });
  expect((await nova.page()).notes).toHaveLength(1);
}));

test('two videos that finish in the wrong order: the later one stays on top', at(async (r) => {
  const link = await r.link(), v1 = await r.announce(link), v2 = await r.announce(link), nova = await r.visitor(link);
  for (const [video, seed] of [[v2, 'two'], [v1, 'one']] as const) {
    await r.picture(link, `videos/${video}/poster`); await r.ready(link, video, await r.upload(link, mp4(seed)));
    expect((await nova.page()).videos[0]!.id).toBe(v2);
  }
  expect(await nova.page()).toMatchObject({ videos: [{ number: 2 }, { number: 1 }], coming: false });
}));

test('only the video that was announced: H.264 in an MP4 with its index first, of that size, rate and length', at(async (r) => {
  const link = await r.link(), video = await r.announce(link);
  expect((await r.ready(link, video, 'a'.repeat(64))).body.error.code).toBe('not_there');
  await r.picture(link, `videos/${video}/poster`);
  for (const bad of [{ codec: 'hvc1' }, { codec: 'avc3' }, { indexLast: true }, { fragmented: true }, { turned: true }, { uneven: true }, { width: 128 }, { height: 72 }, { frames: 50 }, { rate: 30 }, { audio: false }] as const)
    expect([bad, (await r.ready(link, video, await r.upload(link, mp4('x', bad)))).body.error?.code]).toEqual([bad, 'bad_video']);
  for (const rubbish of [new Uint8Array(500), mp4().slice(0, 300), new TextEncoder().encode('<script>alert(1)</script>'.repeat(20))])
    expect((await r.ready(link, video, await r.upload(link, rubbish))).body.error.code).toBe('bad_video');
  expect((await (await r.visitor(link)).page()).videos).toEqual([]);
  expect((await r.ready(link, video, await r.upload(link, mp4()))).status).toBe(200);
  // A picture is a JPEG and nothing else, and no other video's file becomes this link's.
  expect((await r.picture(link, `videos/${await r.announce(link)}/poster`, r.member, new TextEncoder().encode('<svg onload=alert(1)>'))).status).toBe(400);
}));

test('an upload that was cut off goes on where it stopped', at(async (r) => {
  const link = await r.link(), video = await r.announce(link), bytes = mp4('big', { size: 20 * 1024 * 1024 }), base = `/v2/reviews/${link.id}/uploads`;
  const sha = new Bun.CryptoHasher('sha256').update(bytes).digest('hex'), start = () => r.member.ask('POST', base, { kind: 'review', sha, size: bytes.length });
  const { body: { id, partBytes, partCount } } = await start(), part = (n: number) => { const some = bytes.slice((n - 1) * partBytes, n * partBytes); return r.member.ask('PUT', `${base}/${id}/parts/${n}`, some, { 'content-length': String(some.length) }); };
  expect(partCount).toBe(2);
  await part(1);
  expect((await r.member.ask('POST', `${base}/${id}/finish`)).body.error).toMatchObject({ code: 'parts_missing', parts: [2] });
  expect((await start()).body).toMatchObject({ state: 'open', id, parts: [1] });
  // Nobody goes on with another's, and no project takes one.
  expect((await r.owner.ask('POST', `${base}/${id}/finish`)).status).toBe(404);
  expect((await r.owner.ask('POST', `/v2/projects/${r.film}/uploads`, { kind: 'review', sha, size: bytes.length })).status).toBe(400);
  expect((await r.member.ask('POST', base, { kind: 'media', sha, size: bytes.length })).status).toBe(400);
  await part(2);
  expect((await r.member.ask('POST', `${base}/${id}/finish`)).body).toEqual({ state: 'stored' });
  await r.picture(link, `videos/${video}/poster`);
  expect((await r.ready(link, video, sha)).status).toBe(200);
}));

test('every id of another link is nothing here', at(async (r, data) => {
  const [a, b] = [await r.link(r.member, { title: 'A' }), await r.link(r.member, { title: 'B' })], va = await r.send(a, mp4('a')), vb = await r.send(b, mp4('b'));
  const ada = await r.visitor(a, 'Ada'), bo = await r.visitor(b, 'Bo'), theirs = await bo.write(vb, 'For B'), mine = await ada.write(va, 'For A');
  const answered = (await bo.ask('POST', `/notes/${theirs.id}/replies`, { id: crypto.randomUUID(), text: 'More' })).body, reply = answered.replies[0].id;
  await r.picture(b, `notes/${theirs.id}/still`);
  const page = await bo.page(), files = [page.videos[0]!.src!, page.videos[0]!.poster!, page.notes[0]!.still!].map((address) => address.split('/').at(-1)!);
  expect(files.every(Boolean)).toBe(true);
  // Its files, notes, replies and videos, with the token of this link and of that.
  for (const token of [ada.keeps['X-Visitor']!, bo.keeps['X-Visitor']!]) {
    ada.keeps['X-Visitor'] = token;
    const refused = [
      ...await Promise.all(files.map(async (id) => (await ada.bare('GET', `/file/${id}`)).status)), (await ada.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: vb, frame: 0, text: 'x' })).status, (await ada.ask('PATCH', `/notes/${theirs.id}`, { text: 'x' })).status, (await ada.ask('DELETE', `/notes/${theirs.id}`)).status,
      (await ada.ask('POST', `/notes/${theirs.id}/replies`, { id: crypto.randomUUID(), text: 'x' })).status, (await ada.ask('DELETE', `/notes/${theirs.id}/replies/${reply}`)).status, (await ada.ask('PUT', '/answer', { videoId: vb, answer: 'approved' })).status,
    ];
    expect(refused.every((status) => [401, 403, 404].includes(status))).toBe(true);
  }
  // Who someone is at one link says nothing at another.
  expect((await ada.page()).me).toBeNull();
  await ada.ask('POST', '/played', { videoId: vb });
  const now = (await r.member.ask('GET', `/v2/reviews/${b.id}`)).body;
  expect(now.videos[0]).toMatchObject({ played: false, answers: [] });
  expect(await r.notes(b)).toMatchObject([{ id: theirs.id, text: 'For B', replies: [{ text: 'More' }] }]);
  // Nor does the app's side mix them up.
  expect((await r.member.ask('POST', `/v2/reviews/${a.id}/notes/${theirs.id}/state`, { state: 'done' })).status).toBe(404);
  expect((await r.member.ask('GET', `/v2/reviews/${a.id}/notes/${theirs.id}/still`)).status).toBe(404);
  expect((await r.member.ask('POST', `/v2/reviews/${a.id}/videos/${vb}/withdraw`)).status).toBe(404);
  expect((await r.member.ask('POST', `/v2/reviews/${a.id}/videos`, { id: crypto.randomUUID(), width: 64, height: 36, frameRate: { num: 24, den: 1 }, frames: 1, audio: false, commit: null, comp: 'main', range: { start: 0, end: 1 }, done: [theirs.id] })).body.error.code).toBe('not_done');
  // The same id written at both is two notes.
  const twin = await r.visitor(b, 'Twin');
  await twin.write(vb, 'Same id', { id: mine.id });
  expect((await r.notes(a)).find(({ id }) => id === mine.id)!.text).toBe('For A');
  expect(rowsOf(await data.db.execute(sql`select 1 from review_notes where id = ${mine.id}::uuid`))).toHaveLength(2);
}));

test('off, over, ended or never made: one answer, and nothing of it from the next request on', at(async (r) => {
  const never = await r.visitor('A'.repeat(22)), none = await never.ask('GET', '');
  expect(none).toEqual({ status: 404, body: { error: { code: 'gone' } } });
  const page = async (secret: string) => { const answer = await r.visit(`/${secret}`), headers: string[][] = []; answer.headers.forEach((value, name) => headers.push([name, value])); return { status: answer.status, headers, text: await answer.text() }; }, nothing = await page('A'.repeat(22));
  const change = (id: string, body: object) => r.member.ask('PATCH', `/v2/reviews/${id}`, body);
  for (const [end, back] of [
    [(id: string) => change(id, { on: false }), (id: string) => change(id, { on: true })],
    [(id: string) => change(id, { endsAt: new Date(Date.now() - 1000).toISOString() }), (id: string) => change(id, { endsAt: null })],
    [(id: string) => r.member.ask('DELETE', `/v2/reviews/${id}`), null],
  ] as const) {
    const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), { src, poster } = (await nova.page()).videos[0]!;
    await nova.write(video);
    expect((await nova.play(src!)).status).toBe(206);
    await end(link.id);
    // The range that a player would ask for next, by an address it has had for a while.
    for (const address of [src!, poster!, `${src}?save`]) expect((await nova.play(address, 'bytes=2-3')).status).toBe(404);
    for (const [method, path, body] of [['GET', ''], ['POST', '/enter', { name: 'x' }], ['POST', '/open', { password: 'x' }], ['POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: 0, text: 'x' }], ['PUT', '/answer', { videoId: video, answer: 'approved' }], ['POST', '/played', { videoId: video }], ['POST', '/report', { reason: 'x' }]] as const)
      expect([path, await nova.ask(method, path, body)]).toEqual([path, none]);
    expect(await page(nova.secret)).toEqual(nothing);
    if (!back) { expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).status).toBe(404); continue; }
    // Back again, with everything it had, for whoever was there.
    await back(link.id);
    expect(await nova.page()).toMatchObject({ me: { name: 'Nova' }, notes: [{ mine: true }] });
    expect((await nova.play(src!)).status).toBe(206);
  }
}));

test('a link ends by its date without anyone touching it, and its watchers hear', at(async (r) => {
  const link = await r.link(r.member, { endsAt: new Date(Date.now() + 60_000).toISOString() });
  await r.send(link);
  const nova = await r.visitor(link, 'Nova'), { src } = (await nova.page()).videos[0]!, line = await nova.watch();
  expect((await nova.play(src!)).status).toBe(206);
  await r.later(61_000);
  expect(line.heard()).toEqual([{ gone: true }]);
  expect(line.closed).toBe(4404);
  expect((await nova.play(src!)).status).toBe(404);
  expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).body.state).toBe('ended');
}));

test('a video taken back takes its address, picture and notes with it, and those who watch are told', at(async (r) => {
  const link = await r.link(), v1 = await r.send(link, mp4('one')), v2 = await r.send(link, mp4('two')), nova = await r.visitor(link, 'Nova'), note = await nova.write(v2, 'On the second');
  await nova.write(v1, 'On the first');
  await r.picture(link, `notes/${note.id}/still`);
  const page = await nova.page(), gone = [page.videos[0]!.src!, page.videos[0]!.poster!, page.notes.find(({ id }) => id === note.id)!.still!], line = await nova.watch();
  for (const address of gone) expect((await nova.play(address)).status).toBe(206);
  expect((await r.post(link, `videos/${v2}/withdraw`)).body.videos.map(({ state }: { state: string }) => state)).toEqual(['withdrawn', 'ready']);
  for (const address of gone) expect((await nova.play(address)).status).toBe(404);
  expect(line.heard()).toEqual([{ withdrawn: v2 }, { look: true }]);
  expect(await nova.page()).toMatchObject({ videos: [{ id: v1 }], notes: [{ text: 'On the first' }] });
  // Nor can anything be done to it any more, by its writer either.
  expect((await nova.ask('PATCH', `/notes/${note.id}`, { text: 'x' })).status).toBe(403);
  expect((await nova.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: v2, frame: 0, text: 'x' })).body.error.code).toBe('closed');
  expect(await r.notes(link)).toMatchObject([{ text: 'On the first' }]);
  expect((await r.ready(link, v2, await r.upload(link, mp4('two')))).body.error.code).toBe('not_making');
  // The next one has a number of its own.
  await r.send(link, mp4('three'));
  expect((await nova.page()).videos.map(({ number }) => number)).toEqual([3, 1]);
}));

test('a video taken back while it goes up is stopped', at(async (r, data) => {
  const link = await r.link(), video = await r.announce(link), bytes = mp4(), base = `/v2/reviews/${link.id}/uploads`;
  await r.picture(link, `videos/${video}/poster`);
  const { body: { id } } = await r.member.ask('POST', base, { kind: 'review', sha: new Bun.CryptoHasher('sha256').update(bytes).digest('hex'), size: bytes.length });
  await r.post(link, `videos/${video}/withdraw`);
  expect((await r.member.ask('PUT', `${base}/${id}/parts/1`, bytes, { 'content-length': String(bytes.length) })).status).toBe(404);
  expect(r.files.uploads.size).toBe(0);
  expect(rowsOf(await data.db.execute(sql`select 1 from uploads`))).toHaveLength(0);
  expect(await (await r.visitor(link)).page()).toMatchObject({ videos: [], coming: false });
}));

test('removing a video frees its bytes; its notes keep their pictures', at(async (r) => {
  const link = await r.link(), v1 = await r.send(link, mp4('one')), nova = await r.visitor(link, 'Nova'), note = await nova.write(v1);
  await r.picture(link, `notes/${note.id}/still`);
  await r.send(link, mp4('two'));
  const { src } = (await nova.page()).videos[1]!, used = async () => (await r.owner.ask('GET', `/v2/workspaces/${r.workspace}/storage`)).body.used, before = await used();
  const answer = await r.post(link, `videos/${v1}/remove`);
  expect(answer.body.videos[1]).toMatchObject({ number: 1, state: 'removed', video: null });
  expect(before - await used()).toBe(mp4('one').length);
  expect((await nova.play(src!)).status).toBe(404);
  const page = await nova.page();
  expect(page.videos[1]).toMatchObject({ number: 1, src: null, strip: null });
  expect((await nova.play(page.videos[1]!.poster!, null)).status).toBe(200);
  expect((await nova.play(page.notes[0]!.still!, null)).status).toBe(200);
}));

test('done is said to the client with the next video, and a changed note is open again', at(async (r) => {
  const link = await r.link(), v1 = await r.send(link, mp4('one')), nova = await r.visitor(link, 'Nova'), first = await nova.write(v1, 'One'), second = await nova.write(v1, 'Two'), line = await nova.watch();
  const see = (id: string, state: string) => r.member.ask('POST', `/v2/reviews/${link.id}/notes/${id}/state`, { state, commit: 'a'.repeat(40) });
  expect((await see(first.id, 'done')).body).toMatchObject({ state: 'done', seenTo: { by: { name: 'Jude' }, commit: 'a'.repeat(40) } });
  await see(second.id, 'dismissed');
  const states = async () => (await nova.page()).notes.map(({ done }) => done);
  // Not yet, and never what became of the other.
  expect(await states()).toEqual([false, false]);
  expect(JSON.stringify(await nova.page())).not.toMatch(/dismissed|seenTo/);
  const v2 = await r.announce(link, r.member, { done: [first.id] });
  expect(await states()).toEqual([false, false]);
  await r.picture(link, `videos/${v2}/poster`); await r.ready(link, v2, await r.upload(link, mp4('two')));
  expect(await states()).toEqual([true, false]);
  expect(line.heard().every((said: object) => 'look' in said)).toBe(true);
  // The video that said so taken back, nobody was told.
  expect((await nova.ask('PATCH', `/notes/${first.id}`, { text: 'One, but shorter' })).body).toMatchObject({ text: 'One, but shorter', done: false });
  expect((await r.notes(link))[0]).toMatchObject({ state: 'open', seenTo: null });
  expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).body).toMatchObject({ notes: { open: 1, all: 2 }, videos: [{ done: [] }, {}] });
}));

test('a password: nothing without it, few guesses, and a new one shuts everyone out who was in', at(async (r) => {
  const link = await r.link(r.member, { password: 'open sesame' });
  await r.send(link);
  const nova = await r.visitor(link);
  expect(await nova.ask('GET', '')).toEqual({ status: 401, body: { error: { code: 'password' } } });
  expect((await nova.ask('POST', '/enter', { name: 'x' })).status).toBe(401);
  expect(await nova.open('Open Sesame')).toEqual({ status: 403, body: { error: { code: 'wrong_password' } } });
  // The preview in a messenger says neither its name nor what it looks like.
  const html = await (await r.visit(`/${nova.secret}`)).text();
  expect(html).toContain('og:title" content="Review"'); expect(html).not.toMatch(/Spring|og:image|Jude/);
  await nova.open('open sesame'); await nova.enter('Nova');
  const { src } = (await nova.page()).videos[0]!, line = await nova.watch();
  expect((await nova.play(src!)).status).toBe(206);
  expect((await nova.play(src!.split('?')[0]!)).status).toBe(401);

  for (const password of ['another one', 'another one']) {
    const before = src;
    await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { password });
    expect((await nova.play(before!)).status).toBe(401);
    expect((await nova.ask('GET', '')).status).toBe(401);
  }
  expect(line.closed).toBe(4401);
  await nova.open('another one');
  expect(await nova.page()).toMatchObject({ me: { name: 'Nova' } });
  // The same again counts as new too, and without one it is open to all.
  await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { password: null });
  expect((await (await r.visitor(link)).page()).videos).toHaveLength(1);
  await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { password: 'last' });
  const guess = await r.visitor(link, undefined, '198.51.100.7'), answers = [];
  for (let i = 0; i < 11; i++) answers.push((await guess.open(`guess ${i}`)).status);
  expect(answers).toEqual([...Array(10).fill(403), 429]);
  expect((await (await r.visitor(link, undefined, '198.51.100.8')).open('last')).status).toBe(200);
  expect(JSON.stringify((await r.member.ask('GET', `/v2/reviews/${link.id}`)).body)).not.toContain('last"');
}));

test('a visitor who isn’t there any more can write nothing, and reads as nobody', at(async (r, data) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), note = await nova.write(video);
  await data.db.delete(reviewVisitors).where(eq(reviewVisitors.reviewId, link.id));
  expect((await nova.page()).me).toBeNull();
  for (const [method, path, body] of [['POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: 0, text: 'x' }], ['PATCH', `/notes/${note.id}`, { text: 'x' }], ['DELETE', `/notes/${note.id}`], ['PUT', '/answer', { videoId: video, answer: 'approved' }]] as const)
    expect(await nova.ask(method, path, body)).toEqual({ status: 401, body: { error: { code: 'unknown_visitor' } } });
  // The page asks for a name again, and gets a token of its own.
  const old = nova.keeps['X-Visitor'];
  expect((await nova.enter('Nova')).body.token).not.toBe(old);
}));

test('what visitors type is text, and theirs alone to change', at(async (r) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'No\u202eva'), theo = await r.visitor(link, 'Theo');
  expect((await nova.page()).me!.name).toBe('Nova');
  const note = await nova.write(video, '  <b>Hi</b>\u200b\u202e\u0007\n\nthere\u0000 ', { ink: [[[0, 0], [1, 1]]] });
  expect(note.text).toBe('<b>Hi</b>\n\nthere');
  expect((await nova.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: 0, text: '\u200b\u2060' })).status).toBe(400);
  expect((await nova.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: FILM.frames, text: 'past the end' })).status).toBe(400);
  expect((await nova.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: 0, text: 'x', ink: [[[2, 0]]] })).status).toBe(400);
  expect((await nova.ask('POST', '/notes', { id: note.id, videoId: video, frame: 0, text: 'x', by: 'Theo' })).status).toBe(400);
  for (const [method, path, body] of [['PATCH', `/notes/${note.id}`, { text: 'x' }], ['DELETE', `/notes/${note.id}`]] as const) expect((await theo.ask(method, path, body)).status).toBe(404);
  expect((await theo.ask('POST', '/notes', { id: note.id, videoId: video, frame: 0, text: 'x' })).status).toBe(400);
  const { body: answered } = await theo.ask('POST', `/notes/${note.id}/replies`, { id: crypto.randomUUID(), text: 'Agreed' });
  expect(answered.replies).toMatchObject([{ text: 'Agreed', mine: true, by: { name: 'Theo' } }]);
  expect((await nova.ask('DELETE', `/notes/${note.id}/replies/${answered.replies[0].id}`)).status).toBe(404);
  expect((await theo.ask('DELETE', `/notes/${note.id}/replies/${answered.replies[0].id}`)).body.replies).toEqual([]);
  // Closed for new ones; one's own can still go.
  await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { comments: false });
  expect((await nova.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: 0, text: 'x' })).body.error.code).toBe('closed');
  expect((await nova.ask('DELETE', `/notes/${note.id}`)).status).toBe(204);
}));

test('who reads a link, and who sends to it: its maker, or everyone in a shared project', at(async (r, data) => {
  const own = await r.link(r.member), shared = await r.link(r.member, { projectId: r.film, documentId: 'film' });
  const may = async (who: typeof r.owner, id: string) => { const { status, body } = await who.ask('GET', `/v2/reviews/${id}`); return status === 200 ? body.may : status; };
  expect(await Promise.all([r.member, r.owner, r.guest, r.stranger].map((who) => may(who, own.id)))).toEqual(['send', 404, 404, 404]);
  expect(await Promise.all([r.member, r.owner, r.guest, r.stranger].map((who) => may(who, shared.id)))).toEqual(['send', 'send', 'read', 404]);
  expect((await r.guest.ask('GET', `/v2/reviews/${shared.id}`)).body.url).toBeNull();
  // Knowing the document is no key: a list has only what one reads.
  const listed = async (who: typeof r.owner, documentId: string) => (await who.ask('GET', `/v2/reviews?documentId=${documentId}`)).body.items.length;
  expect(await Promise.all([r.member, r.owner, r.guest, r.stranger].flatMap((who) => [listed(who, 'own-film'), listed(who, 'film')]))).toEqual([1, 1, 0, 1, 0, 1, 0, 0]);
  const video = await r.send(shared, mp4(), r.owner), nova = await r.visitor(shared, 'Nova'), note = await nova.write(video);
  for (const [method, path, body] of [['PATCH', '', { on: false }], ['DELETE', ''], ['POST', `/notes/${note.id}/state`, { state: 'done' }], ['DELETE', `/notes/${note.id}`], ['POST', `/videos/${video}/withdraw`], ['POST', '/uploads', { kind: 'review', sha: 'a'.repeat(64), size: 5 }]] as const) {
    expect([path, (await r.guest.ask(method, `/v2/reviews/${shared.id}${path}`, body)).body.error.code]).toEqual([path, 'not_yours']);
    expect((await r.stranger.ask(method, `/v2/reviews/${shared.id}${path}`, body)).status).toBe(404);
    expect((await r.owner.ask(method, `/v2/reviews/${own.id}${path}`, body)).status).toBe(method === 'DELETE' && path === '' ? 204 : 404);
    if (method === 'DELETE' && path === '') Object.assign(own, await r.link(r.member));
  }
  expect((await r.notes(shared, r.guest))).toHaveLength(1);
  expect((await r.guest.ask('POST', `/v2/workspaces/${r.workspace}/reviews`, { id: crypto.randomUUID(), documentId: 'film', projectId: r.film, comp: 'main', client: 'x', title: 'y' })).status).toBe(403);
  // An owner sees that the others' are there and what they weigh, and nothing that opens one.
  const { body: rows } = await r.owner.ask('GET', `/v2/workspaces/${r.workspace}/reviews`), row = rows.items.find(({ id }: { id: string }) => id === own.id);
  expect(row).toMatchObject({ mine: false, videos: 0, bytes: 0, client: 'Nova' }); expect(row).not.toHaveProperty('url');
  expect(rows.items.find(({ id }: { id: string }) => id === shared.id)).toMatchObject({ projectName: 'film', videos: 1, bytes: mp4().length + jpeg().length });
  expect((await r.guest.ask('GET', `/v2/workspaces/${r.workspace}/reviews`)).status).toBe(404);
  // Out of the project, out of its links.
  await data.db.delete(projectGuests).where(eq(projectGuests.userId, r.guest.id));
  expect(await may(r.guest, shared.id)).toBe(404);
}));

test('a link made before its project was shared goes along with it only if its maker says so, and then no longer ends with them', at(async (r, data) => {
  const link = await r.link(), other = await r.link(r.member, { documentId: 'another-film' }), theirs = await r.link(r.owner);
  const nova = await r.visitor(link, 'Nova'), video = await r.send(link);
  await nova.write(video);
  expect((await r.owner.ask('GET', `/v2/reviews/${link.id}`)).status).toBe(404);
  const share = (who: typeof r.owner, more = {}) => who.ask('POST', '/v2/projects', { workspaceId: r.workspace, documentId: 'own-film', name: 'Own film', ...more });
  expect((await share(r.member)).status).toBe(201);
  expect((await r.owner.ask('GET', `/v2/reviews/${link.id}`)).status).toBe(404);
  const shared = await share(r.member, { reviews: true });
  expect((await r.owner.ask('GET', `/v2/reviews/${link.id}`)).body).toMatchObject({ projectId: shared.body.id, may: 'send', notes: { all: 1 } });
  // Only their own, and only of that project.
  expect((await r.owner.ask('GET', `/v2/reviews/${other.id}`)).status).toBe(404);
  expect((await r.member.ask('GET', `/v2/reviews/${theirs.id}`)).status).toBe(404);
  // Whoever has the same project and shares it later brings theirs.
  expect((await share(r.owner, { reviews: true })).status).toBe(200);
  expect((await r.member.ask('GET', `/v2/reviews/${theirs.id}`)).body.projectId).toBe(shared.body.id);
  await data.tx((tx) => endReviewsOf(tx, r.member.id, r.workspace));
  expect((await nova.page()).notes).toHaveLength(1);
}));

test('the app’s own viewer plays a video by a link that is good for a while, and for its reader alone', at(async (r) => {
  const link = await r.link(), video = await r.send(link), { body: { url } } = await r.member.ask('GET', `/v2/reviews/${link.id}/videos/${video}/file`), bytes = mp4();
  const range = await r.app.request(url, { headers: { Range: 'bytes=4-7' } }, r.env);
  expect([range.status, range.headers.get('content-range'), await range.text()]).toEqual([206, `bytes 4-7/${bytes.length}`, 'ftyp']);
  expect((await r.app.request(url.slice(0, -3) + 'AAA', {}, r.env)).status).toBe(404);
  await r.later(2 * 3_600_000);
  expect((await r.app.request(url, {}, r.env)).status).toBe(404);
  const { body: { url: again } } = await r.member.ask('GET', `/v2/reviews/${link.id}/videos/${video}/file`);
  await r.post(link, `videos/${video}/withdraw`);
  expect((await r.app.request(again, {}, r.env)).status).toBe(404);
  // Its link is there without one, and is listed as such.
  expect((await r.owner.ask('GET', `/v2/workspaces/${r.workspace}/reviews`)).body.items).toMatchObject([{ id: link.id, state: 'on', videos: 0, sentAt: null }]);
}));

test('nothing new is taken past the limits, and too much from one address is refused', at(async (r, data) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), note = await nova.write(video);
  await data.db.execute(sql`insert into review_replies (review_id, id, note_id, visitor_id, text) select ${link.id}::uuid, gen_random_uuid(), ${note.id}::uuid, (select id from review_visitors limit 1), 'x' from generate_series(1, 4999)`);
  expect((await nova.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: 0, text: 'x' })).body.error.code).toBe('full');
  const statuses = [];
  for (let i = 0; i < 6; i++) statuses.push((await nova.ask('POST', '/report', { reason: 'Not mine' })).status);
  expect(statuses).toEqual([204, 204, 204, 204, 204, 429]);
}));

test('a report reaches the admins; suspended, a link is shut for everyone and stays whole until that is lifted', at(async (r, data) => {
  await data.db.insert(admins).values({ userId: r.stranger.id });
  await onPanel(data, r.stranger.id);
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), { src } = (await nova.page()).videos[0]!, line = await nova.watch();
  await nova.ask('POST', '/report', { reason: 'Not\u202e theirs' });
  const reports = async () => Admin.WorkspaceReports.Res.parse((await r.stranger.ask('GET', '/v1/admin/workspace-reports')).body).items;
  expect(await reports()).toMatchObject([{ reason: 'Not theirs', reporter: null, project: null, workspace: { name: 'Studio' }, review: { id: link.id, title: 'Spring', suspended: false } }]);
  const suspend = (who: typeof r.owner, suspended: boolean) => who.ask('POST', `/v1/admin/reviews/${link.id}/suspension`, { suspended, reason: 'Abuse' });
  expect((await suspend(r.owner, true)).status).toBe(403);
  expect((await suspend(r.stranger, true)).status).toBe(204);
  expect([(await nova.play(src!)).status, await nova.ask('GET', ''), line.closed]).toEqual([404, { status: 404, body: { error: { code: 'gone' } } }, 4404]);
  // Its sender sees why it doesn't open, and can neither change it nor make it go away.
  expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).body.state).toBe('suspended');
  for (const answer of [await r.member.ask('PATCH', `/v2/reviews/${link.id}`, { on: true }), await r.post(link, `videos/${video}/withdraw`), await r.member.ask('DELETE', `/v2/reviews/${link.id}`), await r.owner.ask('DELETE', `/v2/reviews/${link.id}`)]) expect([answer.status, answer.body.error.code]).toEqual([403, 'suspended']);
  expect((await reports())[0]!.review!.suspended).toBe(true);
  await suspend(r.stranger, false);
  expect((await nova.play(src!)).status).toBe(206);
  const { items } = Admin.Log.Res.parse((await r.stranger.ask('GET', '/v1/admin/log')).body);
  expect(items.map(({ action, target }) => [action, target?.kind, target?.label])).toEqual([['unsuspend', 'review', 'Spring'], ['suspend', 'review', 'Spring']]);
  await r.member.ask('DELETE', `/v2/reviews/${link.id}`);
  expect((await reports())[0]!.review).toEqual({ id: null, title: 'Spring', suspended: false });
}));

test('a note that went meanwhile is only that: the link isn’t gone for whoever answers it', at(async (r) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), theo = await r.visitor(link, 'Theo'), note = await nova.write(video);
  await nova.ask('DELETE', `/notes/${note.id}`);
  for (const [method, path, body] of [['POST', `/notes/${note.id}/replies`, { id: crypto.randomUUID(), text: 'Agreed' }], ['PATCH', `/notes/${note.id}`, { text: 'x' }]] as const)
    for (const who of [theo, nova]) expect(await who.ask(method, path, body)).toEqual({ status: 404, body: { error: { code: 'not_found' } } });
  expect((await theo.page()).videos).toHaveLength(1);
}));

test('what is drawn is kept as fine as it is seen, however it was written', at(async (r, data) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova');
  // Postgres writes each of these out with all of its three hundred zeros.
  await nova.write(video, 'x', { ink: Array.from({ length: 10 }, () => Array.from({ length: 400 }, () => [5e-324, 1e-300])) });
  await nova.write(video, 'y', { ink: [[[0.123456789, 1], [0.5, 0]]] });
  const kept = rowsOf<{ text: string; bytes: number }>(await data.db.execute(sql`select text, octet_length(ink::text) as bytes from review_notes order by text`));
  expect(kept[0]!.bytes).toBeLessThan(40_000);
  expect((await nova.page()).notes.find(({ text }) => text === 'y')!.ink).toEqual([[[0.1235, 1], [0.5, 0]]]);
}));

test('a link holds only so much writing, which one request can still read', at(async (r, data) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), note = await nova.write(video, 'Short');
  const fill = (bytes: number) => data.db.execute(sql`insert into review_replies (review_id, id, note_id, visitor_id, text) select ${link.id}::uuid, gen_random_uuid(), ${note.id}::uuid, (select id from review_visitors limit 1), repeat('x', ${bytes}::int)`);
  await fill(WRITTEN_BYTES - 1000);
  const full = { status: 409, body: { error: { code: 'full' } } }, long = '界'.repeat(400);
  expect(await nova.ask('POST', '/notes', { id: crypto.randomUUID(), videoId: video, frame: 0, text: long })).toEqual(full);
  expect(await nova.ask('POST', `/notes/${note.id}/replies`, { id: crypto.randomUUID(), text: long })).toEqual(full);
  expect(await nova.ask('PATCH', `/notes/${note.id}`, { text: long })).toEqual(full);
  // There is room for less, and shorter always goes.
  await nova.write(video, 'Fits');
  await fill(1000);
  expect((await nova.ask('PATCH', `/notes/${note.id}`, { text: 'Less' })).status).toBe(200);
}));

test('one address can’t have everyone told of its answers without end', at(async (r) => {
  const link = await r.link(), video = await r.send(link), nova = await r.visitor(link, 'Nova'), statuses = new Set<number>();
  for (let i = 0; i < 40; i++) statuses.add((await nova.ask('PUT', '/answer', { videoId: video, answer: i % 2 ? 'approved' : 'changes' })).status);
  expect([...statuses]).toEqual([200, 429]);
  expect((await r.member.ask('GET', '/v2/notices')).body.items.filter(({ kind }: { kind: string }) => kind === 'review_round').length).toBeLessThanOrEqual(30);
  expect((await (await r.visitor(link, 'Theo', '192.0.2.9')).ask('PUT', '/answer', { videoId: video, answer: 'approved' })).status).toBe(200);
}));

test('visitors’ reports don’t push out those of people with an account', at(async (r, data) => {
  await data.db.insert(admins).values({ userId: r.stranger.id });
  await onPanel(data, r.stranger.id);
  expect((await r.guest.ask('POST', '/v2/reports', { about: 'project', id: r.film, reason: 'The real one' })).status).toBe(204);
  const links = [await r.link(), await r.link()];
  for (const link of links) await data.db.execute(sql`insert into review_reports (workspace_id, review_id, title, reason, created_at) select ${r.workspace}::uuid, ${link.id}::uuid, 'Spring', 'Noise ' || i, now() + i * interval '1 second' from generate_series(1, 150) i`);
  const { items } = Admin.WorkspaceReports.Res.parse((await r.stranger.ask('GET', '/v1/admin/workspace-reports')).body);
  expect(items.map(({ reason }) => reason)).toContain('The real one');
  for (const { id } of links) expect(items.filter(({ review }) => review?.id === id).map(({ reason }) => reason)).toEqual([150, 149, 148, 147, 146].map((i) => `Noise ${i}`));
}));
