import { z } from 'zod';
import { EXTENSION_API_VERSION, EXTENSION_API_VERSION_LEGACY, EXTENSION_ID, EXTENSION_PERMISSIONS, EXTENSION_VERSION, EXTENSION_VAR_KEY, isLinkOrigin, MANIFEST_LIMITS } from '../manifest';

/**
 * The extension API an app runs, sent to the Store as the `api` query: a decimal integer from 1 to
 * `EXTENSION_API_VERSION`, nothing else (no sign, zeros, fraction or hex). Apps from before apiVersion 4 (the v1 app,
 * older v2 builds) send none: the Store treats them as `EXTENSION_API_VERSION_LEGACY` and never offers them a release
 * with a newer `apiVersion`.
 */
export const ClientApi = z.string().regex(/^[1-9][0-9]{0,3}$/).transform(Number).pipe(z.number().max(EXTENSION_API_VERSION)).optional();
/** The `api` an app sent, or `null` when it is not one `ClientApi` takes (a bad request). */
export function clientApi(raw: string | undefined): number | null {
  const parsed = ClientApi.safeParse(raw);
  return parsed.success ? parsed.data ?? EXTENSION_API_VERSION_LEGACY : null;
}
export const Category = z.enum(['effects', 'transitions', 'panels', 'themes', 'commands', 'layers', 'tools']);
export const Permission = z.enum(EXTENSION_PERMISSIONS);
export type Permission = z.infer<typeof Permission>;
/** A manifest's `links`: origins `ui.openExternal` opens without asking. A registry that predates them sends none. */
export const Links = z.array(z.string().refine(isLinkOrigin)).max(MANIFEST_LIMITS.links).default([]);
export const Visibility = z.enum(['public', 'unlisted']);
export const Moderation = z.enum(['none', 'hidden', 'removed']);
export const Handle = z.string().regex(/^[a-z0-9][a-z0-9-]{1,38}$/);
/** One line a person typed: no control or direction-changing characters. */
const Line = z.string().trim().regex(/^[^\p{Cc}\p{Zl}\p{Zp}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]*$/u);
export const ProfileName = Line.max(50);
export const ProfileBio = Line.max(160);
/** A web page: `https`, a full host name, no sign-in in it. */
export const ProfileLink = z.string().trim().max(200).refine((value) => {
  if (!value) return true;
  const url = URL.canParse(value) ? new URL(value) : null;
  return url?.protocol === 'https:' && !url.username && !url.password && /^[^.].*\.[^.]+$/.test(url.hostname);
});
export const Slug = z.string().regex(EXTENSION_ID);
export const Version = z.string().regex(EXTENSION_VERSION);
export const Sha1 = z.string().regex(/^[a-f0-9]{40}$/);
export const Sha256 = z.string().regex(/^[a-f0-9]{64}$/);
export const Uuid = z.uuid();
export const IsoDate = z.iso.datetime();
export const VarDecl = z.object({
  key: z.string().regex(EXTENSION_VAR_KEY),
  label: z.string().min(1).max(80),
  secret: z.boolean().optional(),
  required: z.boolean().optional(),
  hint: z.string().max(200).optional()
});
export type VarDecl = z.infer<typeof VarDecl>;
