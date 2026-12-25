/* The avatar of an account: changing it, and the photo behind one. What it starts with is the database's to pick
   (db/auth-schema.ts). */
import { ApiError, PHOTO_LIMITS, type Avatar } from '@powermove/registry/wire';
import { eq, sql } from 'drizzle-orm';
import { accountPhotos, user } from './db/auth-schema';
import type { Data, Db } from './db/client';
import { isIconPng } from './objects/icon';

type Photo = Uint8Array<ArrayBuffer>;
const refused = () => new ApiError({ error: 'bad_request', detail: 'invalid photo' });
/** What a PNG's picture is made of. All else a file says goes: where it was taken, with what, and by whom. */
const PIXELS = new Set(['IHDR', 'PLTE', 'tRNS', 'IDAT', 'IEND']);

/** The photo a request carries: a small square PNG, with nothing in it but its pixels. */
export function readPhoto(base64: string): Photo {
  const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0)), view = new DataView(bytes.buffer);
  if (bytes.length > PHOTO_LIMITS.bytes || !isIconPng(bytes)) throw refused();
  const side = view.getUint32(16);
  if (side !== view.getUint32(20) || side > PHOTO_LIMITS.side) throw refused();
  const kept = [bytes.subarray(0, 8)], seen = new Set<string>();
  for (let at = 8; !seen.has('IEND');) {
    // Length, type, content, checksum.
    const end = at + 12 <= bytes.length ? at + 12 + view.getUint32(at) : Infinity;
    if (end > bytes.length) throw refused();
    const type = String.fromCharCode(...bytes.subarray(at + 4, at + 8));
    if (type === 'IHDR' && seen.has(type)) throw refused();
    if (PIXELS.has(type)) kept.push(bytes.subarray(at, end));
    seen.add(type);
    at = end;
  }
  if (!seen.has('IDAT')) throw refused();
  return new Uint8Array(Buffer.concat(kept));
}

/** Gives an account the avatar it asks for, or another face than it has. The photo it had is gone with that. */
export const setAvatar = (data: Data, userId: string, to: Avatar | { png: Photo } | 'another'): Promise<Avatar> => data.tx(async (tx) => {
  const [before] = await tx.select({ avatar: user.avatar }).from(user).where(eq(user.id, userId)).for('no key update');
  if (!before) throw new ApiError({ error: 'unauthorized' });
  await tx.delete(accountPhotos).where(eq(accountPhotos.userId, userId));
  const set = async (avatar: Avatar | ReturnType<typeof sql>) => (await tx.update(user).set({ avatar }).where(eq(user.id, userId)).returning({ avatar: user.avatar }))[0]!.avatar;
  if (to === 'another') {
    for (;;) {
      const avatar = await set(sql`default`);
      if (JSON.stringify(avatar) !== JSON.stringify(before.avatar)) return avatar;
    }
  }
  if (!('png' in to)) return set(to);
  const id = crypto.randomUUID();
  await tx.insert(accountPhotos).values({ id, userId, png: to.png });
  return set({ photo: id });
});

export async function photoOf(db: Db, id: string): Promise<Photo | null> {
  const [photo] = await db.select({ png: accountPhotos.png }).from(accountPhotos).where(eq(accountPhotos.id, id));
  return photo?.png ?? null;
}
