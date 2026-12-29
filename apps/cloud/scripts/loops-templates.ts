/* Creates or updates the two templates every mail goes through (emails/*.lmx) at Loops, publishes them, and prints their ids
   for wrangler.jsonc. Running it again keeps the ids. Loops has no test mode: what it publishes is what goes out next.

   LOOPS_API_KEY=… bun run loops:templates [--staging]          (the sending domain must be verified at Loops first)

   Staging has a pair of its own there, whose ids go in loops.json in its folder (README, "Staging"). */
import { loopsBase } from '../src/email';

/** A mail comes from `sign-in@` the domain set up at Loops, mail.trypowermove.com. */
export const TEMPLATES = [
  { env: 'LOOPS_CODE_TEMPLATE', name: 'Powermove: a code', file: 'code.lmx' },
  { env: 'LOOPS_MESSAGE_TEMPLATE', name: 'Powermove: a message', file: 'message.lmx' },
] as const;
const ENVELOPE = { subject: '{data.subject}', previewText: '{data.preview}', fromEmail: 'sign-in', replyToEmail: 'hello@iterative.computer', languageCode: 'en', emailFormat: 'styled' };

interface Template { id: string; name: string; draftEmailMessageId: string | null; draftEmailMessageContentRevisionId: string | null }
export async function publishTemplates(key: string, base = loopsBase()!, from: 'Powermove' | 'Powermove Staging' = 'Powermove'): Promise<{ env: string; id: string; made: boolean }[]> {
  const call = async <T>(method: string, path: string, body?: unknown): Promise<T> => {
    const response = await fetch(`${base}${path}`, { method, headers: { Authorization: `Bearer ${key}`, 'Content-Type': 'application/json' }, ...(body !== undefined && { body: JSON.stringify(body) }), signal: AbortSignal.timeout(30_000) });
    if (!response.ok) throw new Error(`${method} ${path}: ${response.status} ${await response.text()}`);
    return response.json() as Promise<T>;
  };
  const existing: Template[] = [];
  for (let cursor: string | null = ''; cursor !== null;) {
    const page: { data: Template[]; pagination: { nextCursor: string | null } } = await call('GET', `/transactional-emails?perPage=50${cursor && `&cursor=${encodeURIComponent(cursor)}`}`);
    existing.push(...page.data); cursor = page.pagination.nextCursor;
  }
  const ready: { env: string; id: string; made: boolean }[] = [];
  for (const { env, name: ours, file } of TEMPLATES) {
    const name = ours.replace('Powermove', from);
    const same = existing.filter((one) => one.name === name);
    if (same.length > 1) throw new Error(`Loops has ${same.length} templates called “${name}”: keep the one whose id is in use.`);
    const draft = await call<Template>('POST', same[0] ? `/transactional-emails/${same[0].id}/draft` : '/transactional-emails', same[0] ? undefined : { name });
    const { warnings = [] } = await call<{ warnings?: unknown[] }>('POST', `/email-messages/${draft.draftEmailMessageId}`, {
      ...ENVELOPE, fromName: from, expectedRevisionId: draft.draftEmailMessageContentRevisionId, lmx: await Bun.file(new URL(`../emails/${file}`, import.meta.url)).text(),
    });
    // Something in the file Loops doesn't know and left out: what is published stays as it was.
    if (warnings.length) throw new Error(`${file}: ${JSON.stringify(warnings)}`);
    ready.push({ env, id: draft.id, made: !same[0] });
  }
  for (const { id } of ready) await call('POST', `/transactional-emails/${id}/publish`);
  return ready;
}

if (import.meta.main) {
  const key = process.env.LOOPS_API_KEY;
  if (!key) throw new Error('Set LOOPS_API_KEY.');
  for (const { env, id, made } of await publishTemplates(key, undefined, process.argv.includes('--staging') ? 'Powermove Staging' : 'Powermove')) console.log(`${env}=${id}   (${made ? 'created' : 'updated'})`);
}
