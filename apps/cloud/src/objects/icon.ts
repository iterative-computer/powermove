import { ApiError } from '@powermove/registry/wire';
import { sha256Hex } from '@powermove/registry/git';
import { eq } from 'drizzle-orm';
import type { Db } from '../db/client';
import { extensions, publishers } from '../db/schema';

/** The most pixels a side of a Store icon may have. Apps draw icons far smaller; a decoder allocates by these numbers, not by the file's size. */
export const ICON_MAX_SIDE = 1024;
const SIGNATURE = [137, 80, 78, 71, 13, 10, 26, 10];
/** The bit depths the PNG standard allows each colour type. */
const BIT_DEPTHS: Record<number, number[]> = { 0: [1, 2, 4, 8, 16], 2: [8, 16], 3: [1, 2, 4, 8], 4: [8, 16], 6: [8, 16] };

/** True when `bytes` open with the PNG signature and a standard IHDR chunk, no side over `ICON_MAX_SIDE`. */
function isIconPng(bytes: Uint8Array): boolean {
  // Signature (8), then the first chunk: length (4), type (4), 13 bytes of IHDR, CRC (4).
  if (bytes.length < 33 || !SIGNATURE.every((value, index) => bytes[index] === value)) return false;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (view.getUint32(8) !== 13 || view.getUint32(12) !== 0x49484452) return false;
  const width = view.getUint32(16), height = view.getUint32(20);
  if (width < 1 || height < 1 || width > ICON_MAX_SIDE || height > ICON_MAX_SIDE) return false;
  const [depth, colour, compression, filter, interlace] = bytes.subarray(24, 29);
  return BIT_DEPTHS[colour!]?.includes(depth!) === true && compression === 0 && filter === 0 && interlace! <= 1;
}

export interface Icon { key: string; bytes: Uint8Array }
/** The icon a request carries, checked and named by its hash. Nothing is stored. */
export async function readIcon(base64?: string): Promise<Icon | undefined> {
  if (base64 === undefined) return undefined;
  let bytes: Uint8Array;
  try {
    bytes = Uint8Array.from(atob(base64), char => char.charCodeAt(0));
  } catch {
    throw new ApiError({error: 'bad_request', detail: 'invalid PNG'});
  }
  if (bytes.length > 256 * 1024 || !isIconPng(bytes)) throw new ApiError({error: 'bad_request', detail: 'invalid PNG'});
  return {key: `${await sha256Hex(bytes)}.png`, bytes};
}
export async function putIcon(bucket: R2Bucket, icon: Icon): Promise<void> {
  await bucket.put(`icons/${icon.key}`, icon.bytes, {onlyIf: {etagDoesNotMatch: '*'}, httpMetadata: {contentType: 'image/png'}});
}
export async function storeIcon(bucket: R2Bucket, base64?: string): Promise<string | undefined> {
  const icon = await readIcon(base64);
  if (icon) await putIcon(bucket, icon);
  return icon?.key;
}
/** Deletes a picture its person took away, once nothing shows it: the same bytes can be another's, or an extension's icon. */
export async function dropIcon(db: Db, bucket: R2Bucket, key: string | null): Promise<void> {
  if (!key) return;
  const [person, extension] = await Promise.all([
    db.select({id: publishers.id}).from(publishers).where(eq(publishers.avatarKey, key)).limit(1),
    db.select({id: extensions.repoId}).from(extensions).where(eq(extensions.iconKey, key)).limit(1),
  ]);
  if (!person.length && !extension.length) await bucket.delete(`icons/${key}`).catch(e => console.error('icon delete failed', e));
}
