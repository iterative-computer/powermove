/* Loops' API as its documentation describes it, for the tests: sending, and the calls that publish templates. Where the
   documentation doesn't say what happens to a value, this does the worst: values go into the markup as they are, and are
   read once more for variables. */
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TEMPLATES } from '../scripts/loops-templates';

type Node = string | { tag: string; attrs: Record<string, string>; children: Node[] };
type Values = Record<string, unknown>;
interface Message { id: string; revision: string; subject: string; previewText: string; fromName: string; fromEmail: string; replyToEmail: string; lmx: string }
interface Template { id: string; name: string; draft: Message | null; published: Message | null }
export interface Sent { to: string; from: string; replyTo: string; subject: string; preview: string; html: string; text: string; key: string; body: Record<string, unknown> }

const TEXT = ['fontSize', 'lineHeight', 'align', 'blockColor', 'blockBorderRadius', 'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft'];
const HEADINGS = [1, 2, 3].flatMap((n) => ['Color', 'FontSize', 'LineHeight', 'LetterSpacing'].map((what) => `heading${n}${what}`));
/** The tags our templates use, with the attributes Loops knows on them. */
const KNOWN: Record<string, string[]> = {
  Style: ['backgroundColor', 'backgroundXPadding', 'backgroundYPadding', 'bodyColor', 'bodyXPadding', 'bodyYPadding', 'bodyFontFamily', 'bodyFontCategory', 'borderColor', 'borderWidth', 'borderRadius', 'textBaseColor', 'textBaseFontSize', 'textBaseLineHeight', 'textBaseLetterSpacing', 'textLinkColor', ...HEADINGS],
  H1: TEXT, H2: TEXT, H3: TEXT, Paragraph: TEXT, Text: ['textColor'], Strong: ['textColor'], For: ['variable'],
  Image: ['src', 'dynamicSrc', 'notrack', 'alt', 'href', 'width', 'borderRadius', 'borderWidth', 'borderColor', 'align', ...TEXT.slice(3)],
  Section: ['href', 'notrack', 'if', 'ifOperation', 'ifValue', 'blockBorderWidth', 'blockBorderColor', ...TEXT.slice(3)],
  Button: ['href', 'align', 'notrack', 'bgColor', 'textColor', 'borderRadius', 'borderWidth', 'borderColor', 'innerXPadding', 'innerYPadding', 'textFormat', ...TEXT.filter((name) => !['lineHeight'].includes(name))],
};
class Refused extends Error { constructor(readonly status: number, message: string) { super(message); } }

function parse(lmx: string): { nodes: Node[]; warnings: { rule: string; message: string }[] } {
  const root = { tag: '', attrs: {}, children: [] as Node[] }, open = [root as Exclude<Node, string>], warnings: { rule: string; message: string }[] = [];
  let at = 0;
  for (const token of lmx.matchAll(/<(\/?)(\w+)((?:\s+\w+="[^"<]*")*)\s*(\/?)>|[^<]+/g)) {
    if (token.index !== at) break;
    at += token[0].length;
    const [whole, close, tag, attributes, self] = token, top = open.at(-1)!;
    if (!tag) { if (whole.trim()) { if (!/^(H\d|Paragraph|Text|Strong|Button)$/.test(top.tag)) throw new Refused(422, `text in <${top.tag}>`); top.children.push(whole.replace(/\s+/g, ' ')); } continue; }
    if (close) { if (open.pop()!.tag !== tag) throw new Refused(422, `</${tag}>`); continue; }
    if (!KNOWN[tag]) throw new Refused(422, `<${tag}>`);
    const attrs = Object.fromEntries([...attributes!.matchAll(/(\w+)="([^"]*)"/g)].map(([, name, value]) => [name!, value!]));
    for (const name of Object.keys(attrs)) if (!KNOWN[tag].includes(name)) warnings.push({ rule: 'unknown_attr', message: `${tag} ${name}` });
    const node = { tag, attrs, children: [] };
    top.children.push(node);
    if (!self) open.push(node);
  }
  if (at !== lmx.length || open.length !== 1) throw new Refused(422, `at ${at}`);
  return { nodes: root.children, warnings };
}

const escape = (value: string) => value.replace(/&/g, '&amp;').replace(/"/g, '&quot;');
function render(nodes: Node[], values: Values, item: Values = {}): string {
  const once = (text: string, missing: (name: string) => string) => text.replace(/\{data\.(?:\w+\[\]\.)?(\w+)\}/g, (all, name: string) => {
    const value = all.includes('[]') ? item[name] : values[name];
    return typeof value === 'string' ? value : missing(name);
  });
  const fill = (text: string) => once(once(text, (name) => { throw new Refused(400, `Missing data variable: ${name}`); }), () => '');
  return nodes.map((node): string => {
    if (typeof node === 'string') return fill(node);
    const { tag, attrs, children } = node, name = (attrs.if ?? attrs.variable)?.match(/^\{data\.(\w+)\}$/)?.[1];
    if (tag === 'Style' || attrs.if && !values[name!]) return '';
    if (tag === 'For') {
      if (!Array.isArray(values[name!])) throw new Refused(400, `Missing data variable: ${name}`);
      return (values[name!] as Values[]).map((one) => render(children, values, one)).join('');
    }
    return tag === 'Button' ? `<a href="${escape(fill(attrs.href!))}">${render(children, values, item)}</a>\n` : tag === 'Text' || tag === 'Strong' ? render(children, values, item) : `<div>${render(children, values, item)}</div>\n`;
  }).join('');
}
const entities = (html: string) => html.replace(/&#(\d+);/g, (_, code) => String.fromCodePoint(Number(code))).replace(/&(lt|gt|quot|amp);/g, (_, name: 'lt') => ({ lt: '<', gt: '>', quot: '"', amp: '&' })[name]);

export class FakeLoops {
  readonly outbox: Sent[] = [];
  readonly templates: Template[] = [];
  /** Everyone on the newsletter list, by address. */
  readonly audience = new Map<string, { userId?: string; source?: string; firstName?: string; lastName?: string; userGroup?: string; subscribed: boolean }>();
  /** What the list's next calls answer instead. */
  readonly nextContacts: number[] = [];
  /** Every call about the list. */
  readonly contacts: string[] = [];
  /** Every try to send, taken or not. */
  readonly tries: string[] = [];
  /** What the next tries answer instead: a status, or silence. `taken` ones send all the same. */
  readonly next: Array<{ status: number | 'silence'; taken?: boolean }> = [];
  /** Refuses every mail while set. */
  down = false;
  domain = 'mail.trypowermove.com';
  /** Addresses it takes mail for and sends nothing to. */
  readonly blocked = new Set<string>();
  /** How many more blocks it lifts, and every address it was asked to lift one for. None on their free plan. */
  lifts = 100;
  readonly lifted: string[] = [];
  /** What it answers about blocks instead. */
  aboutBlocks: number | 'silence' | null = null;
  private readonly keys = new Set<string>();
  private made = 0;
  constructor(readonly url: string) {}

  private id = (kind: string) => `${kind}_${++this.made}`;
  private message = (from?: Message): Message => ({ ...(from ?? { subject: '', previewText: '', fromName: '', fromEmail: '', replyToEmail: '', lmx: '' }), id: this.id('message'), revision: this.id('revision') });
  /** A template as `loops:templates` would have published it. */
  publish(name: string, lmx: string): string {
    const published = { ...this.message(), subject: '{data.subject}', previewText: '{data.preview}', fromName: 'Powermove', fromEmail: 'sign-in', replyToEmail: '', lmx };
    this.templates.push({ id: this.id('template'), name, draft: null, published });
    return this.templates.at(-1)!.id;
  }

  async answer(request: Request): Promise<Response> {
    const path = new URL(request.url).pathname.replace('/api/v1', ''), body = await request.json().catch(() => ({})) as any;
    try {
      if (request.method === 'POST' && path === '/transactional') return await this.send(request, body);
      if (/^\/contacts\/(create|update|delete)$/.test(path)) return this.contact(path, body);
      if (path === '/contacts/suppression') return await this.block(request, new URL(request.url).searchParams.get('email') ?? '');
      return Response.json(this.content(request.method, path, new URL(request.url).searchParams, body), { status: request.method === 'POST' && path === '/transactional-emails' ? 201 : 200 });
    } catch (error) {
      if (error instanceof Refused) return Response.json({ success: false, message: error.message }, { status: error.status });
      throw error;
    }
  }

  private contact(path: string, { email, userId, source, firstName, lastName, userGroup, ...rest }: any): Response {
    this.contacts.push(`${path.split('/')[2]} ${email ?? userId}`);
    const status = this.nextContacts.shift();
    if (status) throw new Refused(status, `Not now for ${email}`);
    if (Object.keys(rest).length) throw new Refused(400, 'Unknown field');
    const there = [...this.audience].find(([address, one]) => address === email || (userId && one.userId === userId))?.[0];
    if (path === '/contacts/delete') { if (!there) throw new Refused(404, 'This userId was not found.'); this.audience.delete(there); return Response.json({ success: true, message: 'Contact deleted' }); }
    if (!/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(email)) throw new Refused(400, 'Invalid email');
    const said = Object.fromEntries(Object.entries({ userId, source, firstName, lastName, userGroup }).filter(([, value]) => value !== undefined));
    if (Object.values(said).some((value) => typeof value !== 'string')) throw new Refused(400, 'Not a string');
    if (path === '/contacts/update') {
      // By either; what isn't said stays, and whoever unsubscribed stays unsubscribed.
      const one = there ? this.audience.get(there)! : { subscribed: true };
      if (there && there !== email) this.audience.delete(there);
      this.audience.set(email, { ...one, ...said });
      return Response.json({ success: true, id: this.id('contact') });
    }
    if (there) throw new Refused(409, 'Email or userId is already in your audience.');
    this.audience.set(email, { ...said, subscribed: true });
    return Response.json({ success: true, id: this.id('contact') });
  }
  private async block(request: Request, email: string): Promise<Response> {
    if (this.aboutBlocks === 'silence') await new Promise((resolve) => request.signal.addEventListener('abort', resolve));
    if (this.aboutBlocks) throw new Refused(Number(this.aboutBlocks) || 500, `Not now for ${email}`);
    const removalQuota = () => ({ limit: 100, remaining: this.lifts }), isSuppressed = this.blocked.has(email);
    if (request.method === 'GET') { if (!isSuppressed) throw new Refused(404, 'Contact not found.'); return Response.json({ contact: { id: 'contact', email, userId: null }, isSuppressed, removalQuota: removalQuota() }); }
    this.lifted.push(email);
    if (!isSuppressed || !this.lifts) throw new Refused(400, 'Contact is not suppressed.');
    this.blocked.delete(email); this.lifts--;
    return Response.json({ success: true, message: 'Email removed from suppression list.', removalQuota: removalQuota() });
  }
  private async send(request: Request, body: any): Promise<Response> {
    const key = request.headers.get('Idempotency-Key') ?? '', how = this.next.shift();
    this.tries.push(key);
    if (key && this.keys.has(key)) throw new Refused(409, `Request with idempotency key ${key} has already been processed.`);
    if (key) this.keys.add(key);
    if (this.down) throw new Refused(400, `Can't send to ${body.email}`);
    if (!how || how.taken) this.take(key, body);
    if (how?.status === 'silence') await new Promise((resolve) => request.signal.addEventListener('abort', resolve));
    return how ? Response.json({ success: false, message: `Not now for ${body.email}` }, { status: how.status === 'silence' ? 500 : how.status }) : Response.json({ success: true, emailId: this.id('email') });
  }
  private take(key: string, { email, transactionalId, dataVariables, addToAudience, ...rest }: any) {
    if (Object.keys(rest).length) throw new Refused(400, 'Unknown field');
    if (key.length > 100) throw new Refused(400, 'Idempotency key too long');
    const message = this.templates.find(({ id }) => id === transactionalId)?.published;
    if (!message) throw new Refused(404, 'Transactional email not found');
    if (this.blocked.has(email)) return;
    const fill = (text: string) => render([text], dataVariables), html = render(parse(message.lmx).nodes, dataVariables);
    this.outbox.push({ to: email, from: `${message.fromName} <${message.fromEmail}@${this.domain}>`, replyTo: message.replyToEmail, subject: fill(message.subject), preview: fill(message.previewText), html,
      text: entities(html.replace(/<a href="([^"]*)">([^<]*)<\/a>/g, '$2: $1').replace(/<[^>]*>/g, '')).trim(), key, body: { email, transactionalId, dataVariables, ...(addToAudience !== undefined && { addToAudience }) } });
    if (addToAudience) this.audience.set(email, { subscribed: true });
  }

  private content(method: string, path: string, query: URLSearchParams, body: any): unknown {
    const shown = ({ id, name, draft, published }: Template) => ({ id, name, draftEmailMessageId: draft?.id ?? null, draftEmailMessageContentRevisionId: draft?.revision ?? null, publishedEmailMessageId: published?.id ?? null });
    if (path === '/transactional-emails') {
      if (method === 'POST') { this.templates.push({ id: this.id('template'), name: body.name, draft: this.message(), published: null }); return shown(this.templates.at(-1)!); }
      const per = Number(query.get('perPage') ?? 20), from = Number(query.get('cursor') ?? 0), more = from + per < this.templates.length;
      return { success: true, pagination: { nextCursor: more ? String(from + per) : null }, data: this.templates.slice(from, from + per).map(shown) };
    }
    const [, kind, id, action] = path.split('/');
    if (kind === 'email-messages') {
      const draft = this.templates.find((one) => one.draft?.id === id)?.draft;
      if (!draft) throw new Refused(404, 'Email message not found');
      const { expectedRevisionId, languageCode, emailFormat: _, ...fields } = body;
      if (languageCode) throw new Refused(400, 'Translations are not enabled for this team.');
      if (expectedRevisionId !== draft.revision) throw new Refused(409, 'Stale revision');
      if (fields.fromEmail?.includes('@')) throw new Refused(400, 'fromEmail');
      const { warnings } = parse(fields.lmx);
      Object.assign(draft, fields, { revision: this.id('revision') });
      return { emailMessageId: draft.id, contentRevisionId: draft.revision, ...(warnings.length && { warnings }) };
    }
    const template = this.templates.find((one) => one.id === id);
    if (kind !== 'transactional-emails' || !template) throw new Refused(404, 'Transactional email not found');
    if (action === 'draft') { template.draft ??= this.message(template.published ?? undefined); return shown(template); }
    if (action !== 'publish') throw new Refused(404, path);
    if (!template.draft) throw new Refused(409, 'No draft');
    template.published = template.draft; template.draft = null;
    return shown(template);
  }
}

const accounts = new Map<string, FakeLoops>();
let server: ReturnType<typeof Bun.serve> | undefined;
/** An account at Loops by a key of its own; all of a test process share one server. */
export function loopsAccount(): { key: string; loops: FakeLoops } {
  if (!server) {
    server = Bun.serve({ port: 0, hostname: '127.0.0.1', idleTimeout: 60, fetch: (request) => accounts.get(request.headers.get('Authorization') ?? '')?.answer(request) ?? Response.json({ success: false, message: 'Invalid API key' }, { status: 401 }) });
    server.unref();
  }
  const key = `loops_${accounts.size + 1}`, loops = new FakeLoops(`http://127.0.0.1:${server.port}`);
  accounts.set(`Bearer ${key}`, loops);
  return { key, loops };
}
const lmx = TEMPLATES.map(({ file }) => readFileSync(resolve(import.meta.dir, '../emails', file), 'utf8'));
/** What a Worker needs to send through an account that has our templates. */
export function mailSettings() {
  const { key, loops } = loopsAccount();
  const [code, message] = TEMPLATES.map(({ name }, n) => loops.publish(name, lmx[n]!));
  return { LOOPS_API_KEY: key, LOOPS_API_BASE: loops.url, LOOPS_CODE_TEMPLATE: code!, LOOPS_MESSAGE_TEMPLATE: message! };
}
/** The account a Worker sends through. */
export const loopsOf = (env: CloudflareBindings): FakeLoops => accounts.get(`Bearer ${env.LOOPS_API_KEY}`)!;
