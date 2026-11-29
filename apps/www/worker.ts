import { RELEASES } from './src/lib/links';
import { fetchLiveDownload, type Download } from './src/lib/releases';

interface AssetsBinding {
  fetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response>;
}

interface Env {
  ASSETS: AssetsBinding;
}

const CACHE_KEY = 'https://trypowermove.com/__internal/latest-release.json';
const CACHE_TTL_SECONDS = 60;

async function resolveLatestRelease(ctx: ExecutionContext): Promise<Download | null> {
  const cache = caches.default;
  const cacheRequest = new Request(CACHE_KEY);
  const cached = await cache.match(cacheRequest);
  if (cached) {
    try {
      return (await cached.json()) as Download;
    } catch {
      /* Fall through to refresh. */
    }
  }
  try {
    const release = await fetchLiveDownload(fetch);
    const response = new Response(JSON.stringify(release), {
      headers: {
        'Content-Type': 'application/json; charset=utf-8',
        'Cache-Control': `public, max-age=${CACHE_TTL_SECONDS}`,
      },
    });
    ctx.waitUntil(cache.put(cacheRequest, response.clone()));
    return release;
  } catch {
    return null;
  }
}

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    const path = url.pathname.replace(/\/+$/, '') || '/';

    if (path === '/download') {
      const release = await resolveLatestRelease(ctx);
      const location = release?.href ?? `${RELEASES}/latest`;
      return new Response(null, {
        status: 302,
        headers: {
          Location: location,
          'Cache-Control': 'no-store',
        },
      });
    }

    if (path === '/api/release') {
      const release = await resolveLatestRelease(ctx);
      if (!release) {
        return new Response(JSON.stringify({ href: `${RELEASES}/latest`, version: '' }), {
          status: 503,
          headers: {
            'Content-Type': 'application/json; charset=utf-8',
            'Cache-Control': 'no-store',
          },
        });
      }
      return new Response(JSON.stringify(release), {
        headers: {
          'Content-Type': 'application/json; charset=utf-8',
          'Cache-Control': `public, max-age=${CACHE_TTL_SECONDS}`,
        },
      });
    }

    const assetResponse = await env.ASSETS.fetch(request);
    const contentType = assetResponse.headers.get('content-type') ?? '';
    if (!contentType.includes('text/html')) {
      return assetResponse;
    }

    const release = await resolveLatestRelease(ctx);
    if (!release?.version) {
      return assetResponse;
    }

    const version = release.version;
    const rewritten = new HTMLRewriter()
      .on('[data-release-version]', {
        element(el) {
          el.setInnerContent(version);
        },
      })
      .transform(assetResponse);

    const headers = new Headers(rewritten.headers);
    headers.set('Cache-Control', `public, max-age=${CACHE_TTL_SECONDS}`);
    return new Response(rewritten.body, {
      status: rewritten.status,
      statusText: rewritten.statusText,
      headers,
    });
  },
};
