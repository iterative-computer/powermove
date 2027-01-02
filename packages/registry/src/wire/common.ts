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

/* Characters that end a line, turn it around, or show nothing: with one, a name could pass for another. */
const HIDDEN = /[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}\u2800\ufff9-\ufffb]/u;
/* Where such a one belongs: joining or parting letters, in scripts that write with it; between words, in those that put no
   space there; in an emoji made of several, or shown as text; in an old form of an ideograph; in a region's flag. */
const joined = ['Arabic', 'Syriac', 'Nko', 'Mongolian', 'Devanagari', 'Bengali', 'Gurmukhi', 'Gujarati', 'Oriya', 'Tamil', 'Telugu', 'Kannada', 'Malayalam', 'Sinhala', 'Khmer', 'Myanmar'];
const scripts = (names: string[]) => `[${names.map((name) => `\\p{Script_Extensions=${name}}`).join('')}]`;
const BELONGS = new RegExp([
  `(?<=${scripts(joined)})[\\u200c\\u200d]`, `(?<=${scripts(['Khmer', 'Myanmar', 'Thai', 'Lao'])})\\u200b`, String.raw`(?<=\p{Script=Mongolian})[\u180b-\u180d\u180f]`,
  String.raw`\p{Extended_Pictographic}[\ufe0f\p{Emoji_Modifier}]?(?:\u200d\p{Extended_Pictographic}[\ufe0f\p{Emoji_Modifier}]?)+`, String.raw`(?<=\p{Emoji})[\ufe0e\ufe0f]`,
  String.raw`(?<=\p{Ideographic})[\ufe00-\ufe02\u{e0100}-\u{e01ef}]`, String.raw`(?<=\u{1f3f4})[\u{e0030}-\u{e0039}\u{e0061}-\u{e007a}]{3,6}\u{e007f}`,
].join('|'), 'gu');
/** What a person calls something, as they type it: one line that shows all it says. Only for what comes in: a name from
    before this is still one. */
export const typedName = (longest: number) => z.string().trim().min(1).max(longest).refine((name) => !HIDDEN.test(name.replace(BELONGS, '')));
/** What someone wrote in more than a line, without the characters a name may not have. Its line breaks stay. */
export const shownText = (text: string): string => text.replace(/\r\n?|[\u0085\u2028\u2029]/g, '\n').split('\n').map((typed) => {
  const line = typed.replaceAll('\t', ' '), hidden = new RegExp(HIDDEN, 'gu');
  let shown = '', at = 0;
  for (const { 0: kept, index } of line.matchAll(BELONGS)) { shown += line.slice(at, index).replace(hidden, '') + kept; at = index + kept.length; }
  return shown + line.slice(at).replace(hidden, '');
}).join('\n').trim();
/** Two names that look the same have the same one of these, whatever their case and their spaces. A flag keeps what tells it from others. */
export const alike = (name: string): string => name.normalize('NFC').replace(/(?![\u{e0020}-\u{e007f}])\p{Default_Ignorable_Code_Point}/gu, '').replace(/\s+/g, ' ').toLowerCase();
