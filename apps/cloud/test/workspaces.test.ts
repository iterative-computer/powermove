import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { eq, sql } from 'drizzle-orm';
import { createApp } from '../src/app';
import { user } from '../src/db/auth-schema';
import { workspaceMembers, workspaces } from '../src/db/schema';
import { withData } from './db';
import { makeEnv } from './env';
import { seedSession } from './helpers';

test('every account is made with a workspace of its own, named after the person', () => withData(async (data) => {
  await data.db.insert(user).values([
    { id: 'a', name: 'Jude', email: 'a@example.com' },
    { id: 'b', name: ' ', email: 'chris@example.com' },
  ]);
  const rows = await data.db.select({ name: workspaces.name, of: workspaces.personalOf, user: workspaceMembers.userId, role: workspaceMembers.role })
    .from(workspaces).innerJoin(workspaceMembers, eq(workspaceMembers.workspaceId, workspaces.id)).orderBy(workspaces.personalOf);
  expect(rows).toEqual([
    { name: 'Jude’s Workspace', of: 'a', user: 'a', role: 'owner' },
    { name: 'chris’s Workspace', of: 'b', user: 'b', role: 'owner' },
  ]);
}));

test('the backfill gives an account made before workspaces one, and running it again changes nothing', () => withData(async (data) => {
  await data.db.insert(user).values({ id: 'old', name: 'Old', email: 'old@example.com' });
  await data.db.delete(workspaces);
  const backfill = readFileSync(resolve(import.meta.dir, '../drizzle/0012_workspaces.sql'), 'utf8').split('--> statement-breakpoint').pop()!;
  for (let i = 0; i < 2; i++) await data.db.execute(sql.raw(backfill));
  expect((await data.db.select().from(workspaces)).map((w) => [w.name, w.personalOf])).toEqual([['Old’s Workspace', 'old']]);
  expect(await data.db.select().from(workspaceMembers)).toHaveLength(1);
}));

test("deleting an account marks its own workspace deleted, keeping it for the hold", () => withData(async (data) => {
  const env = makeEnv(data), s = await seedSession(data, env);
  const gone = await createApp({ data: () => data }).request('/v1/me', { method: 'DELETE', headers: s.headers }, env);
  expect(gone.status).toBe(204);
  const [left] = await data.db.select().from(workspaces);
  expect(left).toMatchObject({ name: 'Jude’s Workspace', personalOf: null });
  expect(left.deletedAt).toBeInstanceOf(Date);
}));
