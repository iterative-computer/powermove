/* The Forge brand in one place, for the user-facing copy the Worker serves
   (sign-in and billing pages, transactional email) and for the wire names the
   rebrand retires.

   The canonical site host is a PLACEHOLDER on the reserved example.com: no real
   Forge domain exists yet, and an invented one could belong to someone else.
   When the real domain is chosen it lands here once — never reference another
   host in copy. */

export const BRAND = 'Forge';

/** Placeholder canonical site host (RFC 2606 reserved parent; not a real domain). */
export const SITE_HOST = 'forge.example.com';

/* Wire compatibility: clients rebrand their headers as they ship, so the Worker
   accepts the new `X-Forge-*` names and the legacy `X-Powermove-*` names
   indefinitely. Newly emitted output uses the new names only (emit-new,
   accept-both). Shipped clients only ever send these headers; none reads a
   legacy response header. */
export const HEADERS = {
  client: 'X-Forge-Client',
  human: 'X-Forge-Human',
  thread: 'X-Forge-Thread',
  requestId: 'X-Forge-Request-Id',
} as const;
const LEGACY_HEADERS: Record<keyof typeof HEADERS, string> = {
  client: 'X-Powermove-Client',
  human: 'X-Powermove-Human',
  thread: 'X-Powermove-Thread',
  requestId: 'X-Powermove-Request-Id',
};

/** The header's value under its new name, falling back to the legacy Powermove name. */
export function wireHeader(headers: Headers, key: keyof typeof HEADERS): string | undefined {
  return headers.get(HEADERS[key]) ?? headers.get(LEGACY_HEADERS[key]) ?? undefined;
}

/* The deep-link scheme of shipped desktop clients. Old builds register and
   handle only `powermove://`, and the browser hand-off can target just one
   scheme, so these links keep the legacy scheme until every client in the wild
   understands a Forge one. Do not "fix" this without a client-side migration. */
export const DESKTOP_SCHEME = 'powermove';
