import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import { fetchDownload, fetchLiveDownload, fetchStars, formatStars, parseLatestMacManifest } from './releases';

function mockFetch(body: unknown, status = 200) {
  return (async () => new Response(JSON.stringify(body), { status })) as typeof fetch;
}
const asset = (name: string) => ({ name, browser_download_url: `https://example.com/${name}` });

describe('macOS download metadata', () => {
  test('skips drafts and releases without DMGs, preferring Apple Silicon', async () => {
    const result = await fetchDownload(mockFetch([
      { draft: true, tag_name: 'v3', assets: [asset('draft.dmg')] },
      { draft: false, tag_name: 'v2', assets: [asset('app.zip')] },
      { draft: false, tag_name: 'v1.0.0', assets: [asset('intel.dmg'), asset('mac-arm64.dmg')] },
    ]));
    assert.deepEqual(result, { href: 'https://example.com/mac-arm64.dmg', version: '1.0.0' });
  });

  test('falls back to an available DMG', async () => {
    assert.deepEqual(await fetchDownload(mockFetch([
      { draft: false, tag_name: '1.0.0', assets: [asset('universal.dmg')] },
    ])), { href: 'https://example.com/universal.dmg', version: '1.0.0' });
  });

  test('rejects failed and empty lookups so a build cannot publish an empty label', async () => {
    await assert.rejects(fetchDownload(mockFetch({}, 403)), /403/);
    await assert.rejects(fetchDownload(mockFetch([])), /No macOS release/);
  });

  test('parses latest-mac.yml manifest into the latest DMG URL', () => {
    const parsed = parseLatestMacManifest(
      `version: 2.0.5\nfiles:\n  - url: Powermove-2.0.5-mac-arm64.zip\npath: Powermove-2.0.5-mac-arm64.zip\n`,
    );
    assert.deepEqual(parsed, {
      href: 'https://github.com/iterative-computer/powermove/releases/download/v2.0.5/Powermove-2.0.5-mac-arm64.dmg',
      version: '2.0.5',
    });
    assert.equal(parseLatestMacManifest('version: 2.0.5\n'), null);
  });

  test('prefers the unthrottled latest-mac.yml manifest and falls back to the REST API', async () => {
    const manifestFetcher = (async (url: string | URL) => {
      if (String(url).endsWith('latest-mac.yml')) {
        return new Response('version: 2.0.6\npath: Powermove-2.0.6-mac-arm64.zip\n', { status: 200 });
      }
      return new Response('{}', { status: 403 });
    }) as typeof fetch;
    assert.deepEqual(await fetchLiveDownload(manifestFetcher), {
      href: 'https://github.com/iterative-computer/powermove/releases/download/v2.0.6/Powermove-2.0.6-mac-arm64.dmg',
      version: '2.0.6',
    });

    const apiFallbackFetcher = (async (url: string | URL) => {
      if (String(url).endsWith('latest-mac.yml')) {
        return new Response('not found', { status: 404 });
      }
      return new Response(
        JSON.stringify([{ draft: false, tag_name: 'v2.0.7', assets: [asset('Powermove-2.0.7-mac-arm64.dmg')] }]),
        { status: 200 },
      );
    }) as typeof fetch;
    assert.deepEqual(await fetchLiveDownload(apiFallbackFetcher), {
      href: 'https://example.com/Powermove-2.0.7-mac-arm64.dmg',
      version: '2.0.7',
    });
  });
});

describe('GitHub stars', () => {
  test('reads the stargazer count', async () => {
    assert.equal(await fetchStars(mockFetch({ stargazers_count: 230 })), 230);
  });

  test('returns null instead of failing the build when GitHub is unavailable', async () => {
    assert.equal(await fetchStars(mockFetch({}, 403)), null);
    assert.equal(await fetchStars(mockFetch({ stargazers_count: 'n/a' })), null);
    assert.equal(await fetchStars((async () => { throw new Error('offline'); }) as typeof fetch), null);
  });

  test('formats counts compactly', () => {
    assert.equal(formatStars(230), '230');
    assert.equal(formatStars(1000), '1k');
    assert.equal(formatStars(1240), '1.2k');
    assert.equal(formatStars(12400), '12k');
  });
});
