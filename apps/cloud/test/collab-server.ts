/* The real server for the app's collaboration test (`pm-compat-runner`'s `tests/collaboration.rs`), on a database and
   buckets that live as long as this process. Prints its address as one line of JSON, and ends when its stdin does, so
   a test that dies leaves nothing running.

   What a person would do somewhere else is under `/test/`, each a POST with JSON:
   - people { name, plan? }: an account with its session, and no Mac of its own yet
   - code { email }: the newest six digits mailed to it
   - team { name, owner, members }: account ids; a workspace on Aero
   - plan { workspaceId, person, plan? }: that plan from now on, or none
   - week { person }: the days a Mac let in by email waits have passed, by account id
   - spoil { path, times, how }: the next `times` answers to paths holding `path` are wrong: `bytes` (one is changed),
     `cut` (they stop half way) or `busy` (503, and nothing was done) */
import { createApp } from '../src/app';
import { personKeys, publishers, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { user } from '../src/db/auth-schema';
import { and, eq, isNotNull } from 'drizzle-orm';
import { pgliteData } from './db';
import { type FakeEmail, makeEnv } from './env';
import { seedSession } from './helpers';
import { FakeLive, type Line } from './live';

const data = await pgliteData(), env = makeEnv(data), app = createApp({ data: () => data }), live = new FakeLive();
env.LIVE = live as unknown as DurableObjectNamespace;
const DAY = 86_400_000;
const subscribe = (userId: string, plan: string, workspaceId: string) => data.db.insert(subscriptions).values({
  id: `sub_${workspaceId}`, userId, workspaceId, stripeCustomerId: `cus_${workspaceId}`, stripePriceId: 'price', plan, status: 'active',
  currentPeriodStart: new Date(Date.now() - DAY), currentPeriodEnd: new Date(Date.now() + DAY), stripeUpdatedAt: new Date(),
});

let spoiled: Array<{ path: string; times: number; how: 'bytes' | 'cut' | 'busy' }> = [];
const helpers: Record<string, (body: any) => Promise<unknown>> = {
  async people({ name, plan }) {
    const { id, workspaceId, token } = await seedSession(data, env, `${name}@example.com`);
    await data.db.update(user).set({ name }).where(eq(user.id, id));
    await data.db.insert(publishers).values({ handle: `${name.toLowerCase()}-h`, userId: id });
    if (plan) await subscribe(id, plan, workspaceId);
    return { id, name, email: `${name}@example.com`, workspaceId, token };
  },
  async code({ email }) {
    const mail = (env.EMAIL as unknown as FakeEmail).outbox.filter((message) => message.to.toLowerCase() === email.toLowerCase()).at(-1);
    return { code: mail?.text.match(/\b\d{6}\b/)?.[0] };
  },
  async team({ name, owner, members }) {
    const [made] = await data.db.insert(workspaces).values({ name }).returning(), workspaceId = made!.id;
    await data.db.insert(workspaceMembers).values([{ workspaceId, userId: owner, role: 'owner' }, ...members.map((userId: string) => ({ workspaceId, userId, role: 'member' }))]);
    await subscribe(owner, 'aero', workspaceId);
    return { id: workspaceId };
  },
  async plan({ workspaceId, person, plan }) {
    await data.db.delete(subscriptions).where(eq(subscriptions.workspaceId, workspaceId));
    if (plan) await subscribe(person, plan, workspaceId);
    return {};
  },
  async week({ person }) {
    await data.db.update(personKeys).set({ usableAt: new Date() }).where(and(eq(personKeys.userId, person), isNotNull(personKeys.usableAt)));
    return {};
  },
  async spoil(what) { spoiled.push(what); return {}; },
};

const server = Bun.serve<Line>({
  port: 0,
  hostname: '127.0.0.1',
  maxRequestBodySize: 512 * 1024 * 1024,
  // The app's lines are real, on the objects' stand-in.
  websocket: {
    open(socket) { socket.data.opened = socket; },
    message(socket) { live.spoke(socket.data); },
    close({ data: line }) { line.readyState = WebSocket.CLOSED; },
  },
  async fetch(request, server) {
    const path = new URL(request.url).pathname;
    if (path.startsWith('/test/')) return Response.json(await helpers[path.slice(6)]!(await request.json()));
    const wrong = spoiled.find((one) => one.times > 0 && path.includes(one.path));
    if (wrong) wrong.times--;
    if (wrong?.how === 'busy') return Response.json({ error: { code: 'internal' } }, { status: 503 });
    const answer = await app.fetch(request, env);
    if (answer.status === 101) return server.upgrade(request, { data: live.last! }) ? undefined : new Response(null, { status: 426 });
    if (!wrong) return answer;
    const bytes = new Uint8Array(await answer.arrayBuffer());
    if (wrong.how === 'bytes' && bytes.length) bytes[bytes.length >> 1]! ^= 1;
    return new Response(wrong.how === 'cut' ? bytes.subarray(0, bytes.length >> 1) : bytes, { status: answer.status, headers: answer.headers });
  },
});
console.log(JSON.stringify({ origin: `http://127.0.0.1:${server.port}` }));
await Bun.stdin.text();
process.exit(0);
