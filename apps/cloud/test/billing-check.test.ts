/* What scripts/billing-check.ts says while billing moves. It reads a real Postgres (TEST_DATABASE_URL, as in the README). */
import { afterAll, beforeAll, expect, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { sql } from 'drizzle-orm';
import { Client } from 'pg';
import { migrate } from '../scripts/lib/migrate';
import { localData } from '../src/db/client';
import { type Person, chat, checkout, invoiceOf, pay, selling, stack, subscribe, team } from './billing-helpers';
import { seedSession } from './helpers';

const url = process.env.TEST_DATABASE_URL, real = test.skipIf(!url), name = `check_${process.pid}`;
const own = url ? Object.assign(new URL(url), { pathname: `/${name}` }).toString() : '';
const folder = mkdtempSync(join(tmpdir(), 'billing-check-')), file = join(folder, 'before.json');
let admin: Client;
beforeAll(async () => { if (!url) return; admin = new Client({ connectionString: url }); await admin.connect(); await admin.query(`create database ${name}`); await migrate(own); });
afterAll(async () => { rmSync(folder, { recursive: true }); if (url) { await admin.query(`drop database ${name}`); await admin.end(); } });

async function check(...args: string[]) {
  const run = Bun.spawn(['bun', resolve(import.meta.dir, '../scripts/billing-check.ts'), ...args], { env: { ...process.env, DATABASE_URL: own }, stdout: 'pipe', stderr: 'pipe' });
  const said = await new Response(run.stdout).text() + await new Response(run.stderr).text();
  return { ok: await run.exited === 0, said };
}

real('someone who deletes their account is no problem; what appeared since is listed, and what should not have is one', async () => selling(async () => {
  const shared = localData(own), data = { ...shared, end: async () => {} }, s = await stack(data);
  try {
    const [bo, cy] = [await seedSession(data, s.env, 'bo@example.com'), await seedSession(data, s.env, 'cy@example.com')], studio = await team(data, [[s.user, 'member'], [bo, 'owner']]);
    const { subscriptionId } = await subscribe(s);
    expect(await check('--back')).toMatchObject({ ok: true });
    await pay(s, await checkout(s, studio.as(bo)));
    const back = await check('--back');
    expect(back.ok).toBe(false);
    expect(back.said).toContain('do not go back to an older Worker');
    const as = (person: Person) => ({ ...s, request: (path: string, init?: RequestInit) => s.request(path, init, person.headers) });
    const cys = await subscribe(as(cy));
    await (await chat(s, s.user.headers)).text();
    await (await chat(s, studio.as(s.user))).text();
    expect(await check('--save', file)).toMatchObject({ ok: true });

    expect((await s.request('/v1/me', { method: 'DELETE' })).status).toBe(204);
    // And as a Worker from before the last step does it: the rows stay, nameless, in a workspace that is closed.
    await data.db.execute(sql`update workspaces set deleted_at = now() where personal_of = ${cy.id}`);
    await data.db.execute(sql`delete from "user" where id = ${cy.id}`);
    await subscribe(as(bo));
    await (await chat(s, bo.headers)).text();
    const after = await check('--against', file);
    expect(after.said).not.toContain('PROBLEM');
    expect(after.ok).toBe(true);
    expect(after.said).toContain(`credit_ledger invoice:${invoiceOf(s, subscriptionId)}: gone`);
    expect(after.said).toContain(`credit_ledger invoice:${invoiceOf(s, cys.subscriptionId)}: its account was deleted`);
    expect(after.said).toContain(`: new, ${bo.id}, 1000 plan credits`);
    expect(after.said).toContain('1 new request(s)');

    const copy = async (change: string) => data.db.execute(sql.raw(`insert into credit_ledger (workspace_id, user_id, kind, idempotency_key, credits, subscription_id, period_start, period_end, created_at)
      select workspace_id, user_id, kind, ${change} from credit_ledger where user_id = '${bo.id}' and kind = 'grant' order by created_at desc limit 1`));
    await copy(`'invoice:in_again', credits, subscription_id, period_start, period_end, created_at`);
    expect((await check('--against', file)).said).toContain("invoice:in_again: that month's credits were given twice");
    await data.db.execute(sql`delete from credit_ledger where idempotency_key = 'invoice:in_again'`);
    await copy(`'goodwill:old', 5, null, period_start, period_end, created_at - interval '1 day'`);
    const old = await check('--against', file);
    expect(old.ok).toBe(false);
    expect(old.said).toContain('goodwill:old: new, but dated');
  } finally { await s.stop(); await shared.end(); }
}), 60_000);
