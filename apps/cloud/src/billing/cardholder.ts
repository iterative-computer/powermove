/* Whose card a workspace pays with: `stripe_customers.user_id`, one of its owners. Checkout and the Portal show the
   cards of the workspace's Stripe customer, so only that person opens them, and a card is taken off the customer before
   anyone else can. It comes off when its person stops being an owner, for any reason: `releaseCards` finds whoever did
   (the scheduled sweep calls it too), and an account that is deleted releases its cards with it. The plan and the ledger
   stay the workspace's; the next payment then needs a card from an owner who is still there.

   Every change of cardholder, and every page opened for one, is made while the person's membership and the workspace's
   balance are held: nobody stops being an owner, and nobody else takes over, between the look and what is done with it. */
import { and, asc, eq, inArray, ne, notInArray, sql, type SQL } from 'drizzle-orm';
import type Stripe from 'stripe';
import { memberOf } from '../access';
import type { Data, Db } from '../db/client';
import { user } from '../db/auth-schema';
import { outer } from '../db/list';
import { checkoutSessions, storagePayments, stripeCustomers, workspaceMembers } from '../db/schema';
import { lockBalance } from './ledger';
import { closeCheckouts, liveSubscriptions, stripeClient, voidStorageInvoices } from './stripe';
import { V2Error } from '../v2-error';

/** Who pays for what: the workspace whose plan and credits they are, and the person at the page. */
export interface Payer { workspaceId: string; userId: string }
export interface Card {
  /** For a Checkout that starts a plan: it makes the workspace's Stripe customer if there is none, and may replace
      another owner's card, since nothing is being paid for. */
  starting?: boolean;
  /** Also in a suspended workspace: what it pays for can always be seen and ended. */
  suspended?: boolean;
}

const owns = sql<boolean>`exists (select 1 from workspace_members m where m.workspace_id = ${outer(stripeCustomers.workspaceId)} and m.user_id = ${outer(stripeCustomers.userId)} and m.role = 'owner')`;

/** Runs `act` with the workspace's Stripe customer (null if it has none) and `payer` as its cardholder. Refuses anyone
    who isn't an owner any more (`not_found`, `owners_only`), and a card that is another owner's (`not_cardholder`). `allowed`
    throws what else refuses it, before any card is touched. */
export async function asCardholder<T>(data: Data, env: CloudflareBindings, { workspaceId, userId }: Payer, { starting, suspended }: Card, act: (tx: Db, customer: string | null) => Promise<T>, allowed?: (tx: Db) => Promise<void>): Promise<T> {
  return data.tx(async (tx) => {
    if ((await memberOf(tx, { kind: 'person', userId }, workspaceId, { hold: true, suspended })).role !== 'owner') throw new V2Error(403, 'owners_only');
    await lockBalance(tx, workspaceId);
    await allowed?.(tx);
    const [row] = await tx.select({ customer: stripeCustomers.stripeCustomerId, holder: stripeCustomers.userId, owns }).from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
    if (!row) return act(tx, starting ? await newCustomer(tx, env, { workspaceId, userId }) : null);
    if (row.holder !== userId) {
      if (row.holder && row.owns && !starting) throw new V2Error(403, 'not_cardholder');
      const stripe = stripeClient(env);
      // A Checkout left open would put its person's card back. One paid by now is the plan, whether we were told or not.
      const paid = await closeCheckouts(stripe, row.customer);
      if (starting && (paid || (await liveSubscriptions(stripe, row.customer)).length)) throw new V2Error(409, 'has_plan');
      await takeOff(tx, stripe, workspaceId, row.customer, await contact(tx, eq(user.id, userId)));
      await tx.update(stripeCustomers).set({ userId }).where(eq(stripeCustomers.workspaceId, workspaceId));
    }
    return act(tx, row.customer);
  });
}

async function newCustomer(tx: Db, env: CloudflareBindings, { workspaceId, userId }: Payer): Promise<string> {
  const account = await contact(tx, eq(user.id, userId));
  if (!account) throw new V2Error(401, 'unauthorized');
  const customer = await stripeClient(env).customers.create({ email: account.email, name: account.name, metadata: { userId, workspaceId } }, { idempotencyKey: `customer:ws:${workspaceId}` });
  await tx.insert(stripeCustomers).values({ workspaceId, userId, stripeCustomerId: customer.id });
  return customer.id;
}

export interface HeldCard { workspaceId: string; customer: string; holder: string }
/** The cards someone pays with for workspaces that stay, for a transaction that deletes their account and `going`. */
export async function cardsOf(tx: Db, userId: string, going: string[]): Promise<HeldCard[]> {
  const rows = await tx.select({ workspaceId: stripeCustomers.workspaceId, customer: stripeCustomers.stripeCustomerId }).from(stripeCustomers).where(and(eq(stripeCustomers.userId, userId), notInArray(stripeCustomers.workspaceId, going)));
  return rows.map((row) => ({ ...row, holder: userId }));
}

/** Takes a card off its workspace, whose payments then have nobody's. */
export async function release(tx: Db, env: CloudflareBindings, { workspaceId, customer, holder }: HeldCard): Promise<void> {
  const stripe = stripeClient(env);
  await closeCheckouts(stripe, customer);
  // Stripe's mail about the workspace's payments goes to an owner who is there.
  await takeOff(tx, stripe, workspaceId, customer, await contact(tx, and(ne(user.id, holder), eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.role, 'owner'))!));
  await tx.update(stripeCustomers).set({ userId: null }).where(eq(stripeCustomers.workspaceId, workspaceId));
  await tx.delete(checkoutSessions).where(eq(checkoutSessions.workspaceId, workspaceId));
}

/** Takes off every card whose person is no longer an owner of the workspace it pays for; what Stripe can't do now is
    left for the next time. */
export async function releaseCards(data: Data, env: CloudflareBindings): Promise<void> {
  const lapsed = sql`${stripeCustomers.userId} is not null and not ${owns}`;
  for (const { workspaceId } of await data.db.select({ workspaceId: stripeCustomers.workspaceId }).from(stripeCustomers).where(lapsed)) {
    try {
      await data.tx(async (tx) => {
        await lockBalance(tx, workspaceId);
        // Asked again: another owner may have taken over since, with a card of their own.
        const [row] = await tx.select({ customer: stripeCustomers.stripeCustomerId, holder: stripeCustomers.userId }).from(stripeCustomers).where(and(eq(stripeCustomers.workspaceId, workspaceId), lapsed)).limit(1);
        if (row) await release(tx, env, { workspaceId, customer: row.customer, holder: row.holder! });
      });
    } catch (error) { console.error('billing: release a card', (error as Error)?.name); }
  }
}

type Contact = { id: string; email: string; name: string };
async function contact(db: Db, which: SQL): Promise<Contact | undefined> {
  const [row] = await db.select({ id: user.id, email: user.email, name: user.name }).from(user).leftJoin(workspaceMembers, eq(workspaceMembers.userId, user.id)).where(which).orderBy(asc(workspaceMembers.createdAt)).limit(1);
  return row;
}
/** A payment for storage that isn't made yet was agreed to by whoever held the card then, for as much as they said: it ends
    with either. One made just now still counts, once Stripe says so. */
export async function endPayment(tx: Db, stripe: Stripe, workspaceId: string, customer: string): Promise<void> {
  await voidStorageInvoices(stripe, customer);
  await tx.update(storagePayments).set({ state: 'void' }).where(and(eq(storagePayments.workspaceId, workspaceId), inArray(storagePayments.state, ['starting', 'open'])));
}
/** Every saved way to pay goes from the customer, which becomes `next`'s. Safe to repeat. */
async function takeOff(tx: Db, stripe: Stripe, workspaceId: string, customer: string, next: Contact | undefined) {
  await endPayment(tx, stripe, workspaceId, customer);
  for (const method of await stripe.customers.listPaymentMethods(customer, { limit: 100 }).autoPagingToArray({ limit: 1000 })) await stripe.paymentMethods.detach(method.id);
  if (next) await stripe.customers.update(customer, { email: next.email, name: next.name, metadata: { userId: next.id } });
}
