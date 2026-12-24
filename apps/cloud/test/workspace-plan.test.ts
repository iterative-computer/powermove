import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { withData } from './db';
import { stack, subscribe } from './billing-helpers';
import { canSyncLibrary, storageLimit, workspacePlan } from '../src/billing/workspace-plan';
import { workspaces } from '../src/db/schema';

test('a plan gives its storage while it is paid, and nothing once its payment is disputed, fails, or it ends', () => withData(async (data) => {
  const s = await stack(data);
  try {
    const [own] = await data.db.select().from(workspaces).where(eq(workspaces.personalOf, s.user.id));
    const now = async () => [await workspacePlan(data.db, own!.id), await storageLimit(data.db, own!.id)];
    expect(await now()).toEqual([null, 0]);
    const { subscriptionId } = await subscribe(s);
    expect(await now()).toEqual(['aerolite', 10e9]);
    await s.stripe.switchPlan(subscriptionId, 'powermove_aero_monthly');
    expect(await now()).toEqual(['aero', 250e9]);
    await s.stripe.dispute([...s.stripe.state.invoices.keys()][0]!);
    expect(await now()).toEqual([null, 0]);
    await new Promise(resolve => setTimeout(resolve, 1100)); // the new period starts on a later second
    await s.stripe.renew(subscriptionId);
    expect(await now()).toEqual(['aero', 250e9]);
    await new Promise(resolve => setTimeout(resolve, 1100));
    await s.stripe.failRenewal(subscriptionId);
    expect(await now()).toEqual([null, 0]);
    await s.stripe.end(subscriptionId);
    expect(await now()).toEqual([null, 0]);
    expect(await storageLimit(data.db, crypto.randomUUID())).toBe(0);
    expect([null, 'aerolite' as const, 'aero' as const].map(canSyncLibrary)).toEqual([false, true, true]);
  } finally { await s.stop(); }
}));
