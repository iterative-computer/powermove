import { eq, getTableColumns, inArray } from 'drizzle-orm';
import { alias } from 'drizzle-orm/pg-core';
import { publishers as publishersTable, repos as reposTable, releases as releasesTable } from './db/schema';
import type { Db } from './db/client';
import type { ExtensionDetailDto, LineageDto, ListingDto, PublisherDto, ReleaseDto } from '@powermove/registry/wire';
import type { InferSelectModel } from 'drizzle-orm';
import type { extensions, publishers, repos, releases } from './db/schema';
import type { ExtensionManifest } from '@powermove/registry/manifest';
type Repo = InferSelectModel<typeof repos>;
type Extension = InferSelectModel<typeof extensions>;
type Owner = InferSelectModel<typeof publishers>;
type Release = InferSelectModel<typeof releases>;
/** A release's row without its file inventory (`files`), which only the tree, file, objects and compare reads load. */
export const releaseColumns = (({ files: _files, scanWaivers: _scanWaivers, tarKey: _tarKey, ...columns }) => columns)(getTableColumns(releasesTable));
type ReleaseRow = Pick<Release, keyof typeof releaseColumns>;
/** What a listing and an update check read of a release: neither its manifest nor its file inventory. */
export const latestColumns = {
  id: releasesTable.id, version: releasesTable.version, publishedAt: releasesTable.publishedAt, apiVersion: releasesTable.apiVersion,
  sizeBytes: releasesTable.sizeBytes, yankedAt: releasesTable.yankedAt, permissions: releasesTable.permissions,
  treeSha: releasesTable.treeSha, tarSha256: releasesTable.tarSha256,
};
type Latest = Pick<Release, 'id' | 'version' | 'publishedAt' | 'apiVersion' | 'sizeBytes' | 'yankedAt' | 'permissions'>;
export function toPublisher(owner: Owner): PublisherDto {
  return {
    id: owner.id, handle: owner.handle, tombstoned: owner.tombstonedAt !== null, verified: owner.verifiedAt !== null,
    name: owner.name, avatarUrl: owner.avatarKey && `/v1/store/icons/${owner.avatarKey}`,
  };
}
export function toListing(repo: Repo, extension: Extension, owner: Owner, latest: Latest | null, lineage: LineageDto | null = null): ListingDto {
  return {
    repoId: repo.id, owner: toPublisher(owner), slug: repo.slug,
    name: extension.name, tagline: extension.tagline, category: extension.category as ListingDto['category'],
    iconUrl: extension.iconKey ? `/v1/store/icons/${extension.iconKey}` : null, visibility: repo.visibility,
    latest: latest ? { id: latest.id, version: latest.version, publishedAt: latest.publishedAt.toISOString(), apiVersion: latest.apiVersion, sizeBytes: latest.sizeBytes, yankedAt: latest.yankedAt?.toISOString() ?? null } : null,
    // What installing `latest` grants: that release's own, not another release's.
    permissions: latest?.permissions ?? [],
    installCount: extension.installCount, forkCount: extension.forkCount, licence: extension.licence, forkedFrom: lineage,
    createdAt: repo.createdAt.toISOString(), updatedAt: repo.updatedAt.toISOString()
  } satisfies ListingDto;
}
export function toRelease(row: ReleaseRow): ReleaseDto {
  const manifest = row.manifest as ExtensionManifest;
  return {
    id: row.id, repoId: row.repoId, version: row.version, commitSha: row.commitSha, treeSha: row.treeSha, tarSha256: row.tarSha256,
    apiVersion: row.apiVersion, fileCount: row.fileCount, sizeBytes: row.sizeBytes, notes: row.notes,
    publishedAt: row.publishedAt.toISOString(), yankedAt: row.yankedAt?.toISOString() ?? null, basedOnReleaseId: row.basedOnReleaseId,
    manifest: { id: manifest.id, name: manifest.name, version: manifest.version, apiVersion: manifest.apiVersion,
      contributes: manifest.contributes ?? [], vars: manifest.vars ?? [], permissions: row.permissions, links: manifest.links ?? [], forkedFrom: manifest.forkedFrom ?? null, description: manifest.description ?? null }
  } satisfies ReleaseDto;
}
export function toDetail(repo: Repo, extension: Extension, owner: Owner, latest: Latest | null, lineage: LineageDto | null, releaseRows: ReleaseRow[]): ExtensionDetailDto {
  return { ...toListing(repo, extension, owner, latest, lineage), about: extension.about, releases: releaseRows.map(toRelease), moderation: repo.moderation } satisfies ExtensionDetailDto;
}

/** Where each fork among `forks` started, by the fork's repo id, in one query. A fork whose origin is gone has none. */
export async function lineagesFor(db: Db, forks: Repo[]): Promise<Map<string, LineageDto>> {
  const ids = forks.filter((repo) => repo.forkedFromRepoId && repo.forkedFromReleaseId).map((repo) => repo.id);
  if (!ids.length) return new Map();
  const fork = alias(reposTable, 'fork');
  const rows = await db.select({ forkId: fork.id, repoId: reposTable.id, handle: publishersTable.handle, slug: reposTable.slug, releaseId: releasesTable.id, version: releasesTable.version })
    .from(fork).innerJoin(reposTable, eq(reposTable.id, fork.forkedFromRepoId)).innerJoin(releasesTable, eq(releasesTable.id, fork.forkedFromReleaseId))
    .innerJoin(publishersTable, eq(publishersTable.id, reposTable.ownerId)).where(inArray(fork.id, ids));
  return new Map(rows.map(({ forkId, ...lineage }) => [forkId, lineage satisfies LineageDto]));
}
export async function lineageFor(db: Db, repo: Repo): Promise<LineageDto | null> {
  return (await lineagesFor(db, [repo])).get(repo.id) ?? null;
}
