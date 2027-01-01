/* Transactional email, sent by Loops. What a mail says is written here and passed as variables; how it looks is in the
   template of emails/, which `bun run loops:templates` publishes. */

import { consume } from './abuse';
import type { Db } from './db/client';
import { isLoopback } from './loopback';

/** A mail with a code to type in: the template's variables, all of them our own words. */
export interface CodeMail { subject: string; preview: string; heading: string; what: string; code: string; note: string }

/** The one-time sign-in code. `otp` is server-generated digits, never user input. */
export const otpEmail = (otp: string): CodeMail => ({
  subject: 'Your Powermove sign-in code', preview: `Your code is ${otp}. It expires in 5 minutes.`, heading: 'Your sign-in code',
  what: 'Enter this code in Powermove to finish signing in.', code: otp,
  note: 'It expires in 5 minutes. If you didn’t ask for this, you can safely ignore this email.',
});

/** `LOOPS_API_BASE` is honoured only on a loopback host, so the key goes nowhere but Loops. */
export const loopsBase = (base = 'https://app.loops.so'): string | null => base === 'https://app.loops.so' || isLoopback(new URL(base)) ? `${new URL(base).origin}/api/v1` : null;
/** Within the 30 seconds the app waits, both times together. */
const PATIENCE_MS = 8_000;

/** Asks Loops for something, twice if the first try might have gone better later. Its answer's status; null for none in time. */
export async function callLoops(env: CloudflareBindings, path: string, body: unknown): Promise<number | null> {
  const base = loopsBase(env.LOOPS_API_BASE);
  if (!env.LOOPS_API_KEY || !base) return null;
  // No `Idempotency-Key`: Loops uses it up on a try that failed too, and would then answer that the mail is out. A second
  // copy says the same thing and does no harm; a code that never comes does.
  const request = { method: 'POST', body: JSON.stringify(body), headers: { Authorization: `Bearer ${env.LOOPS_API_KEY}`, 'Content-Type': 'application/json' } };
  for (const last of [false, true]) {
    const status = await fetch(`${base}${path}`, { ...request, signal: AbortSignal.timeout(PATIENCE_MS) }).then((response) => { void response.body?.cancel().catch(() => {}); return response.status; }, () => null);
    if (last || (status !== null && status !== 429 && status < 500)) return status;
    // Their limit counts by the second.
    await new Promise((resolve) => setTimeout(resolve, 1_000 + Math.random() * 500));
  }
  return null;
}

/** Hands a mail to Loops; whether it was taken. Taken isn't arrived: one to a blocked address is taken too (`reaches`).
    Never sends `addToAudience`: only an account puts anyone on the newsletter list (newsletter.ts). */
export async function deliver(env: CloudflareBindings, to: string, mail: CodeMail): Promise<boolean> {
  if (!env.LOOPS_API_KEY || !env.LOOPS_CODE_TEMPLATE || !loopsBase(env.LOOPS_API_BASE)) { console.error('email delivery unavailable'); return false; }
  const status = await callLoops(env, '/transactional', { email: to, transactionalId: env.LOOPS_CODE_TEMPLATE, dataVariables: mail });
  // Loops' own words may name the address.
  if (status !== 200) console.error('email send failed', status ?? 'no answer');
  return status === 200;
}

/** Loops blocks an address once a mail to it came back or was marked as spam: it still takes mail for it, and sends none. */
const aboutBlock = async (env: CloudflareBindings, to: string, method: 'GET' | 'DELETE', patience: number) => {
  const base = loopsBase(env.LOOPS_API_BASE);
  if (!env.LOOPS_API_KEY || !base || env.DEV_LOG_OTP === '1') return null;
  try {
    const response = await fetch(`${base}/contacts/suppression?email=${encodeURIComponent(to)}`, { method, headers: { Authorization: `Bearer ${env.LOOPS_API_KEY}` }, signal: AbortSignal.timeout(patience) });
    return { status: response.status, body: await response.json() as { isSuppressed?: boolean; removalQuota?: { remaining: number } } };
  } catch { return null; }
};
/** Whether a code can arrive. An account's address that is blocked is let through again, since its person asks for the mail;
    not twice in a month, so nobody uses up what Loops allows us for everyone. No answer from Loops holds no code up. */
export async function reaches(db: Db, env: CloudflareBindings, to: string, account: boolean): Promise<boolean> {
  const found = await aboutBlock(env, to, 'GET', 2_000);
  if (found?.status !== 200 || !found.body.isSuppressed) return true;
  // On their free plan there is nothing to lift it with.
  if (!account || !found.body.removalQuota?.remaining || !(await consume(db, 'email_lift_addr', to, new Date(), undefined, 0)).ok) return false;
  const lifted = await aboutBlock(env, to, 'DELETE', 5_000);
  if (lifted?.status !== 200) { console.error('email block not lifted', lifted?.status ?? 'no answer'); return false; }
  await consume(db, 'email_lift_addr', to);
  return true;
}
