/* A studio that renders in the cloud: `sync-fixture`'s, on made-up prices and a made-up provider, with credits to spend. */
import { eq, isNotNull } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import type { Data } from '../src/db/client';
import { cloudAttempts, cloudFiles, cloudRenders, creditLedger, subscriptions } from '../src/db/schema';
import { tick } from '../src/cloud/drive';
import { driveSubject } from '../src/sync/renders';
import { usage } from '../src/storage';
import { periodBalance, extraBalance } from '../src/billing/ledger';
import { setClock } from './db';
import { seedAdmin } from './helpers';
import { FakeDoor, film, machine } from './machines';
import { CREDIT_NANO_USD } from './pricing';
import { bytesOf, mediaForm, settings, studio as team, type Studio as Team } from './sync-fixture';

const DAY = 86_400_000;
export const ENGINE = '2.2.0+abc';
/** Ten seconds of drawing are a credit. A second of film at one a frame is thought to take 34 s, may take 102, and costs 11 at most. */
export const PRICES = {
  version: 'test', on: true, engines: { [ENGINE]: 'image-1', '1.0.0+old': null } as Record<string, string | null>, drawnNano: CREDIT_NANO_USD / 10, machineNano: 1000,
  estimate: { start: 10, megapixel: 0.01, share: 1, margin: 3 },
  limits: { machines: 3, workspace: 2, person: 4, seconds: 7200, dayNano: 1e9, workspaceDayNano: 5e8 }, free: { seconds: 600, together: 3, paybacks: 2 },
};
export const MOST = 11;
type Person = Team['owner'];

export async function studio(data: Data) {
  const s = await team(data), { env, workspace } = s, door = new FakeDoor(), { db } = data;
  const prices = structuredClone(PRICES), priced = (change: (prices: typeof PRICES) => void) => { change(prices); env.CLOUD_RENDER = JSON.stringify(prices); };
  priced(() => {});
  env.MACHINES = door;
  /** A plan that goes on for a month, paid for, with so many credits. */
  const paid = async (workspaceId: string, credits: number, id = 'sub') => {
    const start = new Date(Date.now() - DAY), end = new Date(Date.now() + 30 * DAY);
    await db.insert(subscriptions).values({ id, userId: s.owner.id, workspaceId, stripeCustomerId: `cus-${id}`, stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: start, currentPeriodEnd: end, stripeUpdatedAt: new Date() }).onConflictDoUpdate({ target: subscriptions.id, set: { currentPeriodStart: start, currentPeriodEnd: end } });
    await db.insert(creditLedger).values({ workspaceId, userId: s.owner.id, kind: 'grant', idempotencyKey: `invoice:${id}`, credits, periodStart: start, periodEnd: end });
    return { start, end };
  };
  const period = await paid(workspace, 1000);
  const asking = (more: Record<string, unknown> = {}) => ({ workspaceId: workspace, projectId: null, engine: ENGINE, settings, weight: { frameMicros: 1_000_000 }, ...more });
  /** The press: a yes to `yes`, which is what is asked unless a test says otherwise. */
  const press = async (who: Person, more: Record<string, unknown> = {}, yes: Record<string, unknown> = {}) => {
    const asked = { id: crypto.randomUUID() as string, ...asking(), documentId: 'film', commit: null, comp: 'main', extensions: [], maximum: MOST, offCloud: [] as string[], ...more }, named = { ...asked, ...yes };
    const answer = await who.signed('start_cloud_render', { workspaceId: named.workspaceId as string, renderId: named.id, maximum: String(named.maximum), offCloud: await driveSubject(named.offCloud) }, 'POST', '/v2/cloud-renders', asked);
    return { ...answer, id: asked.id, asked };
  };
  const at = (id: string, more = '') => `/v2/cloud-renders/${id}${more}`;
  const naming = async (bytes: Uint8Array[], more: object = {}) => Promise.all(bytes.map(async (one) => ({ sha256: await sha256Hex(one), size: one.length, kind: 'media', once: false, ...more })));
  /** Names files, sends those that are missing, and says that all is there. */
  const send = async (who: Person, id: string, bytes: Uint8Array[], more: object = {}) => {
    const files = await naming(bytes, more), named = await who.ask('POST', at(id, '/files'), { files });
    if (named.status !== 200) return named;
    const missing = new Set<string>(named.body.missing), wanted = bytes.filter((_, i) => missing.has(files[i]!.sha256));
    if (wanted.length) await who.ask('POST', at(id, '/media'), await mediaForm(wanted));
    return who.ask('POST', at(id, '/ready'), { manifest: files[0]!.sha256, files: files.length });
  };
  /** Pressed and sent: it waits for a machine. */
  const waiting = async (who: Person, more: Record<string, unknown> = {}, bytes = [bytesOf(`manifest ${crypto.randomUUID()}`), bytesOf('footage')]) => {
    const { workspaceId, projectId, engine, settings, weight } = { ...asking(), ...more }, now = await who.ask('POST', '/v2/cloud-renders/price', { workspaceId, projectId, engine, settings, weight });
    const pressed = await press(who, { maximum: now.body.maximum, ...more });
    if (pressed.status !== 200) throw new Error(JSON.stringify(pressed));
    const sent = await send(who, pressed.id, bytes);
    if (sent.body?.state !== 'waiting') throw new Error(JSON.stringify(sent));
    return pressed.id;
  };
  /** The driver, which has run without a break unless a test says since when. */
  const go = (since = new Date(0)) => tick(data, env, door, since);
  const row = async (id: string) => (await db.select().from(cloudRenders).where(eq(cloudRenders.id, id)))[0]!;
  const attempts = (id: string) => db.select().from(cloudAttempts).where(eq(cloudAttempts.renderId, id)).orderBy(cloudAttempts.number);
  const later = async (seconds: number) => setClock(data, new Date(Date.now() + seconds * 1000));
  /** The newest machine there is, with its pass. */
  const boot = async () => { const it = await machine((path, init) => Promise.resolve(s.app.request(path, init, env, { waitUntil() {}, passThroughOnException() {}, props: {} } as unknown as ExecutionContext)), door.newest.order); await it.exchange(); return it; };
  /** All a machine does, drawing for so many seconds. */
  const draw = async (seconds: number, frames = film()) => {
    const it = await boot();
    await it.alive('drawing'); await later(seconds); await it.alive('checking', 1000);
    const { id } = await it.send(frames), done = await it.finish(id);
    return { it, upload: id, status: done.status };
  };
  const credits = async (workspaceId = workspace) => {
    const whole = (nano: number) => Math.round(nano / CREDIT_NANO_USD * 100) / 100;
    const plan = await periodBalance(db, workspaceId, period, CREDIT_NANO_USD), extra = await extraBalance(db, workspaceId, CREDIT_NANO_USD);
    return { used: whole(plan.usedNano), held: whole(plan.heldNano), extraUsed: whole(extra.usedNano), extraHeld: whole(extra.heldNano) };
  };
  /** One of us, on the panel. */
  const us = async () => {
    const { headers } = await seedAdmin(data, env, `admin-${crypto.randomUUID()}@example.com`);
    return async (method: string, path: string, body?: unknown) => { const answer = await s.app.request(`/v1/admin${path}`, { method, headers: { ...headers, 'content-type': 'application/json' }, body: body && JSON.stringify(body) } as RequestInit, env); return { status: answer.status, body: answer.status === 204 ? null : await answer.json() as any }; };
  };
  /** The files somebody has; one that is nobody's is only known so that its bytes go. */
  const kept = () => db.select().from(cloudFiles).where(isNotNull(cloudFiles.by));
  return { ...s, door, prices, priced, paid, period, asking, press, at, naming, send, waiting, go, row, attempts, later, boot, draw, credits, us, kept, stored: () => usage(db, workspace) };
}
export type Studio = Awaited<ReturnType<typeof studio>>;
/** An answer's status and its error's code. */
export const said = ({ status, body }: { status: number; body: any }) => [status, body?.error?.code];
