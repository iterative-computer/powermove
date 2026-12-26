/* Transactional email, sent by Loops. What a mail says is written here and passed as variables; how it looks is in the
   template of emails/, which `bun run loops:templates` publishes. */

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

/** Hands a mail to Loops; whether it was taken. Taken isn't arrived: an address Loops no longer sends to is taken too.
    Never sends `addToAudience`: that would put the person on the marketing list. */
export async function deliver(env: CloudflareBindings, to: string, mail: CodeMail): Promise<boolean> {
  const base = loopsBase(env.LOOPS_API_BASE);
  if (!env.LOOPS_API_KEY || !env.LOOPS_CODE_TEMPLATE || !base) { console.error('email delivery unavailable'); return false; }
  const request = {
    method: 'POST', body: JSON.stringify({ email: to, transactionalId: env.LOOPS_CODE_TEMPLATE, dataVariables: mail }),
    // The same for both tries, so nobody gets a mail twice.
    headers: { Authorization: `Bearer ${env.LOOPS_API_KEY}`, 'Content-Type': 'application/json', 'Idempotency-Key': crypto.randomUUID() },
  };
  for (const last of [false, true]) {
    // Null when nothing came back in time: it may have been taken all the same.
    const status = await fetch(`${base}/transactional`, { ...request, signal: AbortSignal.timeout(PATIENCE_MS) }).then((response) => { void response.body?.cancel().catch(() => {}); return response.status; }, () => null);
    // 409: the first try with this key was taken.
    if (status === 200 || status === 409) return true;
    const again = !last && (status === null || status === 429 || status >= 500);
    // Loops' own words may name the address.
    if (!again) { console.error('email send failed', status ?? 'no answer'); return false; }
    // Their limit counts by the second.
    await new Promise((resolve) => setTimeout(resolve, 1_000 + Math.random() * 500));
  }
  return false;
}
