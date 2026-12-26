export const HANDLE_RE = /^[a-z0-9][a-z0-9-]{1,38}$/;
const RESERVED = new Set(['powermove','admin','store','api','git','auth','me','settings','help','support','www','cloud','team','official','google','github','apple','microsoft','openai','anthropic','meta','amazon','nvidia','adobe','figma']);
/** A handle nobody claims for themselves: one on the list, or one that spells `powermove` anywhere, hyphens aside. Checked when a handle is claimed; a handle already held stays. */
export function isReserved(handle: string): boolean { return handle.replace(/-/g, '').includes('powermove') || RESERVED.has(handle); }
/** A name that passes for Powermove's own, on a handle that isn't. */
export function isReservedName(name: string, handle: string): boolean {
  return name.normalize('NFKC').toLowerCase().replace(/[^a-z0-9]/g, '').includes('powermove') && !isReserved(handle);
}

export const RESERVED_EXTENSION_IDS = new Set([
  'project', 'theme', 'extension', 'extensions', 'frame', 'inspector', 'ext',
  'powermove', 'kernel', 'host', 'app', 'text', 'timeline', '3d', 'viewer',
  'toolbar', 'mods', 'keymap', 'effects-basic', 'keymap-default', 'layers-3d',
  'theme-default', 'transitions-basic'
]);
export function isReservedExtensionId(id: string): boolean { return RESERVED_EXTENSION_IDS.has(id); }
