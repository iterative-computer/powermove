/** What a sentence written for the Mac says on another system. Every sentence
 * is written once, as the Mac has it; `pm-environment`'s `here!` is the same
 * for the app's own. */

declare global {
  /** Set where the app isn't built for the Mac (the build writes it in). */
  var powermoveSystem: string | undefined;
}
/** A longer one stands before what it begins with. */
const WORDS: readonly (readonly [RegExp, string])[] = [
  [/ with Touch ID/g, ""],
  [/this Mac\b/g, "this computer"],
  // A title has every word large; a sentence only begins with it.
  [/^This Mac(?= [a-z])/g, "This computer"],
  [/This Mac\b/g, "This Computer"],
  [/your Keychain\b/g, "your password keyring"],
  [/Show in Finder\b/g, "Show in Folder"],
  [/ in Finder\b/g, " in your file manager"],
  [/ in System Settings\b/g, " in your system’s settings"],
];
/** `words` as this system has them, or `other` where it isn't a Mac. */
export function here(words: string, other?: string): string {
  if (!globalThis.powermoveSystem) return words;
  return other ?? WORDS.reduce((said, [mac, instead]) => said.replace(mac, instead), words);
}
