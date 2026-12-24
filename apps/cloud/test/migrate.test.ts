/* The runner that migrates under traffic (scripts/lib/migrate.ts). It needs a real Postgres (TEST_DATABASE_URL, as in the README). */
import { afterAll, beforeAll, beforeEach, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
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
