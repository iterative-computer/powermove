/* People as others see them, and what they are told: notices, a workspace's activity log, mail, and the soft limits. */
import { and, asc, eq, inArray, isNull, sql, type SQL } from 'drizzle-orm';
import type { Context } from 'hono';
import type { Avatar, Detail, Person } from '@powermove/registry/wire';
import { consume, limitOf, type Scope } from './abuse';
import type { Db } from './db/client';
import { user } from './db/auth-schema';
import { notices, projectGuests, projects, publishers, workspaceActivity, workspaceMembers, workspaces } from './db/schema';
import { deliver, type Mail } from './email';
import type { Env } from './env';
import { changed } from './live';
import { HOLD_DAYS } from './storage';
import { V2Error } from './v2-error';

/** When what was deleted can no longer be restored, and its data goes. */
export const goneAt = (deletedAt: Date | null) => deletedAt && new Date(deletedAt.getTime() + HOLD_DAYS * 86400000).toISOString();
/** The SQL for "still held": deleted, and not for too long. */
export const stillHeld = (deletedAt: typeof projects.deletedAt | typeof workspaces.deletedAt) => sql`${deletedAt} > now() - make_interval(days => ${HOLD_DAYS})`;

/** Soft limits: generous for people at work, there to stop abuse. */
export const LIMITS = { workspaces: 10, members: 50, guests: 25, openInvites: 50, projects: 1000, renders: 20, branches: 100, names: 500 } as const;
export function within(limit: keyof typeof LIMITS, count: number): void {
  if (count >= LIMITS[limit]) throw new V2Error(409, 'limit_reached', undefined, limit);
}

/** A person's row for a DTO; needs `publishers` left joined on the user. */
export const personColumns = { id: user.id, name: user.name, email: user.email, emailVerified: user.emailVerified, handle: publishers.handle, handleGone: publishers.tombstonedAt, avatar: user.avatar };
type PersonRow = { id: string; name: string; email: string; emailVerified: boolean; handle: string | null; handleGone: Date | null; avatar: Avatar };
/** What someone is called: signing in with a mailed code gives an account no name, so then it's their handle, or how their address starts. */
const calledBy = (row: PersonRow): string => row.name.trim() || (!row.handleGone && row.handle) || row.email.split('@')[0]!;
/** The same, in SQL, of the account `id`. */
export const calledSql = (id: SQL): SQL => sql`(select coalesce(nullif(trim(called.name), ''), (select p.handle from publishers p where p.user_id = called.id and p.tombstoned_at is null), split_part(called.email, '@', 1)) from "user" called where called.id = ${id})`;
/** The avatar of the account `id`, in SQL. */
export const avatarSql = (id: SQL): SQL => sql`(select seen.avatar from "user" seen where seen.id = ${id})`;
export const toPerson = (row: PersonRow, showEmail: boolean): Person =>
  ({ id: row.id, name: calledBy(row), handle: row.handleGone ? null : row.handle, email: showEmail && row.emailVerified ? row.email : null, avatar: row.avatar });
export async function peopleById(db: Db, ids: Iterable<string | null>, showEmail: boolean): Promise<Map<string, Person>> {
  const wanted = [...new Set([...ids].filter((id) => id !== null))];
  if (!wanted.length) return new Map();
  const rows = await db.select(personColumns).from(user).leftJoin(publishers, eq(publishers.userId, user.id)).where(inArray(user.id, wanted));
  return new Map(rows.map((row) => [row.id, toPerson(row, showEmail)]));
}
/** Someone as a notice names them. Their avatar is looked up when it is read (`withAvatars`). */
export async function named(db: Db, userId: string): Promise<{ id: string; name: string }> {
  const [row] = await db.select(personColumns).from(user).leftJoin(publishers, eq(publishers.userId, user.id)).where(eq(user.id, userId)).limit(1);
  return { id: userId, name: row ? calledBy(row) : '' };
}

/** Lines written down earlier, each person in them with the avatar they have now. */
export async function withAvatars(db: Db, details: Detail[]): Promise<Detail[]> {
  const ids = new Set(details.flatMap(({ person, guests }) => [...person ? [person.id] : [], ...(guests ?? []).map(({ id }) => id)]));
  if (!ids.size) return details;
  const avatars = new Map((await db.select({ id: user.id, avatar: user.avatar }).from(user).where(inArray(user.id, [...ids]))).map(({ id, avatar }) => [id, avatar]));
  const now = <T extends { id: string }>(one: T) => ({ ...one, avatar: avatars.get(one.id) });
  return details.map((detail) => ({ ...detail, ...detail.person && { person: now(detail.person) }, ...detail.guests && { guests: detail.guests.map(now) } }));
}

export async function ownersOf(db: Db, workspaceIds: string[], showEmail = false): Promise<Map<string, Person[]>> {
  const owners = new Map<string, Person[]>(workspaceIds.map((id) => [id, []]));
  if (!workspaceIds.length) return owners;
  const rows = await db.select({ workspaceId: workspaceMembers.workspaceId, person: personColumns }).from(workspaceMembers)
    .innerJoin(user, eq(user.id, workspaceMembers.userId)).leftJoin(publishers, eq(publishers.userId, user.id))
    .where(and(inArray(workspaceMembers.workspaceId, workspaceIds), eq(workspaceMembers.role, 'owner'))).orderBy(asc(workspaceMembers.createdAt), asc(user.id));
  for (const row of rows) owners.get(row.workspaceId)!.push(toPerson(row.person, showEmail));
  return owners;
}
export const membersOf = async (db: Db, workspaceId: string) =>
  (await db.select({ id: workspaceMembers.userId }).from(workspaceMembers).where(eq(workspaceMembers.workspaceId, workspaceId))).map((row) => row.id);
export const guestsOf = async (db: Db, projectId: string) =>
  (await db.select({ id: projectGuests.userId }).from(projectGuests).where(eq(projectGuests.projectId, projectId)).orderBy(asc(projectGuests.userId))).map((row) => row.id);
/** The guests of every live project in a workspace. */
export const guestsIn = async (db: Db, workspaceId: string) =>
  (await db.selectDistinct({ id: projectGuests.userId }).from(projectGuests).innerJoin(projects, eq(projects.id, projectGuests.projectId))
    .where(and(eq(projects.workspaceId, workspaceId), isNull(projects.deletedAt)))).map((row) => row.id);

export type NoticeKind = 'guest_joined' | 'member_joined' | 'guest_left' | 'member_left' | 'removed_from_workspace' | 'removed_from_project' | 'role_changed'
  | 'project_deleted' | 'project_restored' | 'project_moved' | 'workspace_deleted' | 'workspace_restored' | 'owner_closed_account' | 'suspended' | 'unsuspended'
  | 'guest_change_accepted' | 'extension_blocked' | 'render_asked' | 'render_accepted' | 'render_declined' | 'render_cancelled' | 'render_failed' | 'render_finished' | 'mac_asking' | 'mac_approved' | 'mac_recovering' | 'mac_removed' | 'signed_in' | 'footage_ending' | 'footage_removed' | 'footage_back' | 'project_finished' | 'review_round' | 'cloud_render_done' | 'cloud_render_failed';
export type ActivityAction = 'workspace_created' | 'workspace_renamed' | 'workspace_deleted' | 'workspace_restored' | 'member_invited' | 'member_joined' | 'member_left'
  | 'member_removed' | 'role_changed' | 'invite_cancelled' | 'invite_declined' | 'project_created' | 'project_renamed' | 'project_deleted' | 'project_restored' | 'project_moved'
  | 'guest_invited' | 'guest_joined' | 'guest_left' | 'guest_removed' | 'guest_change_accepted' | 'guests_may_read'
  | 'extension_blocked' | 'extension_unblocked' | 'extension_updated' | 'history_started_again' | 'branch_removed' | 'branch_restored' | 'media_removed' | 'media_restored' | 'footage_removed' | 'footage_back' | 'project_finished' | 'proxies_only' | 'originals_too' | 'cloud_originals' | 'no_cloud_originals' | 'render_asked' | 'render_finished' | 'suspended' | 'unsuspended';

/** Leaves a notice for each of `people` but the one whose doing it was. What it says of a render takes the place of what
    they were told of it before: a new one, so that having read the last is not having read this. */
export async function tell(tx: Db, people: Iterable<string>, kind: NoticeKind, detail: Detail, except?: string): Promise<void> {
  const to = [...new Set(people)].filter((id) => id !== except);
  for (const you of to) changed({ you });
  if (!to.length) return;
  if (detail.render) await tx.delete(notices).where(and(inArray(notices.userId, to), sql`${notices.detail}->'render'->>'id' = ${detail.render.id}`));
  await tx.insert(notices).values(to.map((userId) => ({ userId, kind, detail })));
}
/** Adds a line to the workspace's log, which its owners read. */
export async function record(tx: Db, workspaceId: string, actorId: string | null, action: ActivityAction, detail: Detail): Promise<void> {
  changed({ workspace: workspaceId });
  if (detail.project) changed({ project: detail.project.id });
  await tx.insert(workspaceActivity).values({ workspaceId, actorId, action, detail });
}

export async function limited(c: Context<Env>, scope: Scope, key: string): Promise<void> {
  const result = await consume(c.var.data.db, scope, key);
  if (!result.ok) throw new V2Error(429, 'rate_limited', result.retryAfterSeconds);
}
/** Sends a mail to one person from the day's one mail budget. Invites and news may take two fifths of it, so sign-in
    codes always have the rest; mail about who can speak for an account (`security`) isn't held to that part. False
    when it didn't go out: whatever it was about waits in the app too. */
export const mail = (c: Context<Env>, to: string, message: Mail, security = false) => mailFrom(c.var.data.db, c.env, to, message, security);
/** As `mail`, for the scheduled run. */
export async function mailFrom(db: Db, env: CloudflareBindings, to: string, message: Mail, security = false): Promise<boolean> {
  const total = limitOf(env, 'email_send_global'), now = new Date();
  if (!security && !(await consume(db, 'email_send_global', 'people', now, Math.floor(total * 2 / 5))).ok) return false;
  if (!(await consume(db, 'email_send_global', '*', now, total)).ok) { console.error('email ceiling reached'); return false; }
  return deliver(env, to, message);
}
