import { eq } from 'drizzle-orm';
import { defaultWorkspace } from '../src/access';
import { session, user } from '../src/db/auth-schema';
import { admins, adminSessions } from '../src/db/schema';
import { createAuth } from '../src/auth';
import type { Data } from '../src/db/client';
export async function seedSession(data:Data, env:CloudflareBindings, email='jude@example.com') {
  // Better Auth mints 32-char alphanumeric ids, not UUIDs; seed the same shape so
  // wire schemas that wrongly demand a UUID for user ids fail here, not in the app.
  const id=Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'[b % 62]).join('');
  await data.authDb().insert(user).values({id,name:'Jude',email,emailVerified:true});
  const auth=createAuth(data,env);
  const session=await (await auth.$context).internalAdapter.createSession(id);
  if(!session) throw new Error('session not created');
  return {id,workspaceId:await defaultWorkspace(data.db,id),token:session.token,headers:{Authorization:`Bearer ${session.token}`}};
}
/** Makes a person's sign-ins ones to the admin panel. */
export const onPanel = (data:Data, userId:string) => data.db.insert(adminSessions).select(data.db.select({sessionId:session.id}).from(session).where(eq(session.userId,userId)));
/** A user with an admins row, signed in to the panel. */
export async function seedAdmin(data:Data, env:CloudflareBindings, email='admin@example.com') {
  const s=await seedSession(data,env,email);
  await data.db.insert(admins).values({userId:s.id});
  await onPanel(data,s.id);
  return s;
}
