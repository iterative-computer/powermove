/* A stand-in for the LIVE Durable Objects. They sleep whenever nobody talks to them: each request gets a new instance over
   the lines the runtime kept, so what one remembers is gone by the next. */
import { Live, type Lines } from '../src/live-object';

/** The server's end of a line. `opened` is told what is sent on it, as the app would be. */
export class Line {
  readyState: number = WebSocket.OPEN;
  readonly sent: string[] = [];
  closed: number | null = null;
  opened: { send(text: string): void; close(code: number, reason: string): void } | null = null;
  /** The network dropped it, and nobody has noticed. */
  broken = false;
  private attachment: unknown = null;
  serializeAttachment(value: unknown) { this.attachment = structuredClone(value); }
  deserializeAttachment() { return structuredClone(this.attachment); }
  send(text: string) { if (this.broken) throw new Error('broken'); this.sent.push(text); this.opened?.send(text); }
  close(code: number, reason: string) { this.readyState = WebSocket.CLOSING; this.closed = code; this.opened?.close(code, reason); }
  accept() { throw new Error('a socket the object accepts itself keeps it awake'); }
  /** What it was sent since this was last asked. */
  heard() { return this.sent.splice(0).map((text) => JSON.parse(text)); }
}
(globalThis as any).WebSocketPair ??= class { 0 = {}; 1 = new Line(); };

export class FakeLive {
  private readonly lines = new Map<string, Line[]>();
  /** Accounts whose object doesn't answer. */
  readonly dead = new Set<string>();
  requests = 0;
  /** The line opened last. */
  last: Line | null = null;
  idFromName(name: string) { return { name, toString: () => name, equals: (other: { name: string }) => other.name === name }; }
  get({ name }: { name: string }) {
    return { fetch: async (input: string, init?: RequestInit) => {
      this.requests++;
      if (this.dead.has(name)) throw new Error('object is gone');
      const ctx: Lines = { acceptWebSocket: (line) => { this.last = line as unknown as Line; this.lines.set(name, [...this.of(name), line as unknown as Line]); }, getWebSockets: () => this.of(name) as unknown as WebSocket[] };
      return new Live(ctx).fetch(new Request(input, init));
    } };
  }
  of(userId: string): Line[] { return this.lines.get(userId) ?? []; }
  /** What the app says on a line wakes its object, which wants none of it. */
  spoke(line: Line) { new Live({} as Lines).webSocketMessage(line as unknown as WebSocket); }
  /** The object is gone, and every line of it. */
  die(userId: string) { this.lines.delete(userId); this.dead.add(userId); }
}
