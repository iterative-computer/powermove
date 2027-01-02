/* The runner that migrates under traffic (scripts/lib/migrate.ts). It needs a real Postgres (TEST_DATABASE_URL, as in the README). */
import { afterAll, beforeAll, beforeEach, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { Client } from 'pg';
import { migrate, pieces, type Progress } from '../scripts/lib/migrate';

const url = process.env.TEST_DATABASE_URL, real = test.skipIf(!url), name = `migrate_${process.pid}`;
const own = url && Object.assign(new URL(url), { pathname: `/${name}` }).toString();
let folder: string, admin: Client, db: Client;

beforeAll(async () => { if (url) { admin = new Client({ connectionString: url }); await admin.connect(); } });
afterAll(async () => { if (url) { await db?.end(); await admin.query(`drop database if exists ${name} with (force)`); await admin.end(); } });
beforeEach(async () => {
  folder = mkdtempSync(join(tmpdir(), 'migrate-'));
  mkdirSync(join(folder, 'meta'));
  if (!url) return;
  await db?.end();
  await admin.query(`drop database if exists ${name} with (force)`);
  await admin.query(`create database ${name}`);
  db = new Client({ connectionString: own as string });
  await db.connect();
});

function write(...files: string[][]) {
  files.forEach((statements, i) => writeFileSync(join(folder, `000${i}_m.sql`), statements.join('\n--> statement-breakpoint\n')));
  writeFileSync(join(folder, 'meta/_journal.json'), JSON.stringify({ entries: files.map((_, i) => ({ tag: `000${i}_m`, when: 1000 + i })) }));
}
const run = async (until?: string) => { const did: Progress[] = []; await migrate(own as string, { folder, until, log: (one) => did.push(one) }); return did; };
const rows = async (text: string) => (await db.query(text)).rows;
const things = ['CREATE TABLE things (id integer PRIMARY KEY, word text, filled boolean)', 'INSERT INTO things (id, word) SELECT i, i::text FROM generate_series(1, 25) i'];

test('a file is cut where it says so, and one that says nothing is one transaction', () => {
  expect(pieces(['A', 'B'].join('\n--> statement-breakpoint\n'))).toEqual([{ kind: 'together', statements: ['A', 'B'] }]);
  expect(pieces(['A', '-- then\nB', 'C', '-- alone\nD', 'E', '-- batch\nF'].join('\n--> statement-breakpoint\n')).map(({ kind, statements }) => [kind, statements.length]))
    .toEqual([['together', 1], ['together', 2], ['alone', 1], ['together', 1], ['batch', 1]]);
  rmSync(folder, { recursive: true });
});

real('batches run until nothing is left, and a second run does nothing', async () => {
  write(things, ['-- batch\nUPDATE things SET filled = true WHERE id IN (SELECT id FROM things WHERE filled IS NULL LIMIT 10)']);
  expect(await run('0000_m')).toHaveLength(1);
  expect((await run())[0]!.rows).toBe(25);
  expect(await rows('select 1 from things where filled is null')).toHaveLength(0);
  expect(await run()).toEqual([]);
  expect(await rows('select created_at::int as at from drizzle.__drizzle_migrations order by id')).toEqual([{ at: 1000 }, { at: 1001 }]);
});

real('one that stops halfway goes on from there, and a unique index that failed is made again', async () => {
  write(things, ['ALTER TABLE things ADD COLUMN once integer', '-- alone\nCREATE UNIQUE INDEX CONCURRENTLY "things_word" ON things (word)', '-- then\nALTER TABLE things ADD COLUMN last integer']);
  await run('0000_m');
  await db.query(`update things set word = 'same' where id < 3`);
  await expect(run()).rejects.toThrow('could not create unique index');
  expect(await rows(`select indisvalid as valid from pg_index where indexrelid = 'things_word'::regclass`)).toEqual([{ valid: false }]);
  expect(await rows('select count(*)::int as n from drizzle.__drizzle_migrations')).toEqual([{ n: 1 }]);
  await db.query(`update things set word = id::text`);
  expect(await run()).toHaveLength(2);
  expect(await rows(`select indisvalid as valid from pg_index where indexrelid = 'things_word'::regclass`)).toEqual([{ valid: true }]);
  expect(await rows('select * from drizzle.partly')).toEqual([]);
});

real('a table somebody is using is asked for again, without anyone waiting behind it for long', async () => {
  write(things, ['ALTER TABLE things ADD COLUMN more integer']);
  await run('0000_m');
  await db.query('begin; select * from things');
  const going = run(), reader = new Client({ connectionString: own as string });
  await reader.connect();
  let longest = 0;
  for (const until = Date.now() + 2500; Date.now() < until;) { const at = performance.now(); await reader.query('select count(*) from things'); longest = Math.max(longest, performance.now() - at); await Bun.sleep(20); }
  await db.query('commit');
  expect((await going)[0]!.gaveUp).toBeGreaterThan(0);
  expect(longest).toBeLessThan(1500);
  expect(await rows('select more from things limit 1')).toEqual([{ more: null }]);
  await reader.end();
});

real('two runs at once: the second says so', async () => {
  write(things);
  await db.query(`select pg_advisory_lock(hashtext('powermove-migrations'))`);
  await expect(run()).rejects.toThrow('Another migration is running.');
});

real('a Library that was its person’s is their default workspace’s, with their Macs, their links and their Store list', async () => {
  await migrate(own as string, { until: '0026_every_guest_and_what_was_blocked' });
  await db.query(`insert into "user" (id, name, email) values ('ann', 'Ann', 'ann@example.com'), ('bo', 'Bo', 'bo@example.com')`);
  const [ann, bo] = (await rows(`select id from workspaces order by personal_of`)).map((row) => row.id), glow = 'ext_00000001-0000-4000-8000-000000000000';
  const [{ id: studio }] = await rows(`insert into workspaces (name) values ('Studio') returning id`);
  await db.query(`insert into workspace_members (workspace_id, user_id, role) values ($1, 'ann', 'owner')`, [studio]);
  const [{ id: key }] = await rows(`insert into person_keys (user_id, name, public_key) values ('ann', 'Desk', 'k') returning id`), [{ id: mac }] = await rows(`insert into library_macs (user_id, person_key_id, public_key) values ('ann', '${key}', 'm') returning id`);
  await db.query(`insert into libraries (workspace_id, on_since, store, store_revision, store_at, store_mac) values ($1, now(), '[{"edited":true}]', 3, '2026-01-02', $2), ($3, null, '[]', 0, null, null)`, [ann, mac, bo]);
  await db.query(`insert into workspace_extensions (workspace_id, id, extension_id, commit, removed_at) values ($1, $2, 'glow', $3, now())`, [ann, glow, 'a'.repeat(40)]);
  await db.query(`insert into workspace_extensions (workspace_id, id, extension_id, commit) values ($1, 'ext_t', 'glow', $2)`, [studio, 'b'.repeat(40)]);
  await db.query(`insert into library_links (user_id, id, extension_id, workspace_id, team_id) values ('ann', $1, 'glow', $2, 'ext_t')`, [glow, studio]);

  await migrate(own as string, { until: '0028_every_workspace_has_a_library' });
  expect(await rows('select workspace_id, user_id, on_since is not null as on from libraries order by user_id')).toEqual([{ workspace_id: ann, user_id: 'ann', on: true }, { workspace_id: bo, user_id: 'bo', on: false }]);
  expect(await rows('select id, workspace_id, user_id from library_macs')).toEqual([{ id: mac, workspace_id: ann, user_id: 'ann' }]);
  expect(await rows('select user_id, items, revision, mac from store_lists')).toEqual([{ user_id: 'ann', items: [{ edited: true }], revision: 3, mac }]);
  expect(await rows('select home_id, workspace_id from library_links')).toEqual([{ home_id: ann, workspace_id: studio }]);
  expect(await rows('select removed_by, removed_role from workspace_extensions order by id')).toEqual([{ removed_by: 'ann', removed_role: 'owner' }, { removed_by: null, removed_role: null }]);
  // What that Mac moved is its approved key's from then on, and who had turned sync off still has.
  await migrate(own as string);
  expect(await rows('select user_id, revision, mac from store_lists')).toEqual([{ user_id: 'ann', revision: 3, mac: key }]);
  expect(await rows('select user_id, off_at is not null as off from libraries order by user_id')).toEqual([{ user_id: 'ann', off: false }, { user_id: 'bo', off: true }]);
  // Out of the workspace, nothing of theirs syncs it or is kept together with it.
  await db.query(`delete from workspace_members where workspace_id = $1`, [ann]);
  expect([await rows(`select 1 from libraries where user_id = 'ann'`), await rows('select 1 from library_links')]).toEqual([[], []]);
});

real('a database that had the later migrations before 0012 came gets what it does all the same', async () => {
  const drizzle = resolve(import.meta.dir, '../drizzle'), { entries } = await Bun.file(join(drizzle, 'meta/_journal.json')).json() as { entries: { tag: string; when: number }[] };
  const before = entries.filter(({ tag }) => tag < '0040' && !tag.startsWith('0012'));
  for (const { tag } of before) writeFileSync(join(folder, `${tag}.sql`), await Bun.file(join(drizzle, `${tag}.sql`)).text());
  writeFileSync(join(folder, 'meta/_journal.json'), JSON.stringify({ entries: before }));
  await run();
  const shown = () => rows(`select column_name as name from information_schema.columns where table_name = 'publishers' union all select indexname from pg_indexes where tablename = 'publishers' order by 1`);
  const had = (await shown()).map(({ name }) => name), did = new Set<string>();
  await migrate(own as string, { until: '0040_publisher_profiles_again', log: ({ migration }) => did.add(migration) });
  expect([...did]).toEqual(['0040_publisher_profiles_again']);
  expect((await shown()).map(({ name }) => name).filter((name) => !had.includes(name))).toEqual(['avatar_key', 'bio', 'link', 'name', 'publishers_avatar_key_idx']);
});
