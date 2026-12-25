/* The Macs that keep a workspace's Library in step for one person (wire/library.ts). What that person moves runs on all of
   theirs, so while they sync it they move its lines only with a signature from a Mac that joined, whichever way. */
import { and, eq, isNull, sql } from 'drizzle-orm';
import type { Context } from 'hono';
import { sha256Hex } from '@powermove/registry/git';
import { LIBRARY_MAC_HEADER } from '@powermove/registry/wire';
import { callerOf, type Place } from '../access';
import type { Db } from '../db/client';
import { rowsOf } from '../db/list';
import { libraryMacs, personKeys } from '../db/schema';
import type { Env } from '../env';
import { signedBy, usable } from '../person';
import { V2Error } from '../v2-error';

const FRESH_MS = 5 * 60_000;
export const macRequired = () => new V2Error(403, 'mac_required');

/** A joined Mac counts while the person key that vouched for it does. */
const counts = and(isNull(libraryMacs.endedAt), usable);
export const joinedMacs = (db: Db, workspaceId: string, userId: string) => db.select({ id: libraryMacs.id, name: personKeys.name, publicKey: libraryMacs.publicKey, joinedAt: libraryMacs.joinedAt })
  .from(libraryMacs).innerJoin(personKeys, eq(personKeys.id, libraryMacs.personKeyId)).where(and(eq(libraryMacs.workspaceId, workspaceId), eq(libraryMacs.userId, userId), counts)).orderBy(libraryMacs.joinedAt, libraryMacs.id);

/** The caller's Mac in this workspace whose key signed exactly this request, or null when none did. `body`: as it came. */
export async function signingMac(c: Context<Env>, workspaceId: string, body: string): Promise<string | null> {
  const { userId } = callerOf(c), [, id, time, signature] = c.req.header(LIBRARY_MAC_HEADER)?.match(/^([0-9a-f-]{36})\.(\d{1,16})\.([A-Za-z0-9_-]{86})$/) ?? [];
  if (!id || !time || !signature || Math.abs(Date.now() - Number(time)) > FRESH_MS) return null;
  const mac = (await joinedMacs(c.var.data.db, workspaceId, userId)).find((one) => one.id === id);
  if (!mac) return null;
  const message = ['powermove-mac', '1', id, userId, time, c.req.method, new URL(c.req.url).pathname, await sha256Hex(new TextEncoder().encode(body))].join('\n');
  return await signedBy(mac.publicKey, signature, message) ? id : null;
}

/** The Mac these moves of a workspace's lines come from: null when whoever moves them doesn't sync its Library, a refusal
    when they do and none signed. Under the push lock, which joining and stopping take too. */
export async function movingMac(tx: Db, { workspaceId, as }: Place, userId: string, moves: readonly unknown[], signed: string | null): Promise<string | null> {
  if (as === 'guest' || !moves.length) return null;
  const [library] = rowsOf<{ on: boolean }>(await tx.execute(sql`select on_since is not null as on from libraries where workspace_id = ${workspaceId}::uuid and user_id = ${userId}`));
  return library?.on ? requireMac(tx, workspaceId, userId, signed) : null;
}
export async function requireMac(tx: Db, workspaceId: string, userId: string, signed: string | null): Promise<string> {
  const [mac] = signed === null ? [] : await tx.select({ id: libraryMacs.id }).from(libraryMacs).innerJoin(personKeys, eq(personKeys.id, libraryMacs.personKeyId))
    .where(and(eq(libraryMacs.id, signed), eq(libraryMacs.workspaceId, workspaceId), eq(libraryMacs.userId, userId), counts)).for('share').limit(1);
  if (!mac) throw macRequired();
  return mac.id;
}
