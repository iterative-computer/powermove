import { Hono } from 'hono';
import { zValidator } from '@hono/zod-validator';
import { ApiError, Me, PHOTO_LIMITS, Uuid, type MeDto } from '@powermove/registry/wire';
import { and, eq, inArray, isNull, sql } from 'drizzle-orm';
import type { Env } from '../env';
import { user } from '../db/auth-schema';
import type { Data, Db } from '../db/client';
import { extensions, installs, projectGuests, projects, publishers, userSettings, workspaceMembers, workspaces } from '../db/schema';
import { apiOf, listingQuery, onlyNewer } from './store';
import { isReserved, isReservedName } from '../handles';
import { dropIcon, readIcon, storeIcon } from '../objects/icon';
import { lineagesFor, toListing, toPublisher } from '../dto';
import { canViewDetail } from '../lifecycle';
import { callerOf, notFound } from '../access';
import { requirePublisher, requireSession } from './session';
import { enforce } from '../abuse';
import { projectGoneEmail } from '../email';
import { changed } from '../live';
import { leaveNews, renameNews } from '../newsletter';
import { mail, membersOf, named, tell } from '../people';
import { endReviewsOf, linksChanged } from '../reviews/files';
import { cardsOf, release } from '../billing/cardholder';
import { endPlan, existingCustomer, forgetBilling, orUnavailable } from '../billing/checkout';
import { outer } from '../db/list';
import { jsonOf, readJsonLimited, readLimited } from '../body';
import { photoOf, readPhoto, setAvatar } from '../avatar';

/** The workspaces that go with an account: those nobody else owns. With others in one it must be `agreed` to, or handed over
    first. */
async function goingWith(tx: Db, userId: string, agreed: string[]): Promise<{ id: string; name: string }[]> {
  const others = sql<boolean>`exists (select 1 from workspace_members other where other.workspace_id = ${outer(workspaces.id)} and other.user_id <> ${userId})`;
  const alone = await tx.select({ id: workspaces.id, name: workspaces.name, others }).from(workspaceMembers).innerJoin(workspaces, eq(workspaces.id, workspaceMembers.workspaceId))
    .where(and(eq(workspaceMembers.userId, userId), eq(workspaceMembers.role, 'owner'), isNull(workspaces.deletedAt),
      sql`not exists (select 1 from workspace_members other where other.workspace_id = ${outer(workspaces.id)} and other.role = 'owner' and other.user_id <> ${userId})`)).orderBy(workspaces.name);
  const asked = alone.filter((one) => one.others && !agreed.includes(one.id));
  if (asked.length) throw new ApiError({ error: 'sole_owner', workspaces: asked.map(({ id, name }) => ({ id, name })) });
  return alone.map(({ id, name }) => ({ id, name }));
}
/** Tells whoever is in these workspaces, and the guests of their projects, that they are going, and answers with who to
    mail. */
async function tellOthers(tx: Db, userId: string, going: { id: string; name: string }[]): Promise<{ email: string; project: string }[]> {
  const person = await named(tx, userId);
  for (const workspace of going) await tell(tx, await membersOf(tx, workspace.id), 'workspace_deleted', { workspace, person }, userId);
  const rows = await tx.select({ id: user.id, email: user.email, verified: user.emailVerified, projectId: projects.id, project: projects.name }).from(projectGuests)
    .innerJoin(projects, and(eq(projects.id, projectGuests.projectId), isNull(projects.deletedAt), inArray(projects.workspaceId, going.map(({ id }) => id)))).innerJoin(user, eq(user.id, projectGuests.userId));
  for (const row of rows) await tell(tx, [row.id], 'owner_closed_account', { project: { id: row.projectId, name: row.project }, person });
  return rows.filter((row) => row.verified);
}
/** Calls an account `name`. Everyone who shares something with it hears of that. */
const setName = (data: Data, userId: string, name: string): Promise<void> => data.tx(async (tx) => {
  const [before] = await tx.select({ name: user.name, email: user.email }).from(user).where(eq(user.id, userId)).for('no key update');
  if (!before) throw new ApiError({ error: 'unauthorized' });
  await tx.update(user).set({ name }).where(eq(user.id, userId));
  // As the database named it (drizzle/0013_workspaces.sql), when nobody has called it anything since.
  await tx.update(workspaces).set({ name: `${name}’s Workspace` })
    .where(and(eq(workspaces.defaultOf, userId), eq(workspaces.name, `${before.name.trim() || before.email.split('@')[0]}’s Workspace`)));
  for (const { id } of await tx.select({ id: workspaceMembers.workspaceId }).from(workspaceMembers).where(eq(workspaceMembers.userId, userId))) changed({ workspace: id });
  for (const { id } of await tx.select({ id: projectGuests.projectId }).from(projectGuests).where(eq(projectGuests.userId, userId))) changed({ project: id });
});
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
        user: { id: u.id, name: u.name, email: u.email, image: u.image, avatar: u.avatar },
        publisher: p ? toPublisher(p) : null,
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
        return p!;
      });
      return c.json({ publisher: toPublisher(publisher) });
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
  .patch('/profile', async (c) => {
    const owner = await requirePublisher(c);
    const { avatarPng, ...fields } = Me.Profile.Req.shape.body.parse(await c.req.json().catch(() => null));
    if (fields.name && isReservedName(fields.name, owner.handle)) {
      throw new ApiError({ error: 'name_reserved' });
    }
    await enforce(c, 'profile_patch_user', owner.userId!);
    const icon = avatarPng === null ? undefined : await readIcon(avatarPng);
    const avatarKey = avatarPng === null ? null : icon?.key;
    const shown = Object.fromEntries(Object.entries({ ...fields, avatarKey }).filter(([, value]) => value !== undefined).map(([key, value]) => [key, value || null]));
    const data = c.var.data;
    if (!Object.keys(shown).length) {
      return c.json({ publisher: toPublisher(owner) });
    }
    const save = async (tx: Db) => {
      // The picture this edit takes the place of, which another edit may have changed since `owner` was read.
      const [was] = await tx.select({ avatarKey: publishers.avatarKey }).from(publishers).where(eq(publishers.id, owner.id)).for('update');
      const [publisher] = await tx.update(publishers).set(shown).where(eq(publishers.id, owner.id)).returning();
      return { was: was!.avatarKey, publisher: publisher! };
    };
    const { was, publisher } = await (icon ? storeIcon(data, c.env.ICONS, icon, save) : data.tx(save));
    if (was !== publisher.avatarKey) {
      await dropIcon(data, c.env.ICONS, was);
    }
    return c.json({ publisher: toPublisher(publisher) });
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
  .put('/name', async (c) => {
    const s = requireSession(c);
    await enforce(c, 'name_user', s.userId);
    const { name } = Me.SetName.Req.shape.body.parse(await readJsonLimited(c, 4096));
    await setName(c.var.data, s.userId, name);
    renameNews(c, s.userId);
    return c.json({ name });
  })
  .put('/avatar', async (c) => {
    const s = requireSession(c);
    await enforce(c, 'avatar_user', s.userId);
    const asked = Me.SetAvatar.Req.shape.body.parse(await readJsonLimited(c, PHOTO_LIMITS.bytes * 4 / 3 + 1024));
    return c.json({ avatar: await setAvatar(c.var.data, s.userId, 'photo' in asked ? { png: readPhoto(asked.photo) } : 'shuffle' in asked ? 'another' : asked) });
  })
  .delete('/', async (c) => {
    const s = requireSession(c), text = await readLimited(c, 16 * 1024);
    // Shipped apps send none.
    const agreed = Me.Delete.Req.shape.body.safeParse(jsonOf(text)).data?.workspaces ?? [];
    const [was] = await c.var.data.db.select({ avatarKey: publishers.avatarKey }).from(publishers).where(eq(publishers.userId, s.userId)).limit(1);
    const guests = await c.var.data.tx(async (tx) => {
      // With its workspaces held: no other owner leaves meanwhile, and nobody opens a Checkout.
      await tx.execute(sql`select 1 from "user" where id = ${s.userId} for no key update`);
      await tx.execute(sql`select 1 from workspaces where id in (select workspace_id from workspace_members where user_id = ${s.userId}) order by id for no key update`);
      // Only now does nobody write to them, or let them in anywhere: whoever holds one of those may be telling them so.
      await tx.execute(sql`select 1 from "user" where id = ${s.userId} for update`);
      const going = await goingWith(tx, s.userId, agreed), ids = going.map(({ id }) => id), cards = await cardsOf(tx, s.userId, ids);
      const customers = [];
      for (const id of ids) customers.push(await existingCustomer(tx, id));
      const guests = await tellOthers(tx, s.userId, going);
      // Whoever stays sees one fewer.
      for (const { id } of await tx.select({ id: workspaceMembers.workspaceId }).from(workspaceMembers).where(eq(workspaceMembers.userId, s.userId))) changed({ workspace: id });
      for (const { id } of await tx.select({ id: projectGuests.projectId }).from(projectGuests).where(eq(projectGuests.userId, s.userId))) changed({ project: id });
      // What it alone owned goes with it, and what that was billed; the rest stays the others'.
      for (const id of ids) await forgetBilling(tx, id);
      await tx.update(workspaces).set({ deletedAt: new Date() }).where(inArray(workspaces.id, ids));
      // The handle stays taken; what the person said about themselves goes with them.
      await tx.update(publishers).set({ userId: null, tombstonedAt: new Date(), name: null, bio: null, link: null, avatarKey: null }).where(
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
      await leaveNews(tx, s.userId);
      await linksChanged(tx, sql`r.workspace_id in (select workspace_id from workspace_members where user_id = ${s.userId}) and exists (select 1 from workspaces w where w.id = r.workspace_id and w.deleted_at is not null)`);
      await endReviewsOf(tx, s.userId);
      await tx.delete(user).where(eq(user.id, s.userId));
      // Their plans end with it, and its card comes off the others', whose plan stays. Last, when nothing else can refuse
      // the delete: what Stripe can't do now keeps the account (503 billing_unavailable).
      for (const customer of customers) await endPlan(c.env, customer);
      for (const card of cards) await orUnavailable(() => release(tx, c.env, card));
      return guests;
    });
    await dropIcon(c.var.data, c.env.ICONS, was?.avatarKey ?? null);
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

/** A photo is found by its id alone, which nobody is given who isn't shown its person. */
export const photoRoutes = new Hono<Env>().get('/:id', async (c) => {
  callerOf(c);
  const png = await photoOf(c.var.data.db, Uuid.parse(c.req.param('id')));
  if (!png) throw notFound();
  return c.body(png, 200, { 'Content-Type': 'image/png', 'X-Content-Type-Options': 'nosniff', 'Cache-Control': 'private, no-store' });
});
