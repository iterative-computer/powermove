/* The latest Powermove release, from the public GitHub releases the website and the app's updates use. */
const REPO = 'iterative-computer/powermove';
export const RELEASES_PAGE = `https://github.com/${REPO}/releases`;

type Release = { draft: boolean; prerelease: boolean; tag_name: string; published_at: string; html_url: string; assets: { name: string; browser_download_url: string }[] };

/** The newest published release with a Mac disk image, or null when GitHub can't be reached. Cached at the edge for
    five minutes so a busy inbox doesn't spend GitHub's rate limit. */
export async function latestRelease(fetcher: typeof fetch): Promise<{ available: true; version: string; publishedAt: string; download: string; releaseNotes: string } | null> {
  try {
    const response = await fetcher(`https://api.github.com/repos/${REPO}/releases?per_page=10`, {
      headers: { accept: 'application/vnd.github+json', 'user-agent': 'powermove-cloud' },
      signal: AbortSignal.timeout(5_000),
      cf: { cacheTtl: 300, cacheEverything: true },
    } as RequestInit);
    if (!response.ok) return null;
    for (const release of await response.json() as Release[]) {
      if (release.draft || release.prerelease) continue;
      const dmgs = release.assets.filter(asset => asset.name.endsWith('.dmg'));
      const dmg = dmgs.find(asset => /arm64|aarch64|apple/i.test(asset.name)) ?? dmgs[0];
      if (dmg) return { available: true, version: release.tag_name.replace(/^v/, ''), publishedAt: release.published_at, download: dmg.browser_download_url, releaseNotes: release.html_url };
    }
    return null;
  } catch {
    return null;
  }
}
