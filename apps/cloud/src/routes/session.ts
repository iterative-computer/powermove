import { ApiError } from '@powermove/registry/wire';
import type { Context } from 'hono';
import type { Session } from 'better-auth/types';
import type { z } from 'zod';
import type { Env } from '../env';
import { readJsonLimited } from '../body';
import { eq } from 'drizzle-orm';
import { admins, adminSessions, publishers } from '../db/schema';
import { clientIp, rateLimited } from '../abuse';
export function requireSession(c: Context<Env>): Session { const s = c.var.session; if (!s) throw new ApiError({ error: 'unauthorized' }); return s; }
export async function requirePublisher(c: Context<Env>) { const s = requireSession(c); const [publisher] = await c.var.data.db.select().from(publishers).where(eq(publishers.userId,s.userId)).limit(1); if (!publisher || publisher.tombstonedAt) throw new ApiError({ error: 'forbidden', detail: 'claim a handle first' }); return publisher; }
export async function rateAuth(c: Context<Env>): Promise<void> { const result = await c.env.RL_AUTH.limit({ key: clientIp(c) }); if (!result.success) rateLimited(c, 60); }
/** Admin is a row in `admins` for the session's user, signed in to the admin panel: 401 signed out, 403 for everyone else. */
export async function requireAdmin(c: Context<Env>): Promise<Session> { const s = requireSession(c); const [row] = await c.var.data.db.select({ userId: admins.userId }).from(admins).innerJoin(adminSessions, eq(adminSessions.sessionId, s.id)).where(eq(admins.userId, s.userId)).limit(1); if (!row) throw new ApiError({ error: 'forbidden' }); return s; }
/** A v2 route's JSON body, as its wire schema reads it. */
export async function bodyOf<T extends z.ZodType>(c: Context<Env>, schema: T): Promise<z.output<T>> { return schema.parse(await readJsonLimited(c, 256 * 1024)); }
