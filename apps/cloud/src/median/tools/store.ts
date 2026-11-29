import { eq } from 'drizzle-orm';
import { defineConfig } from '@mediansh/agent-tools';
import type { Data } from '../../db/client';
import { extensions, publishers, releases, repos } from '../../db/schema';
import { RELEASES_PAGE, latestRelease } from '../release';
import { UNKNOWN, accountOf } from '../visitor';

/* The Store as the customer sees it (their published extensions) and the app's latest release. */

export function storeTools(data: Data) {
  return defineConfig({
    tools: {
      myExtensions: {
        description: 'The Store extensions the signed-in customer has published: their Store handle, and per extension its name, slug, latest version and date, whether it is public or unlisted, whether the Store hid or removed it or the latest version was withdrawn, and its install count. Use it when someone asks why their extension isn’t showing in the Store.',
        risk: 'low',
        input: {},
        async execute(_input, context) {
          const account = await accountOf(data.db, context);
          if (!account) return UNKNOWN;
          const [publisher] = await data.db.select().from(publishers).where(eq(publishers.userId, account.id)).limit(1);
          if (!publisher) return { known: true, handle: null, extensions: [] };
          const rows = await data.db.select({ repo: repos, extension: extensions, latest: releases }).from(repos)
            .innerJoin(extensions, eq(extensions.repoId, repos.id)).leftJoin(releases, eq(extensions.latestReleaseId, releases.id))
            .where(eq(repos.ownerId, publisher.id));
          return {
            known: true,
            handle: publisher.handle,
            verifiedPublisher: publisher.verifiedAt !== null,
            extensions: rows.map(({ repo, extension, latest }) => ({
              name: extension.name,
              slug: repo.slug,
              latestVersion: latest?.version ?? null,
              publishedAt: latest?.publishedAt.toISOString() ?? null,
              latestWithdrawn: Boolean(latest?.yankedAt),
              visibility: repo.visibility,
              store: repo.tombstonedAt ? 'deleted' : repo.moderation === 'none' ? 'listed' : repo.moderation,
              shownInStore: repo.visibility === 'public' && repo.moderation === 'none' && !repo.tombstonedAt,
              installs: extension.installCount,
            })),
          };
        },
      },
      latestVersion: {
        description: 'The latest Powermove release for Mac: its version, when it came out, the download link and the release notes link. Use it to tell someone whether they are up to date, or to give the download link to anyone stuck on an old version.',
        risk: 'low',
        input: {},
        async execute() {
          const release = await latestRelease(fetch);
          return release ?? { available: false, releases: RELEASES_PAGE };
        },
      },
    },
  });
}
