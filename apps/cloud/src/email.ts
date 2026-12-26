/* Transactional email. Email clients strip <style>, SVG and web fonts, so this is
   table layout with inline styles only, in the website's colors. */

import { escapeHtml } from './page';
import { isStaging } from './production';
import { letsIn } from './staging';

const font = "-apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif";

export interface Mail { subject: string; text: string; html: string }

/** The card every mail is. `body` is trusted markup; escape anything user-derived before passing it. */
const frame = (subject: string, preview: string, body: string) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="color-scheme" content="light dark"><meta name="supported-color-schemes" content="light dark"><title>${subject}</title></head>
<body style="margin:0;padding:0;background:#EEEEF1;">
<div style="display:none;max-height:0;overflow:hidden;opacity:0;">${preview}</div>
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="background:#EEEEF1;"><tr><td align="center" style="padding:40px 16px;">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="max-width:440px;">
<tr><td style="background:#FDFDFE;border:1px solid #E3E3E8;border-radius:12px;padding:32px;">
${body}
</td></tr>
<tr><td style="padding:20px 4px 0;font:12px/1.5 ${font};color:#8E9096;">Powermove · trypowermove.com</td></tr>
</table></td></tr></table></body></html>`;
const heading = (text: string) => `<p style="margin:0;font:500 20px/1.3 ${font};letter-spacing:-.02em;color:#1B1D23;">${text}</p>`;
const paragraph = (text: string) => `<p style="margin:8px 0 24px;font:14px/1.5 ${font};color:#5A5C63;">${text}</p>`;
const codeBox = (code: string) => `<div style="padding:18px 0 18px .3em;border-radius:8px;background:#F4F4F6;border:1px solid #E3E3E8;text-align:center;font:600 32px/1 ui-monospace,'SF Mono',Menlo,Consolas,monospace;letter-spacing:.3em;color:#1B1D23;">${code}</div>`;
const small = (text: string) => `<p style="margin:24px 0 0;font:13px/1.5 ${font};color:#7A7C82;">${text}</p>`;

/** The one-time sign-in code. `otp` is server-generated digits, never user input. */
export function otpEmail(otp: string): Mail {
  const subject = 'Your Powermove sign-in code';
  const text = `Your Powermove sign-in code is ${otp}. It expires in 5 minutes. If you didn't ask for this, ignore it.`;
  return { subject, text, html: frame(subject, `Your code is ${otp}. It expires in 5 minutes.`, [
    heading('Your sign-in code'), paragraph('Enter this code in Powermove to finish signing in.'), codeBox(otp),
    small('It expires in 5 minutes. If you didn’t ask for this, you can safely ignore this email.'),
  ].join('\n')) };
}

/** A name someone typed, for a mail to someone else: short, and nothing a mail app would turn into a link. */
const plain = (name: string) => {
  const line = name.replace(/[\p{C}\s]+/gu, ' ').trim();
  return (line.length > 60 ? `${line.slice(0, 59)}…` : line).replace(/[.:/@]/g, (mark) => `${mark}\u2060`);
};

/** The code that lets a Mac speak for the account's person (person.ts). */
export function macCodeEmail(code: string, mac: string, wait: string | null): Mail {
  const subject = 'Your Powermove approval code';
  const what = `Enter this code in Powermove on “${plain(mac)}”${wait ? `. ${wait} later, that Mac` : ' and that Mac'} can approve invites and sharing for you, with Touch ID or its password, and keeps your extensions the same as on your other Macs.`;
  const warning = 'It expires in 10 minutes. Type it in yourself: never give it to anyone, or to an agent. If you didn’t ask for it, someone else may be signed in to your account.';
  return { subject, text: `${what}\n\n${code}\n\n${warning}`, html: frame(subject, 'It expires in 10 minutes.', [heading('Your approval code'), paragraph(escapeHtml(what)), codeBox(code), small(warning)].join('\n')) };
}

/** Any other message: a line of heading, a few of text, and maybe one button. Everything passed in is escaped. */
export function messageEmail(subject: string, lines: string[], button?: { label: string; url: string }): Mail {
  return {
    subject, text: [...lines, ...(button ? [`${button.label}: ${button.url}`] : [])].join('\n\n'),
    html: frame(escapeHtml(subject), escapeHtml(lines[0]!), [
      heading(escapeHtml(subject)), ...lines.map((line) => paragraph(escapeHtml(line))),
      ...(button ? [`<a href="${escapeHtml(button.url)}" style="display:inline-block;padding:10px 18px;border-radius:6px;background:#F0580A;color:#FFFFFF;font:500 14px/1.4 ${font};text-decoration:none;">${escapeHtml(button.label)}</a>`] : []),
    ].join('\n')),
  };
}

export const inviteEmail = (from: { name: string; email: string }, to: { workspace: string } | { project: string }, url: string): Mail => {
  const what = 'project' in to ? `the project “${plain(to.project)}”` : `the workspace “${plain(to.workspace)}”`;
  return messageEmail('You’re invited to work together in Powermove', [
    `${from.name.trim() ? `${plain(from.name)} (${from.email})` : from.email} invited you to ${what}.`,
    'Open Powermove and sign in with this address to answer. The invite is for you alone and expires in 7 days. Accept only if you know them: extensions they share can read your files and run programs.',
  ], { label: 'Open Powermove', url });
};

export const projectGoneEmail = (project: string): Mail => messageEmail('A project shared with you is gone', [
  `The owner of “${plain(project)}” closed their Powermove account, so you can’t push or pull it any more.`, 'What is on your Mac stays there.',
]);

/** A reminder that footage is about to go. `why`: no plan holds it any more, or what was paid for past the plan runs out. */
export const footageEndingEmail = (workspace: string, { why, on, bytes, owner }: { why: 'plan' | 'extra'; on: Date; /** Null for a guest, who isn't to know. */ bytes: number | null; owner: boolean }): Mail => {
  const day = dayOf(on), amount = bytes === null ? '' : bytes < 1e9 ? `${Math.max(1, Math.round(bytes / 1e6))} MB` : `${Math.round(bytes / 1e9)} GB`;
  return messageEmail(`Footage in “${plain(workspace)}” leaves the cloud on ${day}`, [
    why === 'plan' ? `“${plain(workspace)}” stores more than its plan covers.` : `The extra storage “${plain(workspace)}” paid for runs out, and nothing renews it.`,
    `From ${day} we’ll take ${amount && `${amount} of `}footage out of the cloud, files only old versions use first. Until then, open its projects in Powermove to download what you need.`,
    'Edits, their history and extensions stay in the cloud, and nothing on your Mac changes.',
    owner ? 'To keep the footage in the cloud, open Settings in Powermove and choose a plan, or fix the payment.' : 'An owner can keep it in the cloud by paying for it in Settings.',
  ]);
};
const dayOf = (date: Date) => date.toLocaleDateString('en-US', { month: 'long', day: 'numeric', timeZone: 'UTC' });

/** Hands a mail to the sender; whether it was taken. Staging writes to nobody but its own people, whatever it is about. */
export async function deliver(env: CloudflareBindings, to: string, mail: Mail): Promise<boolean> {
  if (!letsIn(env, to)) return false;
  if (env.DEV_LOG_OTP === '1') { console.log(`Mail for ${to}: ${mail.text}`); return true; }
  // Staging's made-up people have addresses no mail can reach: one that bounced would count against the domain production sends from.
  if (isStaging(env) && /\.invalid$/i.test(to.trim())) return true;
  if (!env.EMAIL) { console.error('email delivery unavailable'); return false; }
  try {
    await env.EMAIL.send({ to, from: env.EMAIL_FROM, ...mail });
    return true;
  } catch (error) {
    console.error('email send failed', (error as { code?: string }).code ?? 'UNKNOWN');
    return false;
  }
}
