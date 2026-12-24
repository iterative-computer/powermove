import { Hono } from 'hono';
import { zValidator } from '@hono/zod-validator';
import { ApiError, Me, type MeDto } from '@powermove/registry/wire';
import { and, eq, isNull, sql } from 'drizzle-orm';
import type { Env } from '../env';
import { user } from '../db/auth-schema';
import type { Db } from '../db/client';
import { extensions, installs, projectGuests, projects, publishers, userSettings, workspaceMembers, workspaces } from '../db/schema';
import { apiOf, listingQuery, onlyNewer } from './store';
import { isReserved } from '../handles';
import { lineagesFor, toListing } from '../dto';
import { canViewDetail } from '../lifecycle';
import { requireSession } from './session';
import { enforce } from '../abuse';
import { projectGoneEmail } from '../email';
import { mail, named, tell } from '../people';
import { cardsOf, release } from '../billing/cardholder';
import { endPlan, existingCustomer, forgetBilling, orUnavailable } from '../billing/checkout';
import { outer } from '../db/list';
import { ownWorkspace } from '../access';

/** Refuses to close an account that is the only owner of a team: it is handed over or deleted first. */
async function leavesNoTeam(tx: Db, userId: string) {
  const alone = await tx.select({ id: workspaces.id, name: workspaces.name }).from(workspaceMembers).innerJoin(workspaces, eq(workspaces.id, workspaceMembers.workspaceId))
    .where(and(eq(workspaceMembers.userId, userId), eq(workspaceMembers.role, 'owner'), isNull(workspaces.personalOf), isNull(workspaces.deletedAt),
      sql`not exists (select 1 from workspace_members other where other.workspace_id = ${outer(workspaces.id)} and other.role = 'owner' and other.user_id <> ${userId})`)).orderBy(workspaces.name);
  if (alone.length) throw new ApiError({ error: 'sole_owner', workspaces: alone });
}
/** Tells the guests of the account's own workspace that its projects are going, and answers with who to mail. */
async function tellGuests(tx: Db, userId: string): Promise<{ email: string; project: string }[]> {
  const rows = await tx.select({ id: user.id, email: user.email, verified: user.emailVerified, projectId: projects.id, project: projects.name }).from(projectGuests)
    .innerJoin(projects, and(eq(projects.id, projectGuests.projectId), isNull(projects.deletedAt)))
    .innerJoin(workspaces, and(eq(workspaces.id, projects.workspaceId), eq(workspaces.personalOf, userId))).innerJoin(user, eq(user.id, projectGuests.userId));
  const person = await named(tx, userId);
  for (const row of rows) await tell(tx, [row.id], 'owner_closed_account', { project: { id: row.projectId, name: row.project }, person });
  return rows.filter((row) => row.verified);
}
export const me = new Hono<Env>()
  .get('/', async (c) => {
    const s = requireSession(c);
    const [u] = await c.var.data.db.select().from(user).where(eq(user.id, s.userId)).limit(1);
    if (!u) {
      throw new ApiError({ error: 'unauthorized' });
    }
    const [p] = await c.var.data.db.select().from(publishers).where(eq(publishers.userId, s.userId)).limit(1);
    const [settings] = await c.var.data.db.select().from(userSettings).where(eq(userSettings.userId, s.userId)).limit(
      1,
    );
    return c.json(
      {
        user: { id: u.id, name: u.name, email: u.email, image: u.image },
        publisher: p ? { id: p.id, handle: p.handle, tombstoned: p.tombstonedAt !== null, verified: p.verifiedAt !== null } : null,
        settings: { rememberInstalls: settings?.rememberInstalls ?? true },
      } satisfies MeDto,
    );
  })
  .post('/handle', async (c) => {
    const s = requireSession(c);
    await enforce(c, 'handle_claim_user', s.userId);
    const raw = await c.req.json().catch(() => null);
    const parsed = Me.SetHandle.Req.shape.body.safeParse(raw);
    if (!parsed.success) {
      throw new ApiError({ error: 'handle_invalid' });
    }
    const handle = parsed.data.handle;
    if (isReserved(handle)) {
      throw new ApiError({ error: 'handle_reserved' });
    }
    try {
      const publisher = await c.var.data.tx(async (tx) => {
        const [existing] = await tx.select().from(publishers).where(eq(publishers.userId, s.userId)).limit(1);
        if (existing) {
          throw new ApiError({ error: 'handle_already_set' });
        }
        const [p] = await tx.insert(publishers).values({ handle, userId: s.userId }).returning();
        await tx.update(user).set({ username: handle, displayUsername: handle }).where(eq(user.id, s.userId));
        return p;
      });
      return c.json({ publisher: { id: publisher.id, handle: publisher.handle, tombstoned: false, verified: publisher.verifiedAt !== null } });
    } catch (e) {
      if (e instanceof ApiError) {
        throw e;
      }
      if (
        ((e as {
              code?: string;
              cause?: {
                code?: string;
              };
            }).code === '23505' || (e as {
                cause?: {
                  code?: string;
                };
              }).cause?.code === '23505')
      ) {
        throw new ApiError({ error: 'handle_taken' });
      }
      throw e;
    }
  })
  .patch(
    '/settings',
    zValidator('json', Me.Settings.Req.shape.body, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    async (c) => {
      const s = requireSession(c), body = c.req.valid('json');
      const result = await c.var.data.tx(async (tx) => {
        await tx.execute(sql`select id from "user" where id = ${s.userId} for update`);
        const [old] = await tx.select().from(userSettings).where(eq(userSettings.userId, s.userId)).limit(1);
        const rememberInstalls = body.rememberInstalls ?? old?.rememberInstalls ?? true;
        await tx.insert(userSettings).values({ userId: s.userId, rememberInstalls }).onConflictDoUpdate({
          target: userSettings.userId,
          set: { rememberInstalls },
        });
        if (!rememberInstalls) {
          const removed = await tx.delete(installs).where(eq(installs.userId, s.userId)).returning({
            repoId: installs.repoId,
            removedAt: installs.removedAt,
          });
          for (const row of removed) {
            if (row.removedAt === null) {
              await tx.update(extensions).set({ installCount: sql`${extensions.installCount}-1` }).where(
                eq(extensions.repoId, row.repoId),
              );
            }
          }
        }
        return rememberInstalls;
      });
      return c.json({ settings: { rememberInstalls: result } });
    },
  )
  .delete('/', async (c) => {
    const s = requireSession(c);
    const guests = await c.var.data.tx(async (tx) => {
      // With its workspaces held: no other owner leaves meanwhile, and nobody opens a Checkout.
      await tx.execute(sql`select 1 from workspaces where id in (select workspace_id from workspace_members where user_id = ${s.userId}) order by id for no key update`);
      await leavesNoTeam(tx, s.userId);
      const own = await ownWorkspace(tx, s.userId), customer = await existingCustomer(tx, own), cards = await cardsOf(tx, s.userId, own);
      const guests = await tellGuests(tx, s.userId);
      // The account's own workspace goes with it, and what it was billed; a team's stays the team's.
      await forgetBilling(tx, own);
      await tx.update(workspaces).set({ deletedAt: new Date() }).where(eq(workspaces.personalOf, s.userId));
      await tx.update(publishers).set({ userId: null, tombstonedAt: new Date() }).where(
        eq(publishers.userId, s.userId),
      );
      const removed = await tx.delete(installs).where(eq(installs.userId, s.userId)).returning({
        repoId: installs.repoId,
        removedAt: installs.removedAt,
      });
      for (const row of removed) {
        if (row.removedAt === null) {
          await tx.update(extensions).set({ installCount: sql`${extensions.installCount}-1` }).where(
            eq(extensions.repoId, row.repoId),
          );
        }
      }
      await tx.delete(user).where(eq(user.id, s.userId));
      // Its own plan ends with it, and its card comes off any team's, whose plan stays. Last, when nothing else can refuse
      // the delete: what Stripe can't do now keeps the account (503 billing_unavailable).
      await endPlan(c.env, customer);
      for (const card of cards) await orUnavailable(() => release(tx, c.env, card));
      return guests;
    });
    for (const { email, project } of guests) await mail(c, email, projectGoneEmail(project));
    return c.body(null, 204);
  })
  .get('/repos', async (c) => {
    const s = requireSession(c), db = c.var.data.db, api = apiOf(c);
    const rows = await listingQuery(db, api).where(eq(publishers.userId, s.userId));
    const shown = [];
    for (const row of rows) {
      if (canViewDetail(row.repo, { publisherId: row.owner.id, admin: false }) === 'ok' && !await onlyNewer(db, row.repo.id, api)) {
        shown.push(row);
      }
    }
    const lineage = await lineagesFor(db, shown.map((row) => row.repo));
    return c.json({ items: shown.map((row) => toListing(row.repo, row.extension, row.owner, row.latest, lineage.get(row.repo.id) ?? null)) });
  });
