/** On everything: no search engine keeps it, nothing guesses what it is, and no other host learns its address. */
export const EVERY = { 'X-Robots-Tag': 'noindex, nofollow, noarchive', 'X-Content-Type-Options': 'nosniff', 'Referrer-Policy': 'no-referrer', 'Cross-Origin-Resource-Policy': 'same-origin', 'Strict-Transport-Security': 'max-age=31536000' } as const;

/** What the page may load: its own files and nobody else's. */
export const pageHeaders = (origin: string): Record<string, string> => ({
  ...EVERY,
  'Content-Security-Policy': [
    "default-src 'none'", "script-src 'self'", "style-src 'self'", "style-src-attr 'unsafe-inline'", "font-src 'self'", "img-src 'self' blob: data:", "media-src 'self' blob:",
    // Not every browser counts a WebSocket to the page's own host as its own.
    `connect-src 'self' ${origin.replace(/^http/, 'ws')}`, "manifest-src 'self'", "base-uri 'none'", "form-action 'none'", "frame-ancestors 'none'",
  ].join('; '),
  'X-Frame-Options': 'DENY', 'Cross-Origin-Opener-Policy': 'same-origin',
  'Permissions-Policy': 'camera=(), microphone=(), geolocation=(), payment=(), usb=(), fullscreen=(self)',
});

export const refuse = (status: number, code: string, more: Record<string, string> = {}): Response =>
  Response.json({ error: { code } }, { status, headers: { ...EVERY, 'Cache-Control': 'no-store', ...more } });
/** The cloud's answer, with none of its headers but what the page needs. */
export function answer(said: Response): Response {
  const headers = new Headers({ ...EVERY, 'Cache-Control': 'no-store' });
  for (const name of ['Content-Type', 'Retry-After']) { const value = said.headers.get(name); if (value !== null) headers.set(name, value); }
  return new Response(said.body, { status: said.status, headers });
}
