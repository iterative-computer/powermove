import { Hono } from 'hono';
import { and, desc, eq, inArray, isNull, sql } from 'drizzle-orm';
import { Notices, Reports, type Detail } from '@powermove/registry/wire';
import { callerOf, memberOf, notFound, projectAccess } from '../access';
import { notices, workspaceReports } from '../db/schema';
import type { Env } from '../env';
import { inviteFor } from '../invites';
import { limited, withAvatars } from '../people';
import { statesOf } from '../sync/renders';
import { bodyOf } from './session';

export const noticeRoutes = new Hono<Env>()
  .get('/', async (c) => {
    const { userId } = callerOf(c), { db } = c.var.data;
    // Asking is being there; one write in two minutes says so.
    const seen = db.execute(sql`insert into account_seen (user_id) values (${userId}) on conflict (user_id) do update set at = now() where account_seen.at < now() - interval '2 minutes'`);
    const [rows, [unread]] = await Promise.all([
      db.select().from(notices).where(eq(notices.userId, userId)).orderBy(desc(notices.createdAt), desc(notices.id)).limit(200),
      db.select({ count: sql<number>`count(*)::int` }).from(notices).where(and(eq(notices.userId, userId), isNull(notices.readAt))),
      seen,
    ]);
    const states = await statesOf(db, rows.flatMap(({ detail: { render } }) => render?.id ?? []));
    const details = await withAvatars(db, rows.map(({ detail }) => detail)), now = (detail: Detail): Detail => detail.render ? { ...detail, render: { id: detail.render.id, state: states.get(detail.render.id) } } : detail;
    return c.json({ items: rows.map((row, i) => ({ id: row.id, kind: row.kind, detail: now(details[i]!), createdAt: row.createdAt.toISOString(), readAt: row.readAt?.toISOString() ?? null })), unread: unread!.count });
  })
  .post('/read', async (c) => {
    const { userId } = callerOf(c), { ids } = await bodyOf(c, Notices.Read.Req.shape.body);
    await c.var.data.db.update(notices).set({ readAt: new Date() }).where(and(eq(notices.userId, userId), inArray(notices.id, ids), isNull(notices.readAt)));
    return c.body(null, 204);
  });

export const reportRoutes = new Hono<Env>()
  .post('/', async (c) => {
    const caller = callerOf(c), { about, id, reason } = await bodyOf(c, Reports.Add.Req.shape.body), { db } = c.var.data;
    const place = about === 'workspace' ? { workspaceId: (await memberOf(db, caller, id)).workspaceId, projectId: null }
      : about === 'project' ? await projectAccess(db, caller, id) : await inviteFor(db, caller, id);
    if (!place) throw notFound();
    await limited(c, 'report_user', caller.userId);
    await db.insert(workspaceReports).values({ workspaceId: place.workspaceId, projectId: place.projectId, reporterId: caller.userId, reason });
    return c.body(null, 204);
  });
