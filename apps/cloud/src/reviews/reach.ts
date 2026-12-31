/** Asks the object of a review link (link-object.ts), by the hash of the link's secret. */
export async function reachLink({ REVIEW_LINKS: links }: CloudflareBindings, link: string, what: 'changed' | 'stirred' | 'file' | 'live', headers: Record<string, string> = {}): Promise<Response> {
  if (!links) return new Response(null, { status: what === 'changed' || what === 'stirred' ? 204 : 503 });
  return links.get(links.idFromName(link)).fetch(`https://link/${what}`, { headers: { ...headers, 'X-Link': link } });
}
