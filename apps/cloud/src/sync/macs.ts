/* A person's Macs in the Libraries they sync (wire/library.ts): those they approved, each signing what it moves with a key
   that asks nobody. What such a Mac moves runs on all of theirs. */
import { and, asc, eq, sql } from 'drizzle-orm';
import type { Context } from 'hono';
import { sha256Hex } from '@powermove/registry/git';
import { LIBRARY_MAC_HEADER } from '@powermove/registry/wire';
import { callerOf, hosted, type Place } from '../access';
import { canSyncLibrary, workspacePlan } from '../billing/workspace-plan';
import type { Db } from '../db/client';
import { rowsOf } from '../db/list';
import { personKeys } from '../db/schema';
import type { Env } from '../env';
import { onSignIn, signedBy, usable } from '../person';
import { V2Error } from '../v2-error';

const FRESH_MS = 5 * 60_000;

export const approvedMacs = (db: Db, userId: string) => db.select().from(personKeys).where(and(eq(personKeys.userId, userId), usable)).orderBy(asc(personKeys.createdAt), asc(personKeys.id));

/** The caller's Mac whose key signed exactly this request, or null when none did. `body`: as it came. */
export async function signingMac(c: Context<Env>, body: string): Promise<string | null> {
  const { userId } = callerOf(c), [, key, time, signature] = c.req.header(LIBRARY_MAC_HEADER)?.match(/^([A-Za-z0-9_-]{87})\.(\d{1,16})\.([A-Za-z0-9_-]{86})$/) ?? [];
  if (!key || !time || !signature || Math.abs(Date.now() - Number(time)) > FRESH_MS) return null;
  const mac = (await approvedMacs(c.var.data.db, userId)).find(({ syncKey }) => syncKey === key);
  if (!mac) return null;
  const message = ['powermove-mac', '1', userId, time, c.req.method, new URL(c.req.url).pathname, await sha256Hex(new TextEncoder().encode(body))].join('\n');
  if (!await signedBy(key, signature, message)) return null;
  if (mac.sessionId !== c.var.session!.id) await c.var.data.db.update(personKeys).set({ sessionId: onSignIn(c) }).where(eq(personKeys.id, mac.id));
  return mac.id;
}

/** Whether the workspace's plan has a Library to sync. */
export const syncs = async (db: Db, workspaceId: string) => canSyncLibrary(await workspacePlan(db, workspaceId)) && hosted(db, workspaceId);
/** Whether the person has it on there. */
export async function isOn(db: Db, workspaceId: string, userId: string): Promise<boolean> {
  return !rowsOf(await db.execute(sql`select 1 from libraries where workspace_id = ${workspaceId}::uuid and user_id = ${userId} and off_at is not null`)).length;
}
/** The Mac these moves of a workspace's lines come from, null when none signed: a refusal while the person syncs its Library
    and has a Mac that could. Under the push lock, which turning it on and off takes too. */
export async function movingMac(tx: Db, { workspaceId, as }: Place, userId: string, moves: readonly unknown[], signed: string | null): Promise<string | null> {
  if (as === 'guest' || !moves.length) return null;
  const [mac] = signed === null ? [] : await tx.select({ id: personKeys.id }).from(personKeys).where(and(eq(personKeys.id, signed), eq(personKeys.userId, userId), usable)).for('share').limit(1);
  if (!mac && (await approvedMacs(tx, userId)).length && await isOn(tx, workspaceId, userId) && await syncs(tx, workspaceId)) throw new V2Error(403, 'mac_required');
  return mac?.id ?? null;
}
