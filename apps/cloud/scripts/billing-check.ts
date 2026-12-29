/* Checks that billing by workspace says exactly what billing by account said, while the move between them is rolled out.
   Reads only, in one snapshot of the database.

   DATABASE_URL=… bun scripts/billing-check.ts --save before.json      every billing row, before a step
   DATABASE_URL=… bun scripts/billing-check.ts --against before.json   the checks, and what became of those rows since
   DATABASE_URL=… bun scripts/billing-check.ts --back                  whether a Worker from before shared workspaces may be put back

   Exits 1 when a row has no workspace or another person's, when a total differs, when a saved row is gone or says
   something else, or when a row is new that shouldn't be: dated before the file, or a month's credits given twice. What
   Stripe, a running request or a deleted account changed meanwhile, and what money came in, is listed, not failed. The file holds account ids:
   keep it off the repository and delete it when the move is done. */
import { readFile, writeFile } from 'node:fs/promises';
import { Pool } from 'pg';
import { database } from './lib/environment';

type Row = Record<string, any>;
const url = await database(), [mode, file] = process.argv.slice(2);
if (!url || (mode !== undefined && mode !== '--back' && !((mode === '--save' || mode === '--against') && file))) {
  console.error('Usage: DATABASE_URL=… bun scripts/billing-check.ts [--save <file> | --against <file> | --back]');
  process.exit(2);
}
/** Each table's key, and what never changes in a row once it is written. */
const TABLES: Record<string, { key: string; fixed: string[] }> = {
  stripe_customers: { key: 'stripe_customer_id', fixed: ['created_at'] },
  subscriptions: { key: 'id', fixed: ['stripe_customer_id', 'created_at'] },
  credit_ledger: { key: 'idempotency_key', fixed: ['id', 'pool', 'credits', 'subscription_id', 'period_start', 'period_end', 'model', 'hold_nano_usd', 'cause', 'created_at'] },
  extra_usage_pauses: { key: 'event_id', fixed: ['payment_intent_id', 'reason', 'created_at'] },
  extra_usage_offers: { key: 'session_id', fixed: ['price_id', 'credits_per_unit', 'created_at'] },
  billing_reversals: { key: 'invoice_id', fixed: ['period_start', 'reason', 'event_id', 'created_at'] },
  checkout_sessions: { key: 'session_id', fixed: ['url', 'expires_at'] },
};
/** What Stripe, a settlement or a teammate may change in a row, listed when it did. */
const CHANGES: Record<string, string[]> = {
  subscriptions: ['stripe_price_id', 'plan', 'status', 'current_period_start', 'current_period_end', 'cancel_at_period_end'],
  credit_ledger: ['kind', 'cost_nano_usd', 'extra_nano_usd', 'revoked_at'], extra_usage_pauses: ['resolved_at'],
};
/** Storage is a workspace's alone, charged into one row a day. */
const isStorage = (row: Row) => row.pool === 'storage';
/** An account's plans, money and pauses, from the rows `who` says are its own, in the workspaces that are `one` person's. */
const totals = (who: string, one: string) => `
  select who, jsonb_agg(line order by line::text) as lines from (
    select ${who} as who, jsonb_build_object('kind', b.kind, 'pool', b.pool, 'period', b.period_start, 'revoked', b.revoked_at is not null, 'rows', count(*), 'credits', sum(b.credits), 'cost', sum(b.cost_nano_usd), 'hold', sum(b.hold_nano_usd), 'extra', sum(b.extra_nano_usd)) as line
      from credit_ledger b join workspaces w on w.id = b.workspace_id where ${one} and b.pool::text <> 'storage' group by 1, b.kind, b.pool, b.period_start, b.revoked_at is not null
    union all select ${who}, to_jsonb(b) - 'user_id' - 'workspace_id' from subscriptions b join workspaces w on w.id = b.workspace_id where ${one}
    union all select ${who}, to_jsonb(b) - 'user_id' - 'workspace_id' from extra_usage_pauses b join workspaces w on w.id = b.workspace_id where ${one}
    union all select ${who}, to_jsonb(b) - 'user_id' - 'workspace_id' from stripe_customers b join workspaces w on w.id = b.workspace_id where ${one}
  ) all_lines group by who`;

const pool = new Pool({ connectionString: url, max: 1 });
const db = await pool.connect();
const rows = async (query: string) => (await db.query(query)).rows as Row[];
const problems: string[] = [], since: string[] = [];
try {
  await db.query('begin isolation level repeatable read read only');
  const moved = (await rows(`select 1 from information_schema.columns where table_name = 'credit_ledger' and column_name = 'workspace_id'`)).length > 0;
  const now: Record<string, Row[]> = {};
  // Whose a row is: the person whose default workspace it is in, else the workspace; before the move, the person it names.
  for (const table of Object.keys(TABLES)) {
    now[table] = await rows(moved
      ? `select to_jsonb(b) || jsonb_build_object('whose', coalesce(w.personal_of, 'workspace ' || w.id), 'closed', w.deleted_at is not null) as row from ${table} b left join workspaces w on w.id = b.workspace_id`
      : `select to_jsonb(b) || jsonb_build_object('whose', b.user_id) as row from ${table} b`).then(found => found.map(({ row }) => row));
  }
  const count = Object.values(now).reduce((sum, list) => sum + list.length, 0);

  // Someone's default workspace that nobody else was ever in: there, what the person paid and spent is what it did.
  const others = (await rows(`select to_regclass('workspace_activity') as there`))[0]!.there ? ` or exists (select 1 from workspace_activity a where a.workspace_id = w.id and a.action = 'member_joined')` : '';
  const shared = `(exists (select 1 from workspace_members o where o.workspace_id = w.id and o.user_id <> w.personal_of)${others})`, one = `w.personal_of is not null and not ${shared}`;

  if (moved) {
    const several = new Set((await rows(`select w.id from workspaces w where w.personal_of is not null and ${shared}`)).map(row => row.id));
    for (const [table, list] of Object.entries(now)) for (const row of list) {
      const name = `${table} ${row[TABLES[table]!.key]}`;
      if (!row.workspace_id) problems.push(`${name}: no workspace`);
      else if (row.user_id && !row.whose.startsWith('workspace ') && row.whose !== row.user_id && !several.has(row.workspace_id)) problems.push(`${name}: another person's workspace`);
      if (table === 'credit_ledger' && (row.kind === 'grant') !== (row.usage === null)) problems.push(`${name}: usage ${row.usage} on a ${row.kind}`);
    }
    for (const { id } of await rows(`select u.id from "user" u where not exists (select 1 from workspaces w join workspace_members m on m.workspace_id = w.id and m.user_id = u.id and m.role = 'owner' where w.personal_of = u.id)`)) problems.push(`account ${id}: no default workspace that it owns`);
    if ((await rows(`select to_regclass('storage_payments') as there`))[0]!.there) for (const { id, nano } of await rows(`select w.id, coalesce((select sum(cents - taken_cents) from storage_payments p where p.workspace_id = w.id and p.state = 'paid'), 0) * 10000000 - coalesce((select sum(cost_nano_usd) from credit_ledger l where l.workspace_id = w.id and l.pool = 'storage'), 0) as nano from workspaces w`)) if (nano < 0) problems.push(`workspace ${id}: storage took ${-nano} nano-USD more than was paid for it`);
    const [byUser, byWorkspace] = [await rows(totals('b.user_id', one)), await rows(totals('w.personal_of', one))].map(list => new Map(list.map(row => [row.who, JSON.stringify(row.lines)])));
    for (const who of new Set([...byUser!.keys(), ...byWorkspace!.keys()])) if (who && byUser!.get(who) !== byWorkspace!.get(who)) problems.push(`account ${who}: its plans or money differ by account and by workspace`);
    console.log(`${byWorkspace!.size} account(s) with billing, the same by account and by workspace: ${problems.length === 0 ? 'yes' : 'NO'}`);
  }
  if (mode === '--back') {
    // A workspace with others in it, or that is nobody's default and has or had a plan or a Checkout: an older Worker takes its
    // events and its requests for one person's.
    const found = new Set(Object.values(now).flat().filter(row => row.whose.startsWith('workspace ') && !row.closed).map(row => row.workspace_id));
    if (moved) for (const { id } of await rows(`select w.id from workspaces w where w.personal_of is not null and w.deleted_at is null and ${shared}`)) found.add(id);
    if (found.size) problems.push(`${found.size} workspace(s) that aren't one person's have billing or others in them: do not go back to an older Worker, fix it forward`);
    else console.log('Every workspace with billing is one person’s: an older Worker may be put back.');
  }
  if (mode === '--save') await writeFile(file!, JSON.stringify({ at: (await rows('select now() as at'))[0]!.at, saved: now }), { mode: 0o600 });
  if (mode === '--against') {
    const { at, saved: before } = JSON.parse(await readFile(file!, 'utf8')) as { at: string; saved: Record<string, Row[]> };
    const accounts = new Set((await rows(`select id from "user"`)).map(row => row.id));
    for (const [table, { key, fixed }] of Object.entries(TABLES)) {
      const found = new Map(now[table]!.map(row => [row[key], row]));
      for (const old of before[table]!) {
        const name = `${table} ${old[key]}`, row = found.get(old[key]);
        if (!row) {
          // A Checkout's row goes when it is paid, expires or is replaced; an account's rows go with it.
          if (table === 'checkout_sessions' || !accounts.has(old.whose)) since.push(`${name}: gone`);
          else problems.push(`${name}: GONE`);
          continue;
        }
        // An account that was deleted: its rows stay, in its own workspace, which is closed and nobody's.
        const deleted = !accounts.has(old.whose) && !old.whose.startsWith('workspace ') && row.closed && row.user_id === null && (!old.workspace_id || old.workspace_id === row.workspace_id);
        if (deleted) since.push(`${name}: its account was deleted`);
        // The same workspace may be another's default by now, or nobody's.
        for (const field of deleted ? fixed : [old.workspace_id ? 'workspace_id' : 'whose', ...fixed]) if (JSON.stringify(row[field]) !== JSON.stringify(old[field])) problems.push(`${name}: ${field} was ${old[field]}, is ${row[field]}`);
        // A settled request keeps its cost; a hold settles once, never for more than it held.
        if (table === 'credit_ledger' && old.kind !== 'hold' && !isStorage(old) && (row.kind !== old.kind || row.cost_nano_usd !== old.cost_nano_usd)) problems.push(`${name}: settled again`);
        if (table === 'credit_ledger' && row.kind === 'spend' && old.kind === 'hold' && row.cost_nano_usd > old.hold_nano_usd) problems.push(`${name}: settled past its hold`);
        const changed = (CHANGES[table] ?? []).filter(field => JSON.stringify(row[field]) !== JSON.stringify(old[field]));
        if (changed.length) since.push(`${name}: ${changed.map(field => `${field} ${old[field]} -> ${row[field]}`).join(', ')}`);
      }
      const known = new Set(before[table]!.map(old => old[key])), added = now[table]!.filter(row => !known.has(row[key]));
      for (const row of added) {
        const name = `${table} ${row[key]}`;
        // Written by a transaction that was open when the file was saved, at the earliest.
        if (row.created_at && Date.parse(row.created_at) < Date.parse(at) - 60_000) problems.push(`${name}: new, but dated ${row.created_at}, before the file`);
        if (table === 'credit_ledger' && row.kind !== 'grant') continue;
        since.push(`${name}: new, ${row.whose}${row.credits ? `, ${row.credits} ${row.pool} credits` : ''}`);
        const month = (one: Row) => one.kind === 'grant' && String(one.idempotency_key).startsWith('invoice:') && one.workspace_id === row.workspace_id && one.period_start === row.period_start && one.revoked_at === null;
        if (table === 'credit_ledger' && moved && month(row) && now[table]!.filter(month).length > 1) problems.push(`${name}: that month's credits were given twice`);
      }
      const requests = added.filter(row => table === 'credit_ledger' && row.kind !== 'grant').length;
      if (requests) since.push(`${requests} new request(s)`);
    }
  }
  for (const line of since) console.log(`changed  ${line}`);
  for (const line of problems) console.error(`PROBLEM  ${line}`);
  console.log(`${count} billing row(s) on ${new URL(url).host}: ${problems.length ? `${problems.length} problem(s)` : 'no problems'}${since.length ? `, ${since.length} changed since` : ''}.`);
} finally {
  db.release();
  await pool.end();
}
process.exit(problems.length ? 1 : 0);
