/* Transactional email, sent by Loops. What a mail says is written here and passed as variables; how it looks is in the two
   templates of emails/, which `bun run loops:templates` publishes. */

import { consume } from './abuse';
import type { Db } from './db/client';
import { isLoopback } from './loopback';
import { isStaging } from './production';
import { letsIn } from './staging';

/** A mail with a code to type in. */
interface CodeMail { subject: string; preview: string; heading: string; what: string; code: string; note: string }
/** Any other: its subject as the heading, a few lines, and maybe one button. */
interface MessageMail { subject: string; preview: string; lines: string[]; button?: { label: string; url: string } }
export type Mail = CodeMail | MessageMail;

const textOf = (mail: Mail) => ('code' in mail ? [mail.what, mail.code, mail.note]
  : [...mail.lines, ...(mail.button ? [`${mail.button.label}: ${mail.button.url}`] : [])]).join('\n\n');

/** The one-time sign-in code. `otp` is server-generated digits, never user input. */
export const otpEmail = (otp: string): Mail => ({
  subject: 'Your Powermove sign-in code', preview: `Your code is ${otp}. It expires in 5 minutes.`, heading: 'Your sign-in code',
  what: 'Enter this code in Powermove to finish signing in.', code: otp,
  note: 'It expires in 5 minutes. If you didn’t ask for this, you can safely ignore this email.',
});

/** A name someone typed, for a mail to someone else: short, and nothing a mail app would turn into a link. */
const plain = (name: string) => {
  const line = name.replace(/[\p{C}\s]+/gu, ' ').trim();
  return (line.length > 60 ? `${line.slice(0, 59)}…` : line).replace(/[.:/@]/g, (mark) => `${mark}\u2060`);
};
/** Loops doesn't say what it does to a value that looks like markup, an entity or another variable, so none does. */
const inert = (value: string) => value.replace(/[<>{}]/g, (mark) => ({ '<': '‹', '>': '›', '{': '(', '}': ')' })[mark]!).replace(/&/g, '&\u2060');

/** The code that lets a computer speak for the account's person (person.ts). */
export const macCodeEmail = (code: string, mac: string, wait: string | null): Mail => ({
  subject: 'Your Powermove approval code', preview: 'It expires in 10 minutes.', heading: 'Your approval code',
  what: `Enter this code in Powermove on “${plain(mac)}”${wait ? `. ${wait} later, that computer` : ' and that computer'} can approve invites and sharing for you, with your fingerprint or password, and keeps your extensions the same as on your other computers.`,
  code,
  note: 'It expires in 10 minutes. Type it in yourself: never give it to anyone, or to an agent. If you didn’t ask for it, someone else may be signed in to your account.',
});

export const messageEmail = (subject: string, lines: string[], button?: MessageMail['button']): Mail => ({ subject, preview: lines[0]!, lines, button });

export const inviteEmail = (from: { name: string; email: string }, to: { workspace: string } | { project: string }, url: string): Mail => {
  const what = 'project' in to ? `the project “${plain(to.project)}”` : `the workspace “${plain(to.workspace)}”`;
  return messageEmail('You’re invited to work together in Powermove', [
    `${from.name.trim() ? `${plain(from.name)} (${from.email})` : from.email} invited you to ${what}.`,
    'Open Powermove and sign in with this address to answer. The invite is for you alone and expires in 7 days. Accept only if you know them: extensions they share can read your files and run programs.',
  ], { label: 'Open Powermove', url });
};

export const projectGoneEmail = (project: string): Mail => messageEmail('A project shared with you is gone', [
  `The owner of “${plain(project)}” closed their Powermove account, so you can’t push or pull it any more.`, 'What is on your computer stays there.',
]);

/** A reminder that footage is about to go. `why`: no plan holds it any more, or what was paid for past the plan runs out. */
export const footageEndingEmail = (workspace: string, { why, sent, on, bytes, owner }: { why: 'plan' | 'extra'; /** Whether videos at review links go, and nothing else, on a plan without them. */ sent?: 'only' | 'too'; on: Date; /** Null for a guest, who isn't to know. */ bytes: number | null; owner: boolean }): Mail => {
  const day = dayOf(on), amount = bytes === null ? '' : bytes < 1e9 ? `${Math.max(1, Math.round(bytes / 1e6))} MB` : `${Math.round(bytes / 1e9)} GB`;
  const it = sent === 'only' ? 'them' : 'it';
  const keep = owner ? `To keep ${sent === 'only' ? it : 'the footage'} in the cloud, open Settings in Powermove and choose a plan, or fix the payment.` : `An owner can keep ${it} in the cloud by paying for ${it} in Settings.`;
  if (sent === 'only') return messageEmail(`Review videos in “${plain(workspace)}” leave the cloud on ${day}`, [
    `The plan of “${plain(workspace)}” has no review links.`,
    `They can be watched until ${day}. Then we’ll take the videos ${amount && `(${amount}) `}out of the cloud. Comments stay.`,
    'Projects, their footage and history stay in the cloud, and nothing on your computer changes.',
    keep,
  ]);
  return messageEmail(`Footage in “${plain(workspace)}” leaves the cloud on ${day}`, [
    why === 'plan' ? `“${plain(workspace)}” stores what its plan doesn’t cover.` : `The extra storage “${plain(workspace)}” paid for runs out, and nothing renews it.`,
    ...sent && why === 'plan' ? ['Videos at review links go too: this plan has no links. Comments stay.'] : [],
    `From ${day} we’ll take ${amount && `${amount} of `}footage out of the cloud, files only old versions use first. Until then, open its projects in Powermove to download what you need.`,
    'Edits, their history and extensions stay in the cloud, and nothing on your computer changes.',
    keep,
  ]);
};
const dayOf = (date: Date) => date.toLocaleDateString('en-US', { month: 'long', day: 'numeric', timeZone: 'UTC' });

/** What Loops fills a template with. */
const variables = (mail: Mail) => {
  const { subject, preview } = mail, shared = { subject: inert(subject), preview: inert(preview) };
  if ('code' in mail) return { ...shared, heading: mail.heading, what: inert(mail.what), code: mail.code, note: mail.note };
  return { ...shared, lines: mail.lines.map((line) => ({ text: inert(line) })), ...(mail.button && { buttonLabel: mail.button.label, buttonUrl: mail.button.url }) };
};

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
    Never sends `addToAudience`: only an account puts anyone on the newsletter list (newsletter.ts).
    Staging writes to nobody but its own people, whatever it is about. */
export async function deliver(env: CloudflareBindings, to: string, mail: Mail): Promise<boolean> {
  if (!letsIn(env, to)) return false;
  if (env.DEV_LOG_OTP === '1') { console.log(`Mail for ${to}: ${textOf(mail)}`); return true; }
  // Staging's made-up people have addresses no mail can reach: one that bounced would count against the domain production sends from.
  if (isStaging(env) && /\.invalid$/i.test(to.trim())) return true;
  const kind = 'code' in mail ? 'code' : 'message', transactionalId = kind === 'code' ? env.LOOPS_CODE_TEMPLATE : env.LOOPS_MESSAGE_TEMPLATE;
  if (!env.LOOPS_API_KEY || !transactionalId || !loopsBase(env.LOOPS_API_BASE)) { console.error('email delivery unavailable'); return false; }
  const status = await callLoops(env, '/transactional', { email: to, transactionalId, dataVariables: variables(mail) });
  // Loops' own words may name the address.
  if (status !== 200) console.error('email send failed', kind, status ?? 'no answer');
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
/** Whether an address is blocked; null when Loops doesn't say. */
export async function blocked(env: CloudflareBindings, to: string): Promise<boolean | null> {
  if (env.DEV_LOG_OTP === '1') return false;
  const found = await aboutBlock(env, to, 'GET', 2_000);
  // 404: a mail to it never went wrong.
  return found?.status === 404 ? false : found?.status === 200 ? !!found.body.isSuppressed : null;
}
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
