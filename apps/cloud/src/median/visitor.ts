import { and, eq, isNull } from 'drizzle-orm';
import { p, type ToolContext } from '@mediansh/agent-tools';
import type { Db } from '../db/client';
import { user } from '../db/auth-schema';
import { moderationLog, stripeCustomers, workspaceMembers, workspaces } from '../db/schema';

/** The input of a tool that can be about a team's plan or credits. */
export const workspaceInput = p.string('The id of a team workspace they own, from accountStatus teams. Leave it out for their own plan and credits.').optional();

/** The signed-in account a tool call is about: only a visitor Median verified with our signed identity, never a name,
    email or id from the chat. Null means the tool answers `{ known: false }`. `workspaceId` is whose plan and credits the
    call is about: the person's own, or the `team` it names, which they must own, and pay for where the tool is about its
    `payments`. */
export async function accountOf(db: Db, context: ToolContext, team?: string, payments = false): Promise<{ id: string; email: string; name: string; workspaceId: string } | null> {
  const id = context.visitor.verified ? context.visitor.externalId : undefined;
  if (!id) return null;
  const [row] = await db.select({ id: user.id, email: user.email, name: user.name, workspaceId: workspaces.id }).from(user).innerJoin(workspaces, eq(workspaces.personalOf, user.id)).where(eq(user.id, id)).limit(1);
  if (!row || !team || team === row.workspaceId) return row ?? null;
  const [owned] = await teamsOf(db, id).then((teams) => teams.filter((one) => one.id === team && one.role === 'owner'));
  if (!owned) throw new Error('That is not a team workspace they own. Take its id from accountStatus teams.');
  if (payments && !owned.pays) throw new Error('Another owner pays for that workspace. Its payments are theirs to ask about.');
  return { ...row, workspaceId: team };
}

/** The teams a person is in, and whether their card is the one that pays. */
export async function teamsOf(db: Db, userId: string) {
  const rows = await db.select({ id: workspaces.id, name: workspaces.name, role: workspaceMembers.role, payer: stripeCustomers.userId }).from(workspaceMembers)
    .innerJoin(workspaces, eq(workspaces.id, workspaceMembers.workspaceId)).leftJoin(stripeCustomers, eq(stripeCustomers.workspaceId, workspaces.id))
    .where(and(eq(workspaceMembers.userId, userId), isNull(workspaces.personalOf), isNull(workspaces.deletedAt))).orderBy(workspaceMembers.createdAt);
  return rows.map(({ payer, ...team }) => ({ ...team, pays: payer === userId }));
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
