/** Seeded collaboration runs. From apps/cloud:
 * COLLAB_SEED=42 COLLAB_STEPS=120 bun test test/collaboration.test.ts
 * COLLAB_KEEP=1,3,7 replays a subset of the numbered commands to reduce a failure.
 * Always uses a fresh in-memory database, even when TEST_DATABASE_URL is set.
 */
import { expect, test } from 'bun:test';
import { decodeLoose, hashObject, sha256Hex } from '@powermove/registry/git';
import { sql } from 'drizzle-orm';
import type { Data } from '../src/db/client';
import { rowsOf } from '../src/db/list';
import { subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { claimGcCandidates, sweepClaimed } from '../src/gc';
import { usage } from '../src/storage';
import { sweepStorage } from '../src/sweep';
import { withQueries } from './db';
import { bytesOf, commitOf, extensionId, lineOf, lock, mediaForm, pushed, source, studio, type Made, type Studio } from './sync-fixture';

type Person = Studio['owner'];
interface Version extends Made { parents: Version[]; clip?: string }
interface Branch { id: string; name: string; tip: Version; removed?: boolean }
interface Mac { who: Person; branch: Branch; seen: Version; drafts: Map<Branch, string[]> }

function history(tips: Version[]) {
  const versions = new Map<string, Version>();
  const pending = [...tips];
  for (const version of pending) {
    if (versions.has(version.commit)) continue;
    versions.set(version.commit, version);
    pending.push(...version.parents);
  }
  return versions;
}

function answer(result: { status: number; body: any }, status = 200) {
  expect([result.status, result.body?.error]).toEqual([status, undefined]);
  return result.body;
}

/** A cold pull. Compare every received object to the graph made on the sending Macs. */
async function pull(who: Person, path: string, branch: Branch) {
  const versions = history([branch.tip]), expected = new Set([...versions.values()].flatMap(v => v.objects.map(o => o.sha)));
  const listed = answer(await who.ask('POST', path + '/objects/list', { want: [branch.tip.commit] }));
  const objects: string[] = listed.objects.map((o: { sha: string }) => o.sha);
  expect(new Set(objects)).toEqual(expected);
  for (let i = 0; i < objects.length; i += 500) {
    const response = await who.request('POST', path + '/objects/fetch', { objects: objects.slice(i, i + 500) });
    expect(response.status).toBe(200);
    const bytes = new Uint8Array(await response.arrayBuffer()), view = new DataView(bytes.buffer);
    for (let at = 0; at < bytes.length;) {
      const sha = Buffer.from(bytes.subarray(at, at + 20)).toString('hex'), size = view.getUint32(at + 20);
      const { type, body } = await decodeLoose(bytes.subarray(at + 24, at + 24 + size), 100_000);
      expect(await hashObject(type, body)).toBe(sha);
      expect(expected.delete(sha)).toBe(true);
      at += 24 + size;
    }
  }
  expect(expected.size).toBe(0);
  const route = branch.id ? '/branches/' + branch.id : '';
  const seen = new Set<string>();
  let before = '';
  do {
    const page = answer(await who.ask('GET', path + route + '/history' + before));
    for (const row of page.commits) { expect(seen.has(row.commit)).toBe(false); seen.add(row.commit); }
    if (page.next) expect(before).not.toBe('?before=' + page.next);
    before = page.next ? '?before=' + page.next : '';
  } while (before);
  expect(seen).toEqual(new Set(versions.keys()));
  const media = [...new Set([...versions.values()].flatMap(v => v.clip ?? []))];
  if (media.length) {
    const files = answer(await who.ask('POST', path + '/downloads', { media })).media;
    expect(files.map((f: { state: string }) => f.state)).toEqual(media.map(() => 'stored'));
    for (const file of files) {
      const response = await who.request('GET', file.url);
      expect(await sha256Hex(new Uint8Array(await response.arrayBuffer()))).toBe(file.sha256);
    }
  }
}

/** Count stored bytes in each bucket independently of the counters. Old versions and holds count too. */
async function storage(data: Data, s: Studio, workspaces: string[], here: string, tips: Version[]) {
  const objects = new Set<string>(), media = new Set<string>();
  const rows = rowsOf<{ workspace: string; key: string; sha: string; pinned: boolean; size: string; kind: string }>(await data.db.execute(sql`
    select workspace_id as workspace, 'objects/' || sha as key, sha, leased_until is null and dropped_at is null as pinned, size, 'object' as kind from workspace_objects
    union all select workspace_id, b.key, m.sha256, leased_until is null and removed_at is null and b.ready, m.size, 'media' from workspace_media m left join media_blobs b using (sha256)
    union all select workspace_id, key, sha, false, size, 'upload' from uploads`));
  for (const workspace of workspaces) {
    let used = 0, uploading = 0;
    for (const row of rows.filter(r => r.workspace === workspace)) {
      if (row.kind === 'upload') { uploading += Number(row.size); continue; }
      const bucket = row.kind === 'object' ? s.env.OBJECTS : s.env.MEDIA;
      const file = await bucket.head(row.key);
      expect(file?.size).toBe(Number(row.size));
      used += file!.size;
      if (workspace === here && row.pinned) (row.kind === 'object' ? objects : media).add(row.sha);
    }
    expect(await usage(data.db, workspace)).toMatchObject({ used: used + uploading, uploading });
  }
  const versions = history(tips);
  const retained = rowsOf<{ sha: string }>(await data.db.execute(sql`select sha from project_commits where project_id = ${s.film}::uuid and retired_at is null`));
  expect(retained.map(row => row.sha).sort()).toEqual([...versions.keys()].sort());
  for (const version of versions.values()) {
    for (const object of version.objects) expect(objects.has(object.sha)).toBe(true);
    if (version.clip) expect(media.has(version.clip)).toBe(true);
  }
}

async function sweep(data: Data, s: Studio, expire: boolean) {
  // Move storage deadlines without expiring the Macs' sign-ins or their plan.
  if (expire) {
    for (const [table, columns] of Object.entries({
      workspace_objects: ['leased_until', 'dropped_at'], workspace_media: ['leased_until', 'removed_at'],
      project_objects: ['leased_until'], project_media: ['leased_until'], project_branches: ['removed_at'],
      uploads: ['expires_at'], objects: ['last_seen_at'], media_blobs: ['last_seen_at'],
    })) for (const column of columns) await data.db.execute(sql.raw(`update ${table} set ${column} = ${column} - interval '31 days' where ${column} is not null`));
  }
  await sweepStorage(data, s.env.MEDIA);
  await sweepClaimed(data, s.env, await claimGcCandidates(data));
}

const actions = [
  'edit', 'edit', 'undo', 'push', 'push', 'push', 'pull', 'pull', 'retry', 'race', 'clip',
  'branch', 'branch', 'switch', 'rename', 'remove', 'restore', 'merge', 'restart', 'move',
  'guest', 'role', 'delete', 'block', 'lapse', 'interrupt', 'sweep', 'expire',
];

async function simulate(data: Data, seed: number, steps: number) {
  const s = await studio(data), { owner, member, guest, stranger, film } = s, path = '/v2/projects/' + film;
  const [team] = await data.db.insert(workspaces).values({ name: 'Second studio' }).returning();
  const other = team!.id;
  await data.db.insert(workspaceMembers).values([{ workspaceId: other, userId: owner.id, role: 'owner' }, { workspaceId: other, userId: stranger.id, role: 'member' }]);
  await data.db.insert(subscriptions).values({ id: 'second', workspaceId: other, userId: owner.id, stripeCustomerId: 'second', stripePriceId: 'price',
    plan: 'aero', status: 'active', currentPeriodStart: new Date(), currentPeriodEnd: new Date(Date.now() + 86400000), stripeUpdatedAt: new Date() });

  const root = { ...await commitOf({ edit: 'first' }), parents: [] };
  answer(await pushed(owner, film, null, root));
  const main: Branch = { id: '', name: 'Main', tip: root };
  let branches = [main], workspace = s.workspace, invited = true, promoted = false, blocked = false;
  const macs: Mac[] = [owner, member, guest, stranger].map(who => ({ who, branch: main, seen: root, drafts: new Map() }));
  const active = () => branches.filter(b => !b.removed);
  const teamMate = () => workspace === s.workspace ? member : stranger;
  const role = (who: Person) => who === owner ? 'owner' : who === teamMate() ? (who === member && promoted ? 'owner' : 'member') : who === guest && invited ? 'guest' : null;
  const route = (b: Branch) => path + (b.id ? '/branches/' + b.id : '');
  const check = async (who: Person) => {
    const result = await who.ask('GET', path + '/refs');
    if (!role(who)) { expect(result.status).toBe(404); return; }
    const refs = answer(result);
    expect([refs.workspaceId, refs.as, refs.project.commit]).toEqual([workspace, role(who), main.tip.commit]);
    expect(refs.branches.map((b: any) => [b.id, b.name, b.commit]).sort()).toEqual(active().slice(1).map(b => [b.id, b.name, b.tip.commit]).sort());
  };
  const glow = extensionId(1), line = await lineOf(source('glow', 'one'));
  const project = await commitOf(lock({ [glow]: { id: 'glow', tree: line.tree } }));
  answer(await pushed(owner, s.other, null, project, { also: line.objects, extensions: [{ id: glow, extensionId: 'glow', from: null, to: line.commit }] }));
  expect((await guest.ask('GET', '/v2/projects/' + s.other + '/refs')).status).toBe(404);

  let state = seed;
  const roll = () => (state = (Math.imul(state, 1664525) + 1013904223) >>> 0) / 2 ** 32;
  const keep = process.env.COLLAB_KEEP?.split(',').map(Number);
  const trace: string[] = [];
  // Draw all four choices even for skipped steps, so reduction preserves the rest of the random sequence.
  for (let n = 1; n <= steps; n++) {
    const action = actions[Math.floor(roll() * actions.length)]!, actor = roll(), choice = roll(), coin = roll() < 0.5;
    if (keep && !keep.includes(n)) continue;
    const pick = <T>(items: T[]) => items[Math.floor(choice * items.length)]!;
    const online = macs.filter(m => role(m.who)), mac = online[Math.floor(actor * online.length)]!, { who } = mac;
    const b = active().includes(mac.branch) ? mac.branch : main;
    const edits = mac.drafts.get(b) ?? [];
    const make = async (parents: Version[], edit: string, clip?: string): Promise<Version> => ({
      ...await commitOf({ edit, ...clip && { 'assets/a.json': JSON.stringify({ kind: 'asset', id: 'a', sha256: clip }) } }, parents.map(p => p.commit)),
      parents, clip,
    });
    const send = async (person: Person, v: Version) => {
      expect(answer(await person.send(film, v.objects)).rejected).toEqual([]);
      const body = { from: v.parents[0]?.commit ?? null, to: v.commit };
      return () => person.ask('POST', route(b) + '/push', body);
    };
    trace.push(`${n} ${action} ${who.name} ${b.name}`);
    try {
      switch (action) {
        case 'edit': edits.push(String(n)); mac.drafts.set(b, edits); break;
        case 'undo': edits.pop(); break;
        case 'switch': mac.branch = pick(active()); mac.seen = mac.branch.tip; break;
        case 'pull':
          await pull(who, path, b);
          mac.branch = b; mac.seen = b.tip;
          break;
        case 'race': {
          const a = await make([b.tip], 'left' + n), right = await make([b.tip], 'right' + n);
          const leftPush = await send(owner, a), rightPush = await send(teamMate(), right);
          const [left, other] = await Promise.all([leftPush(), rightPush()]);
          expect([left.status, other.status].sort()).toEqual([200, 409]);
          b.tip = left.status === 200 ? a : right;
          expect((left.status === 409 ? left : other).body.error.code).toBe('moved');
          break;
        }
        case 'push': case 'merge': case 'retry': case 'clip': {
          const base = action === 'push' && mac.branch === b ? mac.seen : b.tip;
          const parents = [base], source = pick(active());
          if (action === 'merge' && source.tip !== base) parents.push(source.tip);
          const bytes = bytesOf('clip ' + n % 4), clip = action === 'clip' ? await sha256Hex(bytes) : undefined;
          if (clip) expect(answer(await who.ask('POST', path + '/media', await mediaForm([bytes]))).stored).toEqual([clip]);
          const next = await make(parents, who.name + n + '/' + edits.join(','), clip);
          const push = await send(who, next), result = await push();
          if (base !== b.tip) {
            expect(result.status).toBe(409);
            expect(['moved', 'not_forward']).toContain(result.body.error.code);
            break;
          }
          answer(result);
          if (action === 'retry') {
            // The first answer went missing. Someone may have pushed again in the meantime.
            if (coin) {
              const later = await make([next], 'later' + n);
              const advance = await send(who === owner ? teamMate() : owner, later);
              answer(await advance());
              b.tip = later;
            } else b.tip = next;
            expect(answer(await push()).project.commit).toBe(b.tip.commit);
          } else b.tip = next;
          mac.branch = b; mac.seen = b.tip; mac.drafts.delete(b);
          break;
        }
        case 'branch': {
          const id = n.toString(16).padStart(8, '0') + '-0000-4000-8000-000000000000', name = 'Cut ' + n;
          const create = () => who.ask('POST', path + '/branches', { id, name, from: b.tip.commit });
          answer(await create());
          if (coin) answer(await create());
          branches.push({ id, name, tip: b.tip });
          mac.branch = branches.at(-1)!; mac.seen = b.tip;
          break;
        }
        case 'rename': case 'remove': case 'restore': {
          const choices = branches.filter(cut => cut.id && !!cut.removed === (action === 'restore'));
          if (!choices.length) { answer(await owner.ask('PATCH', path, { name: 'Film ' + n })); break; }
          const cut = pick(choices);
          if (action === 'rename') {
            cut.name = 'New ' + n;
            answer(await owner.ask('PATCH', route(cut), { name: cut.name }));
          } else if (action === 'remove') {
            answer(await owner.ask('DELETE', route(cut) + '?commit=' + cut.tip.commit), 204);
            cut.removed = true;
          } else {
            answer(await owner.ask('POST', route(cut) + '/restore', {}));
            cut.removed = false;
          }
          break;
        }
        case 'restart': {
          const from = main.tip.commit, next = await make([], 'restart' + n), to = next.commit;
          const seen = active().slice(1).map(({ id, tip }) => ({ id, commit: tip.commit }));
          await send(owner, next);
          answer(await owner.signed('start_history_again', { projectId: film, from, to, extensions: [], ...seen.length && { branches: seen.map(c => c.id + ' ' + c.commit) } },
            'POST', path + '/restart', { from, to, branches: seen }));
          branches = [main]; main.tip = next;
          break;
        }
        case 'move': {
          const left = teamMate();
          workspace = workspace === s.workspace ? other : s.workspace;
          answer(await owner.ask('POST', path + '/move', { workspaceId: workspace }));
          await check(left); await check(teamMate());
          break;
        }
        case 'guest': {
          if (invited) {
            answer(await (coin ? guest.ask('POST', path + '/leave') : owner.ask('DELETE', path + '/guests/' + guest.id)), 204);
          } else {
            const to = 'guest@example.com';
            const { invite } = answer(await owner.signed('invite', { projectId: film, to, extensions: [] }, 'POST', path + '/invites', { to }), 201);
            answer(await guest.signed('accept_invite', { inviteId: invite.id }, 'POST', '/v2/invites/' + invite.id + '/accept'));
          }
          invited = !invited;
          await check(guest);
          break;
        }
        case 'role': {
          const at = '/v2/workspaces/' + s.workspace + '/members/' + member.id;
          answer(await (promoted ? owner.ask('PATCH', at, { role: 'member' }) :
            owner.signed('make_owner', { workspaceId: s.workspace, userId: member.id }, 'PATCH', at, { role: 'owner' })), 204);
          promoted = !promoted;
          await check(member);
          break;
        }
        case 'delete':
          answer(await owner.ask('DELETE', path), 204);
          expect((await owner.ask('GET', path + '/refs')).status).toBe(404);
          await sweep(data, s, false);
          answer(await owner.ask('POST', path + '/restore'));
          break;
        case 'block': {
          const at = '/v2/workspaces/' + s.workspace + '/blocked/' + glow + '/' + line.tree;
          answer(await (blocked ? owner.signed('unblock_extension', { workspaceId: s.workspace, id: glow, tree: line.tree }, 'DELETE', at) : owner.ask('PUT', at)), 204);
          blocked = !blocked;
          const refs = answer(await member.ask('GET', '/v2/projects/' + s.other + '/refs'));
          expect(refs.blocked.map((v: { tree: string }) => v.tree)).toEqual(blocked ? [line.tree] : []);
          break;
        }
        case 'lapse': {
          const push = await send(who, await make([b.tip], 'late' + n));
          await data.db.execute(sql`update subscriptions set status = 'canceled'`);
          expect((await push()).status).toBe(402);
          await pull(who, path, b);
          await data.db.execute(sql`update subscriptions set status = 'active'`);
          break;
        }
        case 'interrupt': {
          const bytes = bytesOf('pending' + n), sha = await sha256Hex(bytes);
          const start = () => who.ask('POST', path + '/uploads', { kind: 'media', sha, size: bytes.length });
          const upload = answer(await start());
          answer(await who.ask('PUT', path + '/uploads/' + upload.id + '/parts/1', bytes, { 'content-length': String(bytes.length) }), 204);
          expect(answer(await start())).toMatchObject({ id: upload.id, parts: [1] });
          if (coin) answer(await who.ask('POST', path + '/uploads/' + upload.id + '/finish'));
          break;
        }
        case 'sweep': case 'expire':
          await sweep(data, s, action === 'expire');
          if (action === 'expire') branches = active();
          break;
      }
      await check(role(who) ? who : owner);
      await storage(data, s, [s.workspace, other], workspace, branches.map(cut => cut.tip));
    } catch (cause) {
      throw new Error(`COLLAB_SEED=${seed} COLLAB_STEPS=${n}\n${trace.join('\n')}`, { cause });
    }
  }
  for (const { who } of macs) {
    await check(who);
    if (role(who)) for (const branch of active()) await pull(who, path, branch);
  }
  await s.done();
}

const seed = Number(process.env.COLLAB_SEED ?? 42), steps = Number(process.env.COLLAB_STEPS ?? 24);
test(`collaborating Macs keep their history and files (seed ${seed}, ${steps} steps)`, () => withQueries(data => simulate(data, seed, steps)), 90_000);
