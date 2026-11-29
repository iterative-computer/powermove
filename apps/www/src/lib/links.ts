/* Forge does not have its own public GitHub organization yet, so the download,
   release, and star links keep pointing at the upstream Powermove repository.
   This is deliberate upstream compatibility: Forge builds on Powermove by
   Iterative Computer, and the upstream releases are the artifacts available
   today. Repoint these constants when the Forge organization exists — do not
   invent one. */

export const GITHUB = 'https://github.com/iterative-computer/powermove';
export const DISCORD = 'https://discord.gg/6ebptZF3Ch';
export const RELEASES_REPO = 'iterative-computer/powermove';
export const RELEASES = `https://github.com/${RELEASES_REPO}/releases`;
