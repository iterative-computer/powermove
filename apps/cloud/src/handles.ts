export const HANDLE_RE = /^[a-z0-9][a-z0-9-]{1,38}$/;
/* `powermove` stays reserved for good: it is the shipped built-ins publisher in existing
   databases, and the rebrand doesn't hand its old handle out. `forge` is the new brand's. */
const RESERVED = new Set(['powermove', 'forge', 'admin', 'store', 'api', 'git', 'auth', 'me', 'settings', 'help', 'support', 'www', 'cloud', 'team', 'official', 'google', 'github', 'apple', 'microsoft', 'openai', 'anthropic', 'meta', 'amazon', 'nvidia', 'adobe', 'figma']);
export function isReserved(handle: string): boolean { return handle.startsWith('powermove-') || handle.startsWith('forge-') || RESERVED.has(handle); }

export const RESERVED_EXTENSION_IDS = new Set([
  'project', 'theme', 'extension', 'extensions', 'frame', 'inspector', 'ext',
  'powermove', 'forge', 'kernel', 'host', 'app', 'text', 'timeline', '3d', 'viewer',
  'toolbar', 'mods', 'keymap', 'effects-basic', 'keymap-default', 'layers-3d',
  'theme-default', 'transitions-basic'
]);
export function isReservedExtensionId(id: string): boolean { return RESERVED_EXTENSION_IDS.has(id); }
