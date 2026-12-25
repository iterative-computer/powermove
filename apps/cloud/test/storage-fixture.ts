/* A studio on Aero that stores footage, for the tests of what storage costs and of what happens once nobody pays. */
import { setSystemTime } from 'bun:test';
import { sql } from 'drizzle-orm';
import type { Data } from '../src/db/client';
import { rowsOf } from '../src/db/list';
import { projectGuests, projects, storagePayments } from '../src/db/schema';
import { monthlyCents, renewStorage } from '../src/billing/storage';
import { runGc } from '../src/gc';
import { checkout, pay, selling, signer, stack, team, type Person } from './billing-helpers';
import { withData } from './db';
import type { FakeEmail } from './env';
import { seedSession } from './helpers';
import type { FakeR2 } from './r2';

export const GB = 1e9;
/** A studio on Aero, whose owner pays, with a film to put footage in. */
export async function studio(data: Data, options: Parameters<typeof stack>[2] = {}) {
  const s = await stack(data, 'jude@example.com', options), other = await seedSession(data, s.env, 'other@example.com'), guest = await seedSession(data, s.env, 'guest@example.com');
  const made = await team(data, [[s.user, 'owner'], [other, 'owner']]), paid = await pay(s, await checkout(s, made.as(s.user))), sign = await signer(s, data, s.user);
  const [film] = await data.db.insert(projects).values({ documentId: 'film', name: 'Film', workspaceId: made.id, createdBy: s.user.id }).returning();
  await data.db.insert(projectGuests).values({ projectId: film!.id, userId: guest.id });
  let n = 0;
  const upload = (gb: number, who: Person = s.user) => s.request(`/v2/projects/${film!.id}/uploads`, { json: { kind: 'media', sha: (++n).toString(16).padStart(64, '0'), size: gb * GB } }, who.headers);
  const limit = async (gb: number, cents = monthlyCents(gb * GB), who = s.user) => s.request('/v2/billing/storage', { json: { limitBytes: gb * GB } }, { ...made.as(who), ...await sign('raise_storage_limit', { workspaceId: made.id, bytes: String(gb * GB), cents: String(cents) }) });
  const storage = async (who: Person = s.user) => (await s.request(`/v2/workspaces/${made.id}/storage`, {}, who.headers)).json() as any;
  /** So many days go by; `run` is the scheduled run. */
  const days = (by: number) => data.db.execute(sql.raw(`do $$ begin update storage_accounts set metered_at = metered_at - interval '${by} days'; update storage_payments set created_at = created_at - interval '${by} days', tried_at = tried_at - interval '${by} days', paid_at = paid_at - interval '${by} days'; end $$`));
  const run = async () => { await renewStorage(data, s.env); await s.stripe.settled(); };
  const payments = () => data.db.select().from(storagePayments).orderBy(storagePayments.createdAt);
  /** What the workspace holds whose file was sent whole, so that it can be taken out. */
  const hold = (gb: number, held = false) => data.db.execute(sql`with b as (insert into media_blobs (sha256, key, size, ready) values (${(++n).toString(16).padStart(64, 'f')}, ${`k${n}`}, ${gb * GB}, true) returning sha256, size)
    insert into workspace_media (workspace_id, sha256, size, added_by, by_guest, removed_at) select ${made.id}::uuid, sha256, size, ${s.user.id}, false, ${held ? sql`now()` : null} from b`);
  /** Footage a project's version stores, with bytes to lose. `old`: another project's, that it isn't. */
  const footage = async (gb: number, project = film!.id) => {
    const sha256 = (++n).toString(16).padStart(64, 'c');
    await (s.env.MEDIA as unknown as FakeR2).put(`media/${sha256}`, 'bytes');
    await data.db.execute(sql`insert into media_blobs (sha256, key, size, ready) values (${sha256}, ${`media/${sha256}`}, ${gb * GB}, true)`);
    await data.db.execute(sql`insert into workspace_media (workspace_id, sha256, size, added_by, by_guest) values (${made.id}::uuid, ${sha256}, ${gb * GB}, ${s.user.id}, false)`);
    await data.db.execute(sql`insert into project_media (project_id, sha256, size, state, by, role) values (${project}::uuid, ${sha256}, ${gb * GB}, 'stored', ${s.user.id}, 'owner')`);
    return sha256;
  };
  /** What became of it: `stored`, `removed` (held, and nobody can read it), or `gone`, bytes and all. */
  const fate = async (sha256: string) => {
    const [row] = rowsOf<{ removed: boolean; state: string }>(await data.db.execute(sql`select w.removed_at is not null as removed, m.state from workspace_media w join project_media m on m.sha256 = w.sha256 where w.workspace_id = ${made.id}::uuid and w.sha256 = ${sha256}`));
    if (!await (s.env.MEDIA as unknown as FakeR2).get(`media/${sha256}`)) return 'gone';
    return row && !row.removed && row.state === 'stored' ? 'stored' : 'removed';
  };
  await data.db.execute(sql`update session set expires_at = now() + interval '10 years'`);
  /** Real days: the Worker's clock, the database's and Stripe's go on together, with the scheduled run every `step`. */
  const pass = async (count: number, { step = 1, cron = true, each }: { step?: number; cron?: boolean; each?: () => Promise<unknown> } = {}) => {
    for (let gone = 0; gone < count; gone += step) {
      setSystemTime(new Date(Date.now() + step * 86_400_000));
      await each?.();
      if (cron) { await runGc(data, s.env); await s.stripe.settled(); }
    }
  };
  const mails = () => (s.env.EMAIL as unknown as FakeEmail).outbox;
  return { footage, fate, pass, mails, s, other, guest, id: made.id, as: made.as, ...paid, upload, limit, storage, days, run, payments, hold, sign, film: film!.id };
}
export type Studio = Awaited<ReturnType<typeof studio>>;
export const on = (run: (t: Studio, data: Data) => Promise<void>, options?: Parameters<typeof stack>[2]) => () => withData(async (data) => selling(async () => {
  const t = await studio(data, options);
  try { await run(t, data); } finally { setSystemTime(); await t.s.stop(); }
}));
