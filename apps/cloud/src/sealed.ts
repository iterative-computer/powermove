/* Small facts this server hands out and later takes back at their word: JSON and an HMAC over it, under a key of its own for
   each purpose. Readable by whoever holds one, so nothing secret goes in. */
import { base64url } from './base64url';

const encoder = new TextEncoder();
const decode = (text: string) => Uint8Array.from(atob(text.replaceAll('-', '+').replaceAll('_', '/')), c => c.charCodeAt(0));
async function key(env: CloudflareBindings, purpose: string) {
  return crypto.subtle.importKey('raw', encoder.encode(`${purpose}:${env.BETTER_AUTH_SECRET}`), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify']);
}
export async function seal(env: CloudflareBindings, purpose: string, value: object): Promise<string> {
  const body = base64url(encoder.encode(JSON.stringify(value)));
  return `${body}.${base64url(new Uint8Array(await crypto.subtle.sign('HMAC', await key(env, purpose), encoder.encode(body))))}`;
}
/** What was sealed for this purpose, or null. Its expiry is the caller's to check. */
export async function unseal(env: CloudflareBindings, purpose: string, token: string | undefined): Promise<unknown> {
  if (!token || token.length > 2048) return null;
  try {
    const [body, signature, extra] = token.split('.');
    if (!body || !signature || extra || !await crypto.subtle.verify('HMAC', await key(env, purpose), decode(signature), encoder.encode(body))) return null;
    return JSON.parse(new TextDecoder().decode(decode(body)));
  } catch { return null; }
}

/* The same for what nobody may read but us: encrypted, for the database to keep. */
const lockKey = async (env: CloudflareBindings, purpose: string) =>
  crypto.subtle.importKey('raw', await crypto.subtle.digest('SHA-256', encoder.encode(`locked:${purpose}:${env.BETTER_AUTH_SECRET}`)), 'AES-GCM', false, ['encrypt', 'decrypt']);
export async function lock(env: CloudflareBindings, purpose: string, text: string): Promise<string> {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  return `${base64url(iv)}.${base64url(new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, await lockKey(env, purpose), encoder.encode(text))))}`;
}
/** Null for one locked under another secret. */
export async function unlock(env: CloudflareBindings, purpose: string, locked: string): Promise<string | null> {
  try {
    const [iv = '', body = ''] = locked.split('.');
    return new TextDecoder().decode(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: decode(iv) }, await lockKey(env, purpose), decode(body)));
  } catch { return null; }
}
/** What this server says of `text`, always the same and nobody else's to work out. */
export const signed = async (env: CloudflareBindings, purpose: string, text: string): Promise<string> => base64url(new Uint8Array(await crypto.subtle.sign('HMAC', await key(env, purpose), encoder.encode(text))));
