import { eq } from 'drizzle-orm';
import type { ToolContext } from '@mediansh/agent-tools';
import type { Db } from '../db/client';
import { user } from '../db/auth-schema';
import { moderationLog, workspaces } from '../db/schema';

/** The signed-in account a tool call is about, and its own workspace (whose plan and credits support looks at): only a visitor Median verified with our signed identity, never a name,
    email or id from the chat. Null means the tool answers `{ known: false }`. */
export async function accountOf(db: Db, context: ToolContext): Promise<{ id: string; email: string; name: string; workspaceId: string } | null> {
  const id = context.visitor.verified ? context.visitor.externalId : undefined;
  if (!id) return null;
  const [row] = await db.select({ id: user.id, email: user.email, name: user.name, workspaceId: workspaces.id }).from(user).innerJoin(workspaces, eq(workspaces.personalOf, user.id)).where(eq(user.id, id)).limit(1);
  return row ?? null;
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
