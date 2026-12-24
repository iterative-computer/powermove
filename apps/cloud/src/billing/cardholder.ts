/* Whose card a workspace pays with: `stripe_customers.user_id`, one of its owners. Checkout and the Portal show the
   cards of the workspace's Stripe customer, so only that person opens them, and a card is taken off the customer before
   anyone else can. It comes off when its person stops being an owner, for any reason: `releaseCards` finds whoever did
   (the scheduled sweep calls it too), and an account that is deleted releases its cards first. The plan and the ledger stay
   the workspace's; the next payment then needs a card from an owner who is still there. */
import { and, asc, eq, ne, sql, type SQL } from 'drizzle-orm';
import type Stripe from 'stripe';
import type { Data, Db } from '../db/client';
import { user } from '../db/auth-schema';
import { checkoutSessions, stripeCustomers, workspaceMembers, workspaces } from '../db/schema';
import { lockBalance } from './ledger';
import { stripeClient } from './stripe';
import { V2Error } from '../v2-error';

/** Who pays for what: the workspace whose plan and credits they are, and the person at the page. */
export interface Payer { workspaceId: string; userId: string }

const owns = sql<boolean>`exists (select 1 from ${workspaceMembers} m where m.workspace_id = ${stripeCustomers.workspaceId} and m.user_id = ${stripeCustomers.userId} and m.role = 'owner')`;

/** The workspace's Stripe customer with `payer` as its cardholder, or null if it has none yet. Another owner's card is
    only replaced for a Checkout that starts a plan (`starting`: nothing is being paid for); otherwise it is theirs to
    manage (`not_cardholder`). */
export async function holdCard(data: Data, env: CloudflareBindings, payer: Payer, starting = false): Promise<string | null> {
  const { workspaceId, userId } = payer;
  const [row] = await data.db.select({ customer: stripeCustomers.stripeCustomerId, holder: stripeCustomers.userId, owns }).from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
  if (!row || row.holder === userId) return row?.customer ?? null;
  if (row.holder && row.owns && !starting) throw new V2Error(403, 'not_cardholder');
  await takeOff(stripeClient(env), row.customer, await contact(data.db, eq(user.id, userId)));
  const taken = await data.tx(async (tx) => {
    // A Checkout is made under this lock by whoever holds the card then (checkoutUrl), so none of theirs comes after.
    await lockBalance(tx, workspaceId);
    return tx.update(stripeCustomers).set({ userId }).where(and(eq(stripeCustomers.workspaceId, workspaceId), sql`${stripeCustomers.userId} is not distinct from ${row.holder}`)).returning({ customer: stripeCustomers.stripeCustomerId });
  });
  return taken[0]?.customer ?? holdCard(data, env, payer, starting);
}

/** Refuses unless the person still holds the card, for a transaction that has the workspace's lock. */
export async function stillHolds(tx: Db, { workspaceId, userId }: Payer): Promise<void> {
  const [row] = await tx.select({ holder: stripeCustomers.userId }).from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
  if (row?.holder !== userId) throw new V2Error(403, 'not_cardholder');
}

/** Takes off every card whose person is no longer an owner of the workspace it pays for; what Stripe can't do now is
    left for the next time. With `closing`, the cards of an account about to be deleted, in every workspace but its own
    (whose plan ends with it): there a Stripe failure throws 503 `billing_unavailable`. */
export async function releaseCards(data: Data, env: CloudflareBindings, closing?: string): Promise<void> {
  const rows = await data.db.select({ workspaceId: workspaces.id, customer: stripeCustomers.stripeCustomerId, holder: stripeCustomers.userId })
    .from(stripeCustomers).innerJoin(workspaces, eq(workspaces.id, stripeCustomers.workspaceId))
    .where(closing ? sql`${stripeCustomers.userId} = ${closing} and ${workspaces.personalOf} is distinct from ${closing}` : sql`${stripeCustomers.userId} is not null and not ${owns}`);
  for (const { workspaceId, customer, holder } of rows) {
    try {
      const stripe = stripeClient(env);
      // A Checkout they left open would put their card back.
      const open = and(eq(checkoutSessions.workspaceId, workspaceId), eq(checkoutSessions.userId, holder!));
      for (const { sessionId } of await data.db.select().from(checkoutSessions).where(open)) await stripe.checkout.sessions.expire(sessionId).catch(() => null);
      // Stripe's mail about the workspace's payments goes to an owner who is there.
      await takeOff(stripe, customer, await contact(data.db, and(ne(user.id, holder!), eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.role, 'owner'))!));
      await data.db.update(stripeCustomers).set({ userId: null }).where(and(eq(stripeCustomers.workspaceId, workspaceId), eq(stripeCustomers.userId, holder!)));
      await data.db.delete(checkoutSessions).where(open);
    } catch (error) {
      console.error('billing: release a card', (error as Error)?.name);
      if (closing) throw new V2Error(503, 'billing_unavailable');
    }
  }
}

type Contact = { id: string; email: string; name: string };
async function contact(db: Db, which: SQL): Promise<Contact | undefined> {
  const [row] = await db.select({ id: user.id, email: user.email, name: user.name }).from(user).leftJoin(workspaceMembers, eq(workspaceMembers.userId, user.id)).where(which).orderBy(asc(workspaceMembers.createdAt)).limit(1);
  return row;
}
/** Every saved way to pay goes from the customer, which becomes `next`'s. Safe to repeat. */
async function takeOff(stripe: Stripe, customer: string, next: Contact | undefined) {
  for (const method of await stripe.customers.listPaymentMethods(customer, { limit: 100 }).autoPagingToArray({ limit: 1000 })) await stripe.paymentMethods.detach(method.id);
  if (next) await stripe.customers.update(customer, { email: next.email, name: next.name, metadata: { userId: next.id } });
}
