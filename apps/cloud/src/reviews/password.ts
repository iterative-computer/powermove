/* A link's password: a salt and what PBKDF2 makes of both, as many rounds as Workers allow. */
import { base64url } from '../base64url';
import { constantTimeEqual } from '../constant-time';

async function derive(password: string, salt: string): Promise<string> {
  const encoder = new TextEncoder(), key = await crypto.subtle.importKey('raw', encoder.encode(password.normalize('NFC')), 'PBKDF2', false, ['deriveBits']);
  return base64url(new Uint8Array(await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: encoder.encode(salt), iterations: 100_000 }, key, 256)));
}
export async function passwordHash(password: string): Promise<string> {
  const salt = base64url(crypto.getRandomValues(new Uint8Array(16)));
  return `${salt}.${await derive(password, salt)}`;
}
export async function isPassword(password: string, hash: string): Promise<boolean> {
  const [salt = '', is = ''] = hash.split('.');
  return constantTimeEqual(await derive(password, salt), is);
}
