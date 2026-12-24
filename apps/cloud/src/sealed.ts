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
