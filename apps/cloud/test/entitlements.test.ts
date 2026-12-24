import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { withData } from './db';
import { stack, subscribe } from './billing-helpers';
import { NOTHING } from '../src/billing/plans';
import { storageLimit, workspacePlan } from '../src/billing/entitlements';
import { workspaces } from '../src/db/schema';

const GB = 1e9;

test('a workspace’s plan says what it may do: nothing free, Aerolite, Aero, and nothing once a payment fails, is disputed or the plan ends', () => withData(async (data) => {
  const s = await stack(data);
  try {
    const [own] = await data.db.select().from(workspaces).where(eq(workspaces.personalOf, s.user.id));
    const plan = () => workspacePlan(data.db, own!.id);
    expect(await plan()).toEqual({ plan: null, status: null, includes: NOTHING });
    const { subscriptionId } = await subscribe(s);
    expect(await plan()).toEqual({ plan: 'aerolite', status: 'active', includes: { guests: true, teams: false, librarySync: true, storageBytes: 10 * GB } });
    await s.stripe.switchPlan(subscriptionId, 'powermove_aero_monthly');
    expect(await plan()).toEqual({ plan: 'aero', status: 'active', includes: { guests: true, teams: true, librarySync: true, storageBytes: 250 * GB } });
    expect(await storageLimit(data.db, own!.id)).toBe(250 * GB);
    const [invoice] = [...s.stripe.state.invoices.values()];
    await s.stripe.dispute(invoice!.id);
    expect(await plan()).toEqual({ plan: 'aero', status: 'active', includes: NOTHING });
    await new Promise(resolve => setTimeout(resolve, 1100)); // the new period starts on a later second
    await s.stripe.failRenewal(subscriptionId);
    expect(await plan()).toEqual({ plan: 'aero', status: 'past_due', includes: NOTHING });
    await s.stripe.end(subscriptionId);
    expect(await plan()).toEqual({ plan: null, status: 'canceled', includes: NOTHING });
    expect(await storageLimit(data.db, own!.id)).toBe(0);
    expect(await storageLimit(data.db, crypto.randomUUID())).toBe(0);
  } finally { await s.stop(); }
}));
