import { encodeCommit, encodeLoose, encodeTree, hashObject, sha256Hex, type GitObjectType, type TreeEntry } from '@powermove/registry/git';
import { LINE_IDENTITY, PERSON_HEADER, type PersonAction, type PersonSubject } from '@powermove/registry/wire';
import { eq } from 'drizzle-orm';
import { createApp } from '../src/app';
import type { Data } from '../src/db/client';
import { user } from '../src/db/auth-schema';
import { personKeys, projectGuests, projects, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { afterwards, makeEnv } from './env';
import { seedSession } from './helpers';
import { mac } from './people-helpers';

/** The avatar an account has, as the server sends it next to the name. */
export const avatarOf = async (data: Data, id: string) => (await data.db.select({ avatar: user.avatar }).from(user).where(eq(user.id, id)))[0]!.avatar;
export const bytesOf = (text: string) => new TextEncoder().encode(text);
export interface Obj { sha: string; type: GitObjectType; body: Uint8Array }
export async function object(type: GitObjectType, body: Uint8Array): Promise<Obj> { return { sha: await hashObject(type, body), type, body }; }

export type Files = Record<string, string | Uint8Array>;
/** The folder these paths make: its tree, and every object under it. */
export async function folder(files: Files): Promise<{ tree: string; objects: Obj[] }> {
  const objects: Obj[] = [], entries: TreeEntry[] = [], inside = new Map<string, Files>();
  for (const [path, content] of Object.entries(files)) {
    const slash = path.indexOf('/');
    if (slash > 0) { const name = path.slice(0, slash); inside.set(name, { ...inside.get(name), [path.slice(slash + 1)]: content }); continue; }
    const blob = await object('blob', typeof content === 'string' ? bytesOf(content) : content);
    objects.push(blob); entries.push({ mode: '100644', name: path, sha: blob.sha });
  }
  for (const [name, under] of inside) { const made = await folder(under); objects.push(...made.objects); entries.push({ mode: '40000', name, sha: made.tree }); }
  const tree = await object('tree', encodeTree(entries));
  return { tree: tree.sha, objects: [...objects, tree] };
}
export interface Made { commit: string; tree: string; objects: Obj[] }
const saved = { name: 'Someone', email: 'someone@example.com', time: 1, tz: '+0000' };
export async function commitOf(files: Files, parents: string[] = [], who: typeof saved = saved, message = 'Saved'): Promise<Made> {
  const { tree, objects } = await folder(files), commit = await object('commit', encodeCommit({ tree, parents, author: who, committer: who, message }));
  return { commit: commit.sha, tree, objects: [...objects, commit] };
}
/** A version on an extension's line. */
export const lineOf = (files: Files, parents: string[] = []) => commitOf(files, parents, LINE_IDENTITY, 'Version');
export const extensionId = (n: number) => `ext_${n.toString(16).padStart(8, '0')}-0000-4000-8000-000000000000`;

export async function objectForm(objects: Obj[]): Promise<FormData> {
  const form = new FormData();
  for (const { sha, type, body } of objects) form.append(sha, new Blob([new Uint8Array(await encodeLoose(type, body))], { type: 'application/x-git-loose-object' }), 'object');
  return form;
}
export async function mediaForm(files: Uint8Array[]): Promise<FormData> {
  const form = new FormData();
  for (const bytes of files) form.append(await sha256Hex(bytes), new Blob([new Uint8Array(bytes)]), 'file');
  return form;
}

/** A team on Aero, `owner` and `member`, with two projects; `guest` in the first, `stranger` in nothing. */
export async function studio(data: Data) {
  const env = makeEnv(data), app = createApp({ data: () => ({ ...data, end: async () => {} }) }), { db } = data, { ctx, done } = afterwards();
  const person = async (name: string) => {
    const { id, headers, sessionId } = await seedSession(data, env, `${name}@example.com`);
    const request = (method: string, path: string, body?: unknown, more: Record<string, string> = {}) => app.request(path, {
      method, headers: { ...headers, ...(body !== undefined && !(body instanceof FormData) && !(body instanceof Uint8Array) && { 'content-type': 'application/json' }), ...more },
      body: body === undefined ? undefined : body instanceof FormData ? body : body instanceof Uint8Array ? new Blob([new Uint8Array(body)]) : JSON.stringify(body),
    }, env, ctx);
    const key = await mac();
    const [made] = await db.insert(personKeys).values({ userId: id, sessionId, name: `${name}'s Mac`, publicKey: key.publicKey, syncKey: key.syncKey, usableAt: new Date(Date.now() - 1000) }).returning();
    /** The answer's status and JSON, for whatever holds the sign-in. */
    const bare = async (method: string, path: string, body?: unknown, more?: Record<string, string>) => {
      const response = await request(method, path, body, more), text = await response.text();
      return { status: response.status, body: (text ? JSON.parse(text) : null) as any };
    };
    /** The same from the app on their Mac, which signs what it moves. */
    const ask = async (method: string, path: string, body?: unknown, more?: Record<string, string>) =>
      bare(method, path, body, { .../\/(push|restart)$/.test(path) && await key.moves(id, method, path, body), ...more });
    /** As `ask`, with the person's own yes to `action` on `subject`. */
    const signed = async (action: PersonAction, subject: PersonSubject, method: string, path: string, body?: unknown, more?: Record<string, string>) => {
      const { body: { id: challenge, message } } = await ask('POST', '/v2/person/challenges', { action, subject });
      return ask(method, path, body, { [PERSON_HEADER]: `${made!.id}.${challenge}.${await key.sign(message)}`, ...more });
    };
    /** Pushes, with a yes to every extension the push says a team would newly read. */
    const push = async (project: string, body: { extensions?: { id: string; from: string | null; to: string }[]; [key: string]: unknown }) => {
      const path = `/v2/projects/${project}/push`, answer = await ask('POST', path, body), extensions = answer.body?.error?.code === 'person_required' && answer.body.error.extensions;
      if (!extensions) return answer;
      const [at] = await db.select({ workspaceId: projects.workspaceId }).from(projects).where(eq(projects.id, project));
      return signed('share_extension', { workspaceId: at!.workspaceId, extensions }, 'POST', path, body);
    };
    return { id, name, headers, request, bare, ask, signed, push, mac: { ...key, id: made!.id }, send: async (project: string, objects: Obj[]) => ask('POST', `/v2/projects/${project}/objects`, await objectForm(objects)) };
  };
  const owner = await person('owner'), member = await person('member'), guest = await person('guest'), stranger = await person('stranger');
  const [workspace] = await db.insert(workspaces).values({ name: 'Studio' }).returning();
  await db.insert(workspaceMembers).values([{ workspaceId: workspace!.id, userId: owner.id, role: 'owner' }, { workspaceId: workspace!.id, userId: member.id, role: 'member' }]);
  const day = 86_400_000, now = Date.now();
  await db.insert(subscriptions).values({ id: 'sub', userId: owner.id, workspaceId: workspace!.id, stripeCustomerId: 'cus', stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: new Date(now - day), currentPeriodEnd: new Date(now + day), stripeUpdatedAt: new Date() });
  const [film, other] = await db.insert(projects).values(['film', 'other'].map((name) => ({ documentId: name, name, workspaceId: workspace!.id, createdBy: owner.id }))).returning();
  await db.insert(projectGuests).values({ projectId: film!.id, userId: guest.id });
  return { env, app, done, owner, member, guest, stranger, workspace: workspace!.id, film: film!.id, other: other!.id, person };
}
/** Sends a version's objects and pushes it. */
export async function pushed(who: Studio['owner'], project: string, from: string | null, made: Made, more: { extensions?: { id: string; extensionId: string; from: string | null; to: string }[]; also?: Obj[]; withhold?: boolean; driveMedia?: { sha256: string; size: number }[] } = {}) {
  const { also = [], ...rest } = more, sent = await who.send(project, [...made.objects, ...also]);
  if (sent.status !== 200 || sent.body.rejected.length) throw new Error(`not sent: ${JSON.stringify(sent)}`);
  return who.push(project, { from, to: made.commit, ...rest });
}
/** An extension's folder. */
export const source = (extensionId: string, code: string, dependsOn?: string[]): Files => ({ 'manifest.json': JSON.stringify({ id: extensionId, name: extensionId, version: '1.0.0', apiVersion: 4, ...(dependsOn && { dependsOn }) }), 'index.js': code });
/** An `extensions.lock` of these. */
export const lock = (entries: Record<string, { id: string; tree: string; held?: { base: string | null } }>): Files => ({ 'extensions.lock': JSON.stringify({ extensions: entries }) });
/** What a render is asked for with. */
export const settings = {
  format: { kind: 'hevc', tenBit: true, container: 'mp4' }, alpha: 'none', quality: 'high', size: { width: 1920, height: 1080 }, frameRate: { num: 24, den: 1 }, range: { start: 0, end: 705_600_000 },
  audio: true, motionBlur: true, color: { kind: 'rec709Broadcast' }, precision: 'float16', dither: true, draftFromProxies: false, delivery: { hideCaptions: false, withoutDolbyVision: false },
};
export type Studio = Awaited<ReturnType<typeof studio>>;
