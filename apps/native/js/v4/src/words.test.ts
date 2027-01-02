import { expect, test } from "bun:test";
import { here } from "./words";

test("a sentence for the Mac says what another system has", () => {
  const said = {
    "This Mac": "This Computer",
    "This Mac can do it": "This computer can do it",
    "Use This Mac’s Version": "Use This Computer’s Version",
    "Keys stay in your Keychain, on this Mac.": "Keys stay in your password keyring, on this computer.",
    "Show in Finder": "Show in Folder",
    "on this MacBook": "on this MacBook",
  };
  for (const mac of Object.keys(said)) expect(here(mac, "other")).toBe(mac);
  globalThis.powermoveSystem = "linux";
  try {
    for (const [mac, other] of Object.entries(said)) expect(here(mac)).toBe(other);
    expect(here("Export (⌘E)", "Export (Ctrl+E)")).toBe("Export (Ctrl+E)");
  } finally {
    globalThis.powermoveSystem = undefined;
  }
});
