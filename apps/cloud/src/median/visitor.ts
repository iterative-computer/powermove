import { and, eq, isNull, sql } from 'drizzle-orm';
import { p, type ToolContext } from '@mediansh/agent-tools';
import type { Db } from '../db/client';
import { user } from '../db/auth-schema';
import { moderationLog, stripeCustomers, workspaceMembers, workspaces } from '../db/schema';

/** The input of a tool that can be about another workspace's plan or credits. */
export const workspaceInput = p.string('The id of another workspace they own, from accountStatus otherWorkspaces. Leave it out for the one accountStatus itself is about.').optional();

/** The signed-in account a tool call is about: only a visitor Median verified with our signed identity, never a name,
    email or id from the chat. Null means the tool answers `{ known: false }`. `workspaceId` is whose plan and credits the
    call is about: the person's default one, or the one it names (`workspace`), which they must own, and pay for where the tool is about its
    `payments`. */
export async function accountOf(db: Db, context: ToolContext, workspace?: string, payments = false): Promise<{ id: string; email: string; name: string; workspaceId: string; workspace: string } | null> {
  const id = context.visitor.verified ? context.visitor.externalId : undefined;
  if (!id) return null;
  const [row] = await db.select({ id: user.id, email: user.email, name: user.name, workspaceId: workspaces.id, workspace: workspaces.name }).from(user).innerJoin(workspaces, eq(workspaces.defaultOf, user.id)).where(eq(user.id, id)).limit(1);
  if (!row || !workspace || workspace === row.workspaceId) return row ?? null;
  const owned = (await otherWorkspaces(db, id)).find((one) => one.id === workspace && one.role === 'owner');
  if (!owned) throw new Error('That is not a workspace they own. Take its id from accountStatus otherWorkspaces.');
  if (payments && !owned.pays) throw new Error('Another owner pays for that workspace. Its payments are theirs to ask about.');
  return { ...row, workspaceId: owned.id, workspace: owned.name };
}

/** The workspaces a person is in besides their default one, and whether their card is the one that pays. */
export async function otherWorkspaces(db: Db, userId: string) {
  const rows = await db.select({ id: workspaces.id, name: workspaces.name, role: workspaceMembers.role, payer: stripeCustomers.userId }).from(workspaceMembers)
    .innerJoin(workspaces, eq(workspaces.id, workspaceMembers.workspaceId)).leftJoin(stripeCustomers, eq(stripeCustomers.workspaceId, workspaces.id))
    .where(and(eq(workspaceMembers.userId, userId), sql`${workspaces.defaultOf} is distinct from ${userId}`, isNull(workspaces.deletedAt))).orderBy(workspaceMembers.createdAt);
  return rows.map(({ payer, ...one }) => ({ ...one, pays: payer === userId }));
}

export const UNKNOWN = { known: false } as const;

/** One audit row for a support action on an account: who approved it (a teammate, or Median's reviewer) and the call. */
export async function audit(db: Db, userId: string, action: string, reason: string, context: ToolContext): Promise<void> {
  await db.insert(moderationLog).values({
    userId, action, reason: `${reason} (median ${context.conversationId}/${context.toolCallId})`.slice(0, 500),
    actor: `median:${context.approvedBy ?? 'visitor'}`,
  });
}

/** The idempotency key of a write: Median's call id, stable across approval retries. A call without one changes nothing. */
export function callKey(context: ToolContext, scope: string): string {
  if (!context.toolCallId) throw new Error('This change needs a Median tool call id; run it from a conversation.');
  return `${scope}:${context.toolCallId}`;
}
