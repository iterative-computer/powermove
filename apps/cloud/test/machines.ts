/* A provider of machines made up for tests: slow, full, gone, and one that loses its answers. And the machine it starts, which
   asks our server as a real one would, over its routes. */
import { exchangeMessage, MACHINE_PASS_HEADER } from '@powermove/registry/wire';
import { sha256Hex } from '@powermove/registry/git';
import { base64url } from '../src/base64url';
import type { Door, Order } from '../src/cloud/door';

type Ask = Parameters<Door['start']>[0];
export class FakeDoor implements Door {
  readonly machines = new Map<string, { ask: Ask; state: 'starting' | 'running' | 'gone' }>();
  readonly said: string[] = [];
  full = false;
  /** The answer to a start is lost, after or before it had made the machine. */ lost: 'after' | 'before' | null = null;
  /** Nothing answers. */ down = false;
  /** Machines take a while: they are `starting` until told. */ slow = false;
  /** It ends nothing it is told to. */ deaf = false;
  private up() { if (this.down) throw new Error('no answer'); }
  async start(ask: Ask): Promise<{ id: string } | 'full'> {
    this.up(); this.said.push(`start ${ask.key}`);
    if (this.lost === 'before') throw new Error('no answer');
    const before = [...this.machines].find(([, { ask: { key } }]) => key === ask.key);
    if (!before && this.full) return 'full';
    const id = before?.[0] ?? `m${this.machines.size + 1}`;
    if (!before) this.machines.set(id, { ask, state: this.slow ? 'starting' : 'running' });
    if (this.lost) throw new Error('no answer');
    return { id };
  }
  async look(id: string) { this.up(); return this.machines.get(id)?.state ?? 'gone'; }
  async end(id: string) { this.up(); this.said.push(`end ${id}`); if (!this.deaf) this.die(id); }
  async list() { this.up(); return [...this.machines].flatMap(([id, { ask, state }]) => state === 'gone' ? [] : [{ id, key: ask.key }]); }
  die(id: string) { const machine = this.machines.get(id); if (machine) machine.state = 'gone'; }
  get here() { return [...this.machines].filter(([, { state }]) => state !== 'gone').map(([id]) => id); }
  get newest() { return [...this.machines.values()].at(-1)!.ask; }
}

export type Send = (path: string, init: RequestInit) => Promise<Response>;
/** The fetcher of one machine: its order, and the key it made. */
export async function machine(send: Send, order: Order) {
  const pair = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']) as CryptoKeyPair;
  const key = base64url(new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey) as ArrayBuffer));
  const sign = async (message: string) => base64url(new Uint8Array(await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, pair.privateKey, new TextEncoder().encode(message))));
  let pass = '';
  const call = async (method: string, path: string, body?: unknown, more: Record<string, string> = {}) => {
    const response = await send(`/v2/machine${path}`, { method, headers: { [MACHINE_PASS_HEADER]: pass, ...(body !== undefined && !(body instanceof Uint8Array) && { 'content-type': 'application/json' }), ...more }, body: body === undefined ? undefined : body instanceof Uint8Array ? new Uint8Array(body) : JSON.stringify(body) });
    const bytes = new Uint8Array(await response.arrayBuffer()), json = response.headers.get('content-type')?.includes('json');
    return { status: response.status, bytes, body: json ? JSON.parse(new TextDecoder().decode(bytes)) as any : null };
  };
  const exchange = async (as: { ticket?: string; signature?: string } = {}) => {
    const ticket = as.ticket ?? order.ticket, answer = await call('POST', '/exchange', { ticket, key, signature: as.signature ?? await sign(exchangeMessage(ticket, key)) });
    if (answer.status === 200) pass = answer.body.pass;
    return answer;
  };
  const alive = (stage: 'fetching' | 'drawing' | 'checking', drawn = 0) => call('POST', '/alive', { stage, drawn });
  /** Hands in a video, and answers with its upload. */
  const send_ = async (film: Uint8Array) => {
    const sha = await sha256Hex(film), started = await call('POST', '/uploads', { sha, size: film.length });
    if (started.status !== 200) return { status: started.status, id: '' };
    const { id, partBytes, partCount } = started.body;
    for (let part = 1; part <= partCount; part++) await call('PUT', `/uploads/${id}/parts/${part}`, film.subarray((part - 1) * partBytes, part * partBytes), { 'content-length': String(Math.min(partBytes, film.length - (part - 1) * partBytes)) });
    return { status: (await call('POST', `/uploads/${id}/finish`)).status, id: id as string };
  };
  return { key, call, exchange, alive, send: send_, finish: (uploadId: string) => call('POST', '/finish', { uploadId }), get pass() { return pass; } };
}
/** Bytes that begin as a film does. */
export const film = (text = 'frames') => new Uint8Array([0, 0, 0, 24, ...new TextEncoder().encode(`ftypisom${text}`)]);
