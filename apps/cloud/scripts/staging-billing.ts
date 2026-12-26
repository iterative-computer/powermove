/* Tries what months bring, on staging, for the plan of someone's own workspace:

   bun run staging:billing name+guest@example.com renew      its next period starts now and is paid for
   bun run staging:billing … fail                            …and its card is declined
   bun run staging:billing … recover                         a good card, and what is open is paid
   bun run staging:billing … end                             the plan ends now
   bun run staging:billing … age 30                          the lapse of its footage is 30 days further on
   bun run staging:billing … sweep                           what the server does by itself every six hours, now

   Stripe's own test clocks would move Stripe's time and not the server's, so a renewed period would lie ahead of it. This moves
   nothing: Stripe does the real thing, now. */
import { Client } from 'pg';
import { liveSubscriptions } from '../src/billing/stripe';
import { seal } from '../src/sealed';
import { database, key, onlyStaging, origins, stagingStripe } from './lib/environment';

onlyStaging();
const [email, act, days] = process.argv.slice(2);
if (!email || !['renew', 'fail', 'recover', 'end', 'age', 'sweep'].includes(act ?? '') || (act === 'age') !== /^\d{1,3}$/.test(days ?? '')) { console.error('Usage: bun run staging:billing <email> renew | fail | recover | end | age <days> | sweep'); process.exit(2); }
const db = new Client({ connectionString: (await database())! }), stripe = await stagingStripe();
await db.connect();
try {
  const { rows: [found] } = await db.query('select w.id, c.stripe_customer_id as customer from "user" u join workspaces w on w.personal_of = u.id left join stripe_customers c on c.workspace_id = w.id where lower(u.email) = $1', [email.toLowerCase()]);
  if (!found) throw new Error('Nobody in staging has this address.');
  if (act === 'age') {
    const past = (column: string) => `${column} = ${column} - make_interval(days => $2)`;
    const { rowCount } = await db.query(`update storage_lapses set ${['since', 'due_at', 'first_told_at', 'told_at'].map(past).join(', ')} where workspace_id = $1`, [found.id, Number(days)]);
    await db.query(`update storage_removals set ${past('planned_at')}, ${past('done_at')} where workspace_id = $1`, [found.id, Number(days)]);
    await db.query(`update workspace_media set ${past('removed_at')} where workspace_id = $1 and removed_at is not null`, [found.id, Number(days)]);
    console.log(rowCount ? `${rowCount} lapse(s) are ${days} days further on.` : 'Nothing of it is lapsing.');
  } else if (act === 'sweep') {
    // The server believes whoever can sign as it does.
    const pass = await seal({ BETTER_AUTH_SECRET: key('better-auth.secret') } as CloudflareBindings, 'sweep', { expires: Date.now() + 60_000 });
    const answer = await fetch(`${origins().app}/v1/sweep`, { method: 'POST', headers: { 'X-Powermove-Sweep': pass } });
    if (!answer.ok) throw new Error(`It answered ${answer.status}.`);
    console.log('Swept.');
  } else {
    const [plan] = found.customer ? await liveSubscriptions(stripe, found.customer) : [];
    if (!plan) throw new Error('Their own workspace has no plan.');
    const pay = async (test: string) => { const { id } = await stripe.paymentMethods.attach(test, { customer: found.customer }); await stripe.subscriptions.update(plan.id, { default_payment_method: id }); };
    const next = () => stripe.subscriptions.update(plan.id, { billing_cycle_anchor: { type: 'now' }, proration_behavior: 'none' });
    if (act === 'fail') await pay('pm_card_chargeCustomerFail');
    if (act === 'recover') {
      await pay('pm_card_visa');
      for (const invoice of await stripe.invoices.list({ subscription: plan.id, status: 'open' }).autoPagingToArray({ limit: 100 })) await stripe.invoices.pay(invoice.id!);
    }
    if (act === 'renew' || act === 'fail') await next();
    if (act === 'end') await stripe.subscriptions.cancel(plan.id);
    console.log(`Stripe says: ${(await stripe.subscriptions.retrieve(plan.id)).status}. Its webhook tells staging.`);
  }
} finally { await db.end(); }
