import { dev } from '$app/environment';
import { page } from '$app/state';
import { DOWNLOAD_PATH } from './links';
import { fetchDownload, fetchStars, formatStars, type Download } from './releases';

let latest = $state<Download | undefined>();
let latestStars = $state<number | null | undefined>();

/**
 * In production, download links always point to `/download`, which redirects at
 * the edge to the newest `.dmg` regardless of when the site was last built.
 * The displayed version refreshes from `/api/release` (edge-cached, unthrottled)
 * with a fallback to the GitHub API for local dev/static previews.
 */
export const download = {
  get href() { return dev ? (latest ?? page.data.download).href : DOWNLOAD_PATH; },
  get version() { return (latest ?? page.data.download).version; },
};

/** Prerendered GitHub star count, refreshed on the client. Empty string when unknown. */
export const stars = {
  get label() {
    const count = latestStars ?? (page.data.stars as number | null);
    return typeof count === 'number' ? formatStars(count) : '';
  },
};

let started = false;

async function fetchEdgeRelease(): Promise<Download | null> {
  try {
    const response = await fetch('/api/release', { signal: AbortSignal.timeout(10_000) });
    if (!response.ok) return null;
    const data = (await response.json()) as Partial<Download>;
    if (typeof data.href === 'string' && typeof data.version === 'string' && data.version) {
      return { href: data.href, version: data.version };
    }
    return null;
  } catch {
    return null;
  }
}

export async function resolveDownload() {
  if (started || typeof fetch === 'undefined') return;
  started = true;
  void fetchStars(fetch).then((count) => { if (count !== null) latestStars = count; });
  // The Worker endpoint is not served by the Vite dev server.
  const edge = dev ? null : await fetchEdgeRelease();
  if (edge) {
    latest = edge;
    return;
  }
  try {
    latest = await fetchDownload(fetch);
  } catch {
    /* Keep the fully populated release embedded in the page. */
  }
}
