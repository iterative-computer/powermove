import { Hono, type Context } from 'hono';
import { zValidator } from '@hono/zod-validator';
import { ApiError, Auth } from '@powermove/registry/wire';
import type { Env } from '../env';
import { createAuth } from '../auth';
import { reaches } from '../email';
import { joinNews } from '../newsletter';
import { rateAuth } from './session';
import { session as sessionTable, user } from '../db/auth-schema';
import { eq } from 'drizzle-orm';
import { clientIp, consume, enforce, enforceVerify, limitOf, newAddressLimit, rateLimited } from '../abuse';
import { letsIn, notOurs } from '../staging';
import { requireHuman } from '../turnstile';
const verifyDetail = "Couldn't verify the code. Try again.";
/** A new session for whoever has the code sent to `email`. */
export async function signInByCode(c: Context<Env>, email: string, otp: string) {
  await rateAuth(c);
  await enforceVerify(c, email.trim().toLowerCase());
  try {
    const result = await createAuth(c.var.data, c.env, { joined: joinNews(c) }).api.signInEmailOTP({
      body: { email, otp },
      headers: c.req.raw.headers,
    });
    const [session] = await c.var.data.db.select().from(sessionTable).where(eq(sessionTable.token, result.token))
      .limit(1);
    if (!session) {
      throw new Error('no session');
    }
    return session;
  } catch {
    throw new ApiError({ error: 'bad_request', detail: verifyDetail });
  }
}
export const email = new Hono<Env>()
  .post(
    '/send',
    zValidator('json', Auth.EmailSend.Req.shape.body, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    async (c) => {
      await rateAuth(c);
      const { email } = c.req.valid('json');
      const address = email.trim().toLowerCase();
      if (!letsIn(c.env, address)) throw notOurs();
      await requireHuman(c, 'email_send', address);
      // Budgets per address (an hour's burst and a day) and per IP (likewise).
      await enforce(c, 'email_send_addr', address);
      await enforce(c, 'email_send_addr_day', address);
      await enforce(c, 'email_send_ip', clientIp(c));
      await enforce(c, 'email_send_ip_day', clientIp(c));
      // The day's mail is one budget, and addresses without an account take only a part of it:
      // sign-ups never use up what accounts sign in with. Either kind of address runs the same statements. Past the
      // part, a new address is told to wait, as everyone is past the whole; until midnight UTC the answer then says
      // whether an address has an account, which is better than a code that never comes.
      const { db } = c.var.data, now = new Date();
      const [account] = await db.select({ id: user.id }).from(user).where(eq(user.email, address)).limit(1);
      const total = limitOf(c.env, 'email_send_global');
      const fresh = await consume(db, 'email_send_global', 'new', now, newAddressLimit(total), account ? 0 : 1);
      const past = !account && !fresh.ok;
      const all = await consume(db, 'email_send_global', '*', now, total, past ? 0 : 1);
      if (past) {
        console.error('email ceiling reached for new addresses');
        rateLimited(c, fresh.retryAfterSeconds);
      }
      if (!all.ok) {
        console.error('email ceiling reached');
        rateLimited(c, all.retryAfterSeconds);
      }
      // The app says this in the same words (services/src/surfaces/copy.rs).
      if (!await reaches(db, c.env, address, !!account)) throw new ApiError({ error: 'email_blocked', detail: 'We can’t email this address: an earlier email came back or was marked as spam. Sign in with Google, or write to hello@iterative.computer.' });
      await new Promise(resolve => setTimeout(resolve, 30));
      let delivery: Promise<boolean> | undefined;
      try {
        await createAuth(c.var.data, c.env, { sending: (pending) => { delivery = pending; } }).api.sendVerificationOTP({
          body: { email, type: 'sign-in' },
          headers: c.req.raw.headers,
        });
        if (!delivery || !await delivery) throw new Error('delivery failed');
      } catch {
        throw new ApiError({ error: 'bad_request', detail: "Couldn't send the code. Try again." });
      }
      return c.json({ ok: true as const });
    },
  )
  .post(
    '/verify',
    zValidator('json', Auth.EmailVerify.Req.shape.body, (result) => {
      if (!result.success) {
        throw result.error;
      }
    }),
    async (c) => {
      const { email, otp } = c.req.valid('json');
      const session = await signInByCode(c, email, otp);
      return c.json({ token: session.token, expiresAt: session.expiresAt.toISOString() });
    },
  );
