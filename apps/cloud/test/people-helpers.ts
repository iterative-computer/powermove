import { sha256Hex } from '@powermove/registry/git';
import { LIBRARY_MAC_HEADER, PERSON_HEADER, type PersonAction, type PersonSubject, type WorkspaceDto } from '@powermove/registry/wire';
import { createApp } from '../src/app';
import { base64url } from '../src/base64url';
import type { Data } from '../src/db/client';
import { user } from '../src/db/auth-schema';
import { personKeys, publishers, subscriptions, workspaces } from '../src/db/schema';
import { eq } from 'drizzle-orm';
import { test } from 'bun:test';
import { withData } from './db';
import { afterwards, type FakeEmail, makeEnv } from './env';
import { seedSession } from './helpers';

/** A Mac with its two keys, as the app makes them in the Secure Enclave. */
export async function mac() {
  const [person, sync] = await Promise.all([1, 2].map(() => crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']) as Promise<CryptoKeyPair>)) as [CryptoKeyPair, CryptoKeyPair];
  const made = async ({ publicKey }: CryptoKeyPair) => base64url(new Uint8Array(await crypto.subtle.exportKey('raw', publicKey)));
  const signs = (pair: CryptoKeyPair) => async (message: string) => base64url(new Uint8Array(await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, pair.privateKey, new TextEncoder().encode(message))));
  const syncKey = await made(sync);
  return {
    publicKey: await made(person), syncKey, sign: signs(person),
    /** The header that says this Mac of `as` sent exactly this, asking nobody. */
    moves: async (as: string, method: string, path: string, body: unknown, time = Date.now()) =>
      ({ [LIBRARY_MAC_HEADER]: `${syncKey}.${time}.${await signs(sync)(['powermove-mac', '1', as, time, method, path, await sha256Hex(new TextEncoder().encode(JSON.stringify(body)))].join('\n'))}` }),
  };
}
export type Mac = Awaited<ReturnType<typeof mac>> & { id: string };

export type Someone = Awaited<ReturnType<Awaited<ReturnType<typeof cloud>>['someone']>>;
/** The server with people to sign in: `call` answers `[status, body]`. */
export async function cloud(data: Data, perRequest: () => Data = () => data) {
  const env = makeEnv(data), app = createApp({ data: perRequest }), outbox = (env.EMAIL as unknown as FakeEmail).outbox, { ctx, done } = afterwards();
  const request = async (headers: Record<string, string>, method: string, path: string, body?: unknown): Promise<[number, any]> => {
    const res = await app.request(path, { method, headers: { ...headers, 'Content-Type': 'application/json' }, ...(body !== undefined && { body: JSON.stringify(body) }) }, env, ctx);
    const text = await res.text();
    return [res.status, text ? JSON.parse(text) : null];
  };
  /** An account with a handle, its plan, and a Mac that already counts (unless `keyless`). */
  async function someone(name: string, options: { plan?: 'aerolite' | 'aero'; keyless?: boolean } = {}) {
    const session = await seedSession(data, env, `${name}@example.com`), key = await mac();
    await data.db.update(user).set({ name }).where(eq(user.id, session.id));
    await data.db.insert(publishers).values({ handle: `${name}-h`, userId: session.id });
    if (options.plan) await subscribe(session.id, options.plan, session.workspaceId);
    const [own] = await data.db.select().from(workspaces).where(eq(workspaces.defaultOf, session.id));
    const keyId = options.keyless ? '' : (await data.db.insert(personKeys).values({ userId: session.id, sessionId: session.sessionId, name: `${name}'s Mac`, publicKey: key.publicKey, syncKey: key.syncKey, usableAt: new Date(Date.now() - 1000) }).returning())[0]!.id;
    const call = (method: string, path: string, body?: unknown, headers: Record<string, string> = {}) => request({ ...session.headers, ...headers }, method, path, body);
    /** The header a yes to `action` on `subject` travels in, signed on `by`. */
    const proof = async (action: PersonAction, subject: PersonSubject, by: Mac = { ...key, id: keyId }) => {
      const [, asked] = await call('POST', '/v2/person/challenges', { action, subject });
      return { [PERSON_HEADER]: `${by.id}.${asked.id}.${await by.sign(asked.message)}` };
    };
    const signed = async (action: PersonAction, subject: PersonSubject, method: string, path: string, body?: unknown) => call(method, path, body, await proof(action, subject));
    const me = {
      id: session.id, name, email: `${name}@example.com`, own: own!.id, mac: { ...key, id: keyId } as Mac, call, proof, signed,
      invite: async (at: { workspaceId: string; role: 'owner' | 'member' } | { projectId: string }, to: string) => {
        if ('workspaceId' in at) {
          const extensions = ((await call('GET', `/v2/workspaces/${at.workspaceId}`))[1].extensions ?? []).map((one: { id: string }) => one.id);
          return signed('invite', { workspaceId: at.workspaceId, to, role: at.role, extensions }, 'POST', `/v2/workspaces/${at.workspaceId}/invites`, { to, role: at.role, extensions });
        }
        return signed('invite', { projectId: at.projectId, to, extensions: [] }, 'POST', `/v2/projects/${at.projectId}/invites`, { to });
      },
      accept: (inviteId: string) => signed('accept_invite', { inviteId }, 'POST', `/v2/invites/${inviteId}/accept`),
      project: async (name: string, workspaceId = own!.id): Promise<string> => (await call('POST', '/v2/projects', { workspaceId, documentId: `doc-${name}`, name }))[1].id,
      /** Another workspace of theirs, on a plan of its own. */
      team: async (name = 'Studio') => {
        const made = await call('POST', '/v2/workspaces', { name });
        await subscribe(session.id, 'aero', made[1].id);
        return made[1] as WorkspaceDto;
      },
      /** The one made with their account, or `another`, on a plan or none. */
      workspace: async (another: boolean, plan?: 'aerolite' | 'aero'): Promise<string> => {
        const id = another ? (await call('POST', '/v2/workspaces', { name: 'Other' }))[1].id : own!.id;
        if (plan) await subscribe(session.id, plan, id);
        return id;
      },
      plan: async (workspaceId: string, plan: 'aerolite' | 'aero' | null) => {
        await data.db.delete(subscriptions).where(eq(subscriptions.workspaceId, workspaceId));
        if (plan) await subscribe(session.id, plan, workspaceId);
      },
      notices: async (): Promise<string[]> => (await call('GET', '/v2/notices'))[1].items.map((notice: { kind: string }) => notice.kind),
    };
    return me;
  }
  const subscribe = (userId: string, plan: 'aerolite' | 'aero', workspaceId: string) => data.db.insert(subscriptions).values({
    id: `sub_${workspaceId}`, userId, workspaceId, stripeCustomerId: `cus_${workspaceId}`, stripePriceId: 'price', plan, status: 'active',
    currentPeriodStart: new Date(Date.now() - 86400000), currentPeriodEnd: new Date(Date.now() + 86400000), stripeUpdatedAt: new Date(),
  });
  return { env, outbox, request, someone, done };
}
/** A rule for every workspace alike: once in the one made with someone's account, and once in another. */
export const each = (rule: string, run: (data: Data, another: boolean) => Promise<void>) => {
  for (const another of [false, true]) test(`${rule} (${another ? 'another workspace' : 'the one made with the account'})`, () => withData((data) => run(data, another)));
};
/** Puts someone in a project or a workspace by invite, as they would come. */
export async function join(owner: Someone, who: Someone, at: Parameters<Someone['invite']>[0]) {
  const [, sent] = await owner.invite(at, who.email), [status, body] = await who.accept(sent.invite.id);
  if (status !== 200) throw new Error(`join: ${JSON.stringify(body)}`);
}
export const code = (error: [number, any]) => [error[0], error[1]?.error?.code, ...(error[1]?.error?.reason ? [error[1].error.reason] : [])];
