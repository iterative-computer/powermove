/* The open lines of one account's apps (`GET /v1/live`, live.ts), in a Durable Object of the account's own.

   It must sleep: an object that is awake is paid for by the second, one that sleeps with its lines open is not. So the
   lines are the runtime's (`acceptWebSocket`), which also answers the pings that keep them open, and nothing here waits,
   remembers or comes back later. `Lines` is all of the object's state this may use: what isn't in it (storage, alarms,
   `waitUntil`) would wake it or keep it up, and so would a timer, a request of its own or a socket it accepts itself
   (test/live.test.ts looks for those). */

/** All of a DurableObjectState there is here. */
export type Lines = Pick<DurableObjectState, 'acceptWebSocket' | 'getWebSockets'>;
/** What the Worker tells it: the sign-ins that still count, and the messages for them. */
export interface Telling { sessions: string[]; says: string[] }
interface Line { session: string; at: number }

/** One app has one line. More of one sign-in are what a Mac left behind when it slept or changed networks. */
export const PER_SESSION = 3, PER_ACCOUNT = 30;
/** Signed out: the app doesn't come back until it is signed in. After any other close it does. */
export const SIGNED_OUT = 4401, REPLACED = 4000, NOT_HEARD = 1008;

export class Live {
  constructor(private readonly ctx: Lines) {}

  async fetch(request: Request): Promise<Response> {
    const session = request.headers.get('X-Session');
    return session ? this.open(session) : Response.json(this.tell(await request.json() as Telling));
  }

  private lines() {
    return this.ctx.getWebSockets().filter((socket) => socket.readyState === WebSocket.OPEN).map((socket) => ({ socket, ...socket.deserializeAttachment() as Line }));
  }

  private open(session: string): Response {
    const lines = this.lines(), own = lines.filter((line) => line.session === session).sort((a, b) => a.at - b.at);
    if (own.length < PER_SESSION && lines.length >= PER_ACCOUNT) return new Response(null, { status: 429, headers: { 'Retry-After': '60' } });
    for (const { socket } of own.slice(0, Math.max(0, own.length - PER_SESSION + 1))) socket.close(REPLACED, 'replaced');
    const [client, server] = Object.values(new WebSocketPair()) as [WebSocket, WebSocket];
    this.ctx.acceptWebSocket(server);
    server.serializeAttachment({ session, at: Date.now() } satisfies Line);
    return new Response(null, { status: 101, webSocket: client });
  }

  /** Sends to the lines of the sign-ins that count and closes the others; answers with how many are left. */
  private tell({ sessions, says }: Telling): number {
    let open = 0;
    for (const { socket, session } of this.lines()) {
      // One that broke just now is no reason to keep it from the others.
      try {
        if (!sessions.includes(session)) { socket.close(SIGNED_OUT, 'signed out'); continue; }
        for (const one of says) socket.send(one);
        open++;
      } catch { /* It is on its way out. */ }
    }
    return open;
  }

  /** The app has nothing to say here, and each message would wake the object. */
  webSocketMessage(socket: WebSocket) { socket.close(NOT_HEARD, 'nothing is read here'); }
  webSocketClose() {}
  webSocketError() {}
}
