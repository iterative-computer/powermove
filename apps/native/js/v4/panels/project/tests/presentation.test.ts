import { expect, test } from "bun:test";
import type { SmallCopy } from "../contract";
import {
  accessibleName,
  cardActions,
  menuEntries,
  meta,
  projectMenuOptions,
  viewEntries,
  renditions,
} from "../presentation";
import { asset } from "./fixtures";

test("queued and generating previews use quiet per-clip preparation text", () => {
  expect(renditions({ proxy: "Queued" })).toBe("Preparing preview");
  expect(renditions({ proxy: { Generating: { percent: 42 } } })).toBe("Preparing preview 42%");
  expect(renditions({ proxy: { Ready: {} } })).toBe("Proxy");
  expect(renditions({ proxy: null, optimized: "Queued" })).toBe("Optimized Waiting");
});

test("footage that plays from a small copy says so, and where its original is", () => {
  const says = (small: SmallCopy) => {
    const row = asset();
    if (!("Asset" in row.data)) throw new Error("An asset expected");
    row.data.Asset[1].small = small;
    return [meta(row), accessibleName(row)];
  };
  // Without a size: that is the original's, which isn't here.
  expect(says("Here")[0]).toBe("Small Copy · MOV · 1920×1080 · 0:12");
  expect(says({ Getting: { percent: 40 } })[0]).toStartWith("Getting Original 40% · ");
  const [shown, spoken] = says({ Only: "On Ana’s drive" });
  expect(shown).toStartWith("Small Copy · On Ana’s drive · ");
  expect(spoken).toContain("Small Copy, On Ana’s drive");
  const labels = (command: import("../contract").Command, count = 0) =>
    menuEntries(
      [
        { command: { AddAsset: "a" }, enabled: true },
        { command, enabled: true },
        { command: { Replace: "a" }, enabled: true },
      ],
      undefined,
      count,
    ).map(({ label, separatorBefore }) => [label, separatorBefore]);
  expect(labels({ GetOriginals: { all: false } })).toEqual([
    ["Add Layer from Asset", false],
    ["Get Original", true],
    ["Replace File…", false],
  ]);
  expect(labels({ GetOriginals: { all: false } }, 2)[1]).toEqual(["Get Originals", true]);
  expect(labels({ GetOriginals: { all: true } })[1]).toEqual(["Get Originals", false]);
  expect(labels("StopOriginals").slice(1)).toEqual([
    ["Stop Getting Originals", false],
    ["Replace File…", false],
  ]);
});

test("project menu renders unused media commands and preserves their enabled state", () => {
  for (const enabled of [true, false]) {
    const entries = menuEntries([
      { command: "ImportFiles", enabled: true },
      { command: "SelectUnusedMedia", enabled },
      { command: "RemoveUnusedMedia", enabled },
    ]);
    expect(
      entries.slice(1).map(({ label, enabled, separatorBefore }) => ({
        label,
        enabled,
        separatorBefore,
      })),
    ).toEqual([
      { label: "Select Unused Media", enabled, separatorBefore: true },
      { label: "Remove Unused Media…", enabled, separatorBefore: false },
    ]);
  }
});

test("an offline asset has no card shortcut to Finder", () => {
  const card = asset("missing", "Offline");
  if ("Asset" in card.data)
    card.data.Asset[0].source_path = "/synthetic/missing.mov";
  expect(cardActions(card, 1).map(({ label }) => label)).not.toContain(
    "Show in Finder",
  );
});

test("native Project menu separates the unused media commands from import", () => {
  const entries = menuEntries([
    { command: "NewComposition", enabled: true },
    { command: { NewFolder: null }, enabled: true },
    { command: "ImportFiles", enabled: true },
    { command: { ImportFolder: null }, enabled: true },
    { command: "SelectUnusedMedia", enabled: false },
    { command: "RemoveUnusedMedia", enabled: false },
  ]);
  const [composition, folder, importFiles, importFolder, select, remove] =
    entries;
  expect(projectMenuOptions(entries)).toEqual([
    composition,
    folder,
    importFiles,
    importFolder,
    null,
    select,
    remove,
  ]);
  expect(projectMenuOptions(entries.slice(0, 4))).toEqual(entries.slice(0, 4));
});

test("a menu ends with the panel's layout, the shown one checked", () => {
  const [parted, list, grid] = projectMenuOptions(viewEntries("list"));
  expect(parted).toBeNull();
  expect(list).toMatchObject({ label: "View as List", checked: true });
  expect(grid).toMatchObject({ label: "View as Grid", checked: false });
});
