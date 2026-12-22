import { test, expect } from "bun:test";
import { HostClient } from "../../src/host-api";
import { SettingsModel, type Publication } from "./model";
import { fixture, publication, extension, profileFor } from "./fixtures";

for (const project of [undefined, { id: "p", name: "Fixture" }])
  test(`default section, singleton window intent, continuous section order: ${!!project}`, () => {
    const { model, effects } = fixture({ project });
    model.show();
    model.show();
    expect(model.active).toBe("general");
    expect(model.availableSections).toEqual([
      "account",
      "general",
      ...(project ? ["project" as const] : []),
      "media",
      "shortcuts",
      "storage",
      "agents",
      "transcription",
      "extensions",
      "privacy",
      "about",
    ]);
    expect(effects.filter((e) => e[0] === "present")).toHaveLength(2);
    model.dispose();
  });
test("no-project requests fall back; missing project publications remove project rows", () => {
  const { model } = fixture();
  model.show("project");
  expect(model.active).toBe("general");
  model.publish(
    publication({ revision: 2, project: { id: "p", name: "Fixture" } }),
  );
  model.select("project");
  model.publish(publication({ revision: 3 }));
  expect(model.active).toBe("general");
  expect(model.rows.some((r) => r.section === "project")).toBe(false);
});
test("profile hydration preserves legacy keys, defaults and unknown authored values", async () => {
  const { model, settings, requests } = fixture();
  settings.set("previewMemoryMiB", 512);
  settings.set("themeMode", "extension-authored");
  await model.hydrate();
  expect(model.rows.find((r) => r.id === "preview-memory")?.value).toBe(512);
  expect(settings.get("themeMode")).toBe("extension-authored");
  expect(model.rows.find((r) => r.id === "appearance")?.value).toBe(
    "extension-authored",
  );
  expect(requests.map((r) => r.operation.type)).toEqual(
    Array(6).fill("settings.get"),
  );
  expect(model.rows.find((r) => r.id === "cloud-media")?.value).toBe(false);
  expect(model.rows.find((r) => r.id === "restore-windows")?.value).toBe(true);
  // Sharing usage data is on until it is turned off.
  expect(model.rows.find((r) => r.id === "share-usage-data")?.value).toBe(true);
  // Projects open in separate windows unless Tabs was chosen (PM-745).
  expect(model.rows.find((r) => r.id === "open-projects-in")?.value).toBe(
    "windows",
  );
});
test("preferences persist immediately through serialized v4 host acknowledgements", async () => {
  const { model, settings, requests } = fixture();
  expect(await model.write("appearance", "dark")).toBe(true);
  expect(await model.write("preview-memory", 0)).toBe(true);
  expect(await model.write("cloud-media", true)).toBe(true);
  expect(await model.write("restore-windows", false)).toBe(true);
  expect(await model.write("open-projects-in", "windows")).toBe(true);
  expect([...settings]).toEqual([
    ["themeMode", "dark"],
    ["previewMemoryMiB", 0],
    ["autoDownloadCloudMedia", true],
    ["restoreWindows", false],
    ["openProjectsIn", "windows"],
  ]);
  expect(requests.map((r) => r.expectedRevision)).toEqual([0, 1, 2, 3, 4]);
});
test("failed acknowledgement keeps the last accepted value and allows retry", async () => {
  const f = fixture();
  let reject = true;
  const host = new HostClient(
    { realm: "failure", generation: 1, project: "p" },
    async (request) => ({
      ...request,
      revision: 0,
      accepted: !reject,
      stateRevision: 0,
      error: reject ? "declined" : undefined,
    }),
  );
  const model = new SettingsModel(
    host,
    publication(),
    f.window,
    undefined,
    profileFor(host),
  );
  expect(await model.write("appearance", "dark")).toBe(false);
  expect(model.rows.find((r) => r.id === "appearance")?.value).toBe("system");
  expect(model.inspect().failedIds).toEqual(["appearance"]);
  reject = false;
  expect(await model.write("appearance", "dark")).toBe(true);
  expect(model.inspect().failedIds).toEqual([]);
});
test("invalid, disabled, non-finite and unsupported inputs never reach host", async () => {
  const { model, requests } = fixture();
  for (const [id, value] of [
    ["missing", 0],
    ["density", "Compact"],
    ["preview-memory", -1],
    ["preview-memory", NaN],
    ["appearance", "unknown"],
    ["cloud-media", 1],
  ] as const)
    expect(await model.write(id, value)).toBe(false);
  expect(requests).toHaveLength(0);
});
test("multi-window gate removes the restoration row", () =>
  expect(
    fixture({ multiWindow: false }).model.rows.some(
      (r) => r.id === "restore-windows",
    ),
  ).toBe(false));
test("Download Updates Automatically shows only in an app that updates itself, on by default", async () => {
  expect(fixture().model.rows.some((r) => r.id === "auto-update")).toBe(false);
  const { model, settings } = fixture({ updates: true });
  expect(model.rows.find((r) => r.id === "auto-update")).toMatchObject({
    section: "general",
    group: "Updates",
    label: "Download Updates Automatically",
    control: "switch",
    value: true,
    profileKey: "autoDownloadUpdates",
  });
  expect(await model.write("auto-update", false)).toBe(true);
  expect([...settings]).toEqual([["autoDownloadUpdates", false]]);
  expect(model.rows.find((r) => r.id === "auto-update")?.value).toBe(false);
});
test("search spans details, option labels, transcription and extension details", async () => {
  const { model, effects } = fixture({
    extensions: [{ ...extension(), about: "Quantum fixture" }],
    speech: [
      {
        id: "speech",
        name: "Fixture speech",
        size: "Fixture size",
        state: "available",
      },
    ],
  });
  await model.search("instant");
  expect([...model.matches.rows]).toEqual(["preview-memory"]);
  await model.search("1 GB");
  expect([...model.matches.rows]).toEqual(["preview-memory"]);
  await model.search("Quantum");
  expect([...model.matches.extensions]).toEqual(["fixture-0"]);
  expect(model.visibleSections).toEqual(["extensions"]);
  await model.search("speech");
  expect(model.visibleSections).toEqual(["transcription"]);
  await model.search("no-fixture-match");
  expect(model.matches.count).toBe(0);
  expect(effects.at(-1)).toEqual([
    "announce",
    "No Results. Try a different search.",
  ]);
});
test("worker search retains previous results and drops stale completion", async () => {
  const { model } = fixture();
  const before = model.matches;
  const older = model.search("instant");
  expect(model.matches).toBe(before);
  expect(model.searching).toBe(true);
  const newer = model.search("Appearance");
  await Promise.all([older, newer]);
  expect([...model.matches.rows]).toEqual(["appearance"]);
  expect(model.searching).toBe(false);
});
test("sidebar arrows/Home/End navigate matching sections only; scroll tracking changes title", async () => {
  const { model, effects } = fixture();
  model.show();
  model.navigate("End");
  expect(model.active).toBe("about");
  model.navigate("Home");
  expect(model.active).toBe("account");
  model.navigate("ArrowDown");
  expect(model.active).toBe("general");
  model.navigate("ArrowUp");
  expect(model.active).toBe("account");
  await model.search("instant");
  model.navigate("End");
  expect(model.active).toBe("general");
  await model.search("");
  model.trackSection("agents");
  expect(effects.at(-1)).toEqual(["title", "agents"]);
  await model.search("instant");
  model.select("account");
  expect(model.active).toBe("account");
  expect(model.query).toBe("");
});
test("reduced motion navigation jumps through the host contract", () => {
  const { model, effects } = fixture();
  model.reduceMotion = true;
  model.select("agents");
  expect(effects.at(-1)).toEqual([
    "scroll",
    { section: "agents", reduceMotion: true },
  ]);
});
test("a turn's Remembered row opens Project at its memory notes", () => {
  const { model, effects } = fixture({ project: { id: "p", name: "Fixture" } });
  model.show("project", "memory");
  expect(model.active).toBe("project");
  expect(effects.at(-1)).toEqual(["scroll", { section: "memory", reduceMotion: true }]);
  model.show("general", "memory");
  expect(effects.at(-1)).toEqual(["scroll", { section: "general", reduceMotion: true }]);
  model.dispose();
});
test("opened cold from a Remembered row, Settings lands on Project's notes once the project arrives", () => {
  // The window opens before its project is published (PMV-7 design review B2).
  const { model, effects } = fixture();
  model.show("project", "memory");
  expect(model.active).toBe("general");
  model.publish(publication({ revision: 2, project: { id: "p", name: "Fixture" } }));
  expect(model.active).toBe("project");
  expect(effects.at(-2)).toEqual(["scroll", { section: "memory", reduceMotion: true }]);
  expect(effects.at(-1)).toEqual(["title", "project"]);
  // Once shown, a later publication leaves the page where the person is.
  model.select("general");
  model.publish(publication({ revision: 3, project: { id: "p", name: "Fixture" } }));
  expect(model.active).toBe("general");
  model.dispose();
});
test("a Remembered row's kept notes open Settings at the first of them (S6)", () => {
  const note = (id: string) => ({ id, kind: "fact" as const, text: id, author: "agent", resolved: false });
  const memory = (keptNotes?: string[]) => ({
    enabled: true,
    entries: [note("m1"), note("m2")],
    ...(keptNotes ? { keptNotes } : {}),
  });
  const { model, effects } = fixture({ project: { id: "p", name: "Fixture" }, memory: memory(["m2"]) });
  model.show("project", "memory");
  expect(effects.at(-1)).toEqual(["scroll", { section: "kept", reduceMotion: true }]);
  // A kept note no longer listed (forgotten since) opens at the notes.
  model.publish(publication({ revision: 2, project: { id: "p", name: "Fixture" }, memory: memory(["gone"]) }));
  model.show("project", "memory");
  expect(effects.at(-1)).toEqual(["scroll", { section: "memory", reduceMotion: true }]);
  // Pressed again with the window open, the newly kept notes arrive after
  // it shows, and it goes to them; the same notes again leave it be.
  model.publish(publication({ revision: 3, project: { id: "p", name: "Fixture" }, memory: memory(["m1"]) }));
  expect(effects.filter((e) => e[0] === "scroll").at(-1)).toEqual(["scroll", { section: "kept", reduceMotion: true }]);
  const scrolls = effects.filter((e) => e[0] === "scroll").length;
  model.publish(publication({ revision: 4, project: { id: "p", name: "Fixture" }, memory: memory(["m1"]) }));
  expect(effects.filter((e) => e[0] === "scroll").length).toBe(scrolls);
  model.dispose();
});
test("opened cold, the kept notes are where Settings lands once the project arrives (S6)", () => {
  const { model, effects } = fixture();
  model.show("project", "memory");
  model.publish(publication({
    revision: 2,
    project: { id: "p", name: "Fixture" },
    memory: { enabled: true, entries: [{ id: "m1", kind: "fact", text: "Acme", author: "agent", resolved: false }], keptNotes: ["m1"] },
  }));
  expect(model.active).toBe("project");
  expect(effects.filter((e) => e[0] === "scroll").at(-1)).toEqual(["scroll", { section: "kept", reduceMotion: true }]);
  model.dispose();
});
test("Forget sends a listed note to the host, and nothing else (S5)", async () => {
  const note = { id: "m1", kind: "fact" as const, text: "Acme", author: "agent", resolved: false };
  const { model, actions } = fixture({
    project: { id: "p", name: "Fixture" },
    memory: { enabled: true, entries: [note], forget: true },
  });
  expect(await model.perform({ type: "row", id: "memory.forget", action: "gone" })).toBe(false);
  expect(actions).toEqual([]);
  await model.perform({ type: "row", id: "memory.forget", action: "m1" });
  expect(actions).toEqual([{ type: "row", id: "memory.forget", action: "m1" }]);
  // A host that doesn't offer Forget gets none.
  const off = fixture({ project: { id: "p", name: "Fixture" }, memory: { enabled: true, entries: [note] } });
  expect(await off.model.perform({ type: "row", id: "memory.forget", action: "m1" })).toBe(false);
  expect(off.actions).toEqual([]);
});
test("a page asked for before its project is dropped once the person picks another", () => {
  const { model } = fixture();
  model.show("project", "memory");
  model.select("agents");
  model.publish(publication({ revision: 2, project: { id: "p", name: "Fixture" } }));
  expect(model.active).toBe("agents");
  model.dispose();
});
test("Escape clears search, then closes detail, then window and restores editor focus", async () => {
  const { model, effects } = fixture({ extensions: [extension()] });
  model.show();
  model.viewExtension("fixture-0");
  await model.search("Fixture");
  model.key({ key: "Escape" });
  await Promise.resolve();
  expect(model.query).toBe("");
  expect(model.detailId).toBe("fixture-0");
  model.key({ key: "Escape" });
  expect(model.detailId).toBeUndefined();
  expect(model.open).toBe(true);
  model.key({ key: "Escape" });
  expect(model.open).toBe(false);
  expect(effects.at(-1)).toEqual(["close"]);
});
test("Cmd/Ctrl comma toggle, exact modifiers, repeat guard, Cmd F and Cmd W", () => {
  const { model, effects } = fixture();
  expect(model.key({ key: ",", metaKey: true, shiftKey: true })).toBe(false);
  model.key({ key: ",", metaKey: true });
  expect(model.open).toBe(true);
  model.key({ key: ",", metaKey: true, repeat: true });
  expect(model.open).toBe(true);
  model.key({ key: "f", metaKey: true });
  expect(effects.at(-1)).toEqual(["focus"]);
  model.key({ key: "w", metaKey: true });
  expect(model.open).toBe(false);
  model.key({ key: ",", ctrlKey: true });
  expect(model.open).toBe(true);
  model.key({ key: ",", metaKey: true });
  expect(model.open).toBe(false);
  expect(model.key({ key: "Space" })).toBe(false);
});
test("extension filters, in-place details and stale publications preserve identity", () => {
  const { model } = fixture({
    extensions: [extension(), { ...extension(1), type: "Editor Tools" }],
  });
  model.filterExtensions("Fixture 1", "Editor Tools");
  expect(model.extensions.map((e) => e.id)).toEqual(["fixture-1"]);
  model.viewExtension("fixture-0");
  expect(model.detail).toBeUndefined();
  model.viewExtension("fixture-1");
  expect(model.detail?.id).toBe("fixture-1");
  expect(model.publish(publication({ revision: 1 }))).toBe(false);
  expect(model.detail?.id).toBe("fixture-1");
  expect(model.publish(publication({ revision: 2 }))).toBe(true);
  expect(model.detail).toBeUndefined();
});
test("60k extension virtual range is bounded; stable first-visible anchor survives prepend", () => {
  const extensions = Array.from({ length: 60_000 }, (_, i) => extension(i));
  const { model } = fixture({ extensions });
  model.viewport("Effects", 30_000, 20);
  expect(model.extensions.length).toBe(60_000);
  expect(model.extensionList("Effects").rows.slice(...model.extensionList("Effects").range)).toHaveLength(60);
  expect(model.extensionList("Effects").range).toEqual([29_980, 30_040]);
  model.publish(
    publication({
      revision: 2,
      extensions: [extension(60_000), ...extensions],
    }),
  );
  expect(model.extensionList("Effects").range).toEqual([29_981, 30_041]);
  expect(model.extensionList("Effects").anchorId).toBe("fixture-30000");
  for (const args of [
    [-1, 20],
    [NaN, 2],
    [0, Infinity],
    [0.1, 1],
  ])
    expect(() => model.viewport("Effects", args[0], args[1])).toThrow();
});
test("model service actions acknowledge; archive never invokes a raw delete", async () => {
  const { model, actions } = fixture({
    extensions: [extension(), { ...extension(1), canArchive: false }],
  });
  expect(
    await model.perform({ type: "extension.archive", id: "fixture-1" }),
  ).toBe(false);
  expect(
    await model.perform({ type: "extension.archive", id: "fixture-0" }),
  ).toBe(true);
  expect(actions).toEqual([{ type: "extension.archive", id: "fixture-0" }]);
  expect(
    await model.perform({ type: "row", id: "density", action: "invented" }),
  ).toBe(false);
});
test("a published account row replaces the disabled catalogue row and performs its action", async () => {
  const { model, actions } = fixture();
  expect(model.rows.find((r) => r.id === "account.chatgpt")?.disabled).toBe(
    true,
  );
  model.publish(
    publication({
      revision: 2,
      rows: [
        {
          id: "account.chatgpt",
          section: "agents",
          group: "Subscriptions",
          label: "ChatGPT",
          control: "action",
          action: "account.connect",
          actionLabel: "Sign In…",
        },
      ],
    }),
  );
  expect(
    await model.perform({
      type: "row",
      id: "account.chatgpt",
      action: "account.connect",
    }),
  ).toBe(true);
  expect(actions).toEqual([
    { type: "row", id: "account.chatgpt", action: "account.connect" },
  ]);
});
test("a sign-in waiting on the browser performs Enter Code, Open Sign-In Page and Cancel, and nothing else", async () => {
  const { model, actions } = fixture();
  model.publish(
    publication({
      revision: 2,
      rows: [
        {
          id: "providers.claude",
          section: "providers",
          group: "Anthropic (Claude Code)",
          label: "Sign in with Claude",
          control: "action",
          action: "providers.claude.cancel",
          actionLabel: "Cancel",
          secondaryAction: "providers.claude.open-sign-in",
          secondaryActionLabel: "Open Sign-In Page",
          codeAction: "providers.claude.enter-code",
          codeActionLabel: "Enter Code…",
        },
      ],
    }),
  );
  for (const action of [
    "providers.claude.enter-code",
    "providers.claude.open-sign-in",
    "providers.claude.cancel",
  ])
    expect(await model.perform({ type: "row", id: "providers.claude", action })).toBe(true);
  expect(
    await model.perform({ type: "row", id: "providers.claude", action: "providers.claude.sign-out" }),
  ).toBe(false);
  expect(actions).toEqual([
    { type: "row", id: "providers.claude", action: "providers.claude.enter-code" },
    { type: "row", id: "providers.claude", action: "providers.claude.open-sign-in" },
    { type: "row", id: "providers.claude", action: "providers.claude.cancel" },
  ]);
});
test("secure input cannot be persisted or published through ordinary row writes", async () => {
  const { model, actions, requests } = fixture();
  expect(await model.write("account.key", "synthetic-key")).toBe(false);
  expect(
    await model.perform({
      type: "write",
      id: "account.key",
      value: "synthetic-key",
    }),
  ).toBe(false);
  expect(actions).toEqual([]);
  expect(requests).toEqual([]);
});
for (const [state, action] of [
  ["available", "download"],
  ["downloading", "cancel"],
  ["installed", "remove"],
  ["error", "retry"],
] as const)
  test(`speech ${state} routes ${action} through the service`, async () => {
    const { model, actions } = fixture({
      speech: [{ id: "m", name: "Fixture", size: "Fixture", state }],
    });
    expect(await model.perform({ type: "speech", id: "m", action })).toBe(true);
    expect(actions).toEqual([{ type: "speech", id: "m", action }]);
    expect(await model.perform({ type: "speech", id: "missing", action })).toBe(
      false,
    );
  });
test("dispose suppresses late hydration and service publications", async () => {
  const { model, effects } = fixture();
  const pending = model.hydrate();
  model.dispose();
  await pending;
  expect(model.publish(publication({ revision: 99 }))).toBe(false);
  model.show();
  expect(effects).toEqual([]);
});
test("in-flight duplicate writes are suppressed and retired project results are fenced", async () => {
  let resolve!: (value: Publication) => void;
  const f = fixture();
  const model = new SettingsModel(
    f.host,
    publication({ extensions: [extension()] }),
    f.window,
    {
      perform: () =>
        new Promise((r) => {
          resolve = r;
        }),
    },
  );
  const pending = model.perform({ type: "extension.archive", id: "fixture-0" });
  expect(
    await model.perform({ type: "extension.archive", id: "fixture-0" }),
  ).toBe(false);
  model.publish(
    publication({ revision: 3, project: { id: "new", name: "Fixture" } }),
  );
  resolve(publication({ revision: 100 }));
  expect(await pending).toBe(false);
  expect(model.publication.revision).toBe(3);
});

test("retired controller cannot enqueue new preference writes or native effects", async () => {
  const { model, effects, requests } = fixture();
  model.show();
  model.dispose();
  const before = effects.length;
  expect(await model.write("appearance", "dark")).toBe(false);
  await model.hydrate();
  model.select("agents");
  model.close();
  model.trackSection("agents");
  expect(model.key({ key: "f", metaKey: true })).toBe(false);
  expect(requests).toEqual([]);
  expect(effects).toHaveLength(before);
});

test("ordinary extension-scoped settings client cannot read or write app preferences", async () => {
  const f = fixture();
  const model = new SettingsModel(f.host, publication(), f.window);
  await model.hydrate();
  expect(await model.write("appearance", "dark")).toBe(false);
  expect(model.rows.find((row) => row.id === "appearance")?.disabled).toBe(
    true,
  );
  expect(model.rows.find((row) => row.id === "preview-memory")?.disabled).toBe(
    true,
  );
  expect(f.requests).toEqual([]);
  model.dispose();
});

test("a choice made while the previous one saves is kept: the last choice is what is stored", async () => {
  const f = fixture();
  const stored: [string, unknown][] = [];
  const gates: (() => void)[] = [];
  const model = new SettingsModel(f.host, publication(), f.window, undefined, {
    scope: "kernel-profile",
    getSetting: (key) => f.host.getSetting(key),
    // Each save returns only when the test lets it.
    setSetting: async (key, value) => {
      await new Promise<void>((done) => gates.push(done));
      stored.push([key, value]);
      return { ...(await f.host.getSetting(key)), accepted: true };
    },
  });
  await model.hydrate();
  const appearance = () =>
    model.rows.find((row) => row.id === "appearance")?.value;
  // Dark, then Match System a moment later, while Dark is still saving.
  const dark = model.write("appearance", "dark");
  await Promise.resolve();
  expect(appearance()).toBe("dark");
  expect(await model.write("appearance", "system")).toBe(true);
  // The row shows the last choice at once, and stays open for another.
  expect(appearance()).toBe("system");
  expect(await model.write("appearance", "light")).toBe(true);
  expect(appearance()).toBe("light");
  // The earlier save returns; the last choice is saved after it.
  gates.shift()!();
  await new Promise((r) => setTimeout(r, 0));
  expect(gates).toHaveLength(1);
  gates.shift()!();
  expect(await dark).toBe(true);
  expect(stored).toEqual([
    ["themeMode", "dark"],
    ["themeMode", "light"],
  ]);
  expect(appearance()).toBe("light");
  expect(model.pending.size).toBe(0);
  model.dispose();
});
test("profile adapter declined acknowledgements never publish read or write values", async () => {
  const f = fixture();
  const model = new SettingsModel(f.host, publication(), f.window, undefined, {
    scope: "kernel-profile",
    getSetting: async (key) => ({
      ...(await f.host.getSetting(key)),
      accepted: false,
      value: "dark",
    }),
    setSetting: async (key, value) => ({
      ...(await f.host.getSetting(key)),
      accepted: false,
      value,
    }),
  });
  await model.hydrate();
  expect(model.rows.find((row) => row.id === "appearance")?.value).toBe(
    "system",
  );
  expect(await model.write("appearance", "dark")).toBe(false);
  expect(model.rows.find((row) => row.id === "appearance")?.value).toBe(
    "system",
  );
  expect(f.settings.size).toBe(0);
  model.dispose();
});

test("project memory is read-only, searchable and only available with a project", async () => {
  const { model } = fixture({
    project: { id: "p", name: "Synthetic" },
    memory: {
      enabled: false,
      entries: [
        {
          id: "note",
          kind: "decision",
          text: "Synthetic intent",
          why: "Synthetic reason",
          author: "agent",
          updatedAt: 1000,
          resolved: true,
        },
      ],
    },
  });
  model.show("project");
  expect(model.active).toBe("project");
  await model.search("Synthetic reason");
  expect(model.visibleSections).toEqual(["project"]);
  expect(model.publication.memory?.entries[0].text).toBe("Synthetic intent");
  expect(await model.write("note", "Changed")).toBe(false);
  model.publish(publication({ revision: 2 }));
  expect(model.availableSections).not.toContain("project");
  expect(model.active).toBe("general");
});

test("Shortcuts: found by command, menu or key, and its rows send their actions", async () => {
  const row = (
    id: string,
    label: string,
    chords: string[],
    keys: string[],
    patch = {},
  ) => ({
    id,
    menu: "Layer",
    label,
    keys,
    chords,
    changed: false,
    fixed: false,
    recording: false,
    ...patch,
  });
  const { model, actions } = fixture({
    shortcuts: {
      preset: "after-effects",
      changed: false,
      rows: [
        row(
          "rippleTrimIn",
          "Ripple Trim In Point to Playhead",
          ["alt+shift+["],
          ["⌥⇧["],
        ),
        row("toggleAudioSkimming", "Audio Skimming", ["alt+shift+s"], ["⌥⇧S"]),
        row("save", "Save", ["cmd+s"], ["⌘S"], { fixed: true, menu: "File" }),
      ],
      conflicts: [],
    },
  });
  model.show();
  expect(model.availableSections).toContain("shortcuts");
  const found = async (query: string) => {
    await model.search(query);
    return [...model.matches.rows].filter((id) => id.startsWith("shortcut."));
  };
  expect(await found("ripple trim")).toEqual(["shortcut.rippleTrimIn"]);
  expect(await found("⌥⇧S")).toEqual(["shortcut.toggleAudioSkimming"]);
  expect(await found("option-shift-s")).toEqual([
    "shortcut.toggleAudioSkimming",
  ]);
  expect(await found("opt shift [")).toEqual(["shortcut.rippleTrimIn"]);
  expect(await found("file")).toEqual(["shortcut.save"]);
  await model.search("");
  expect(
    await model.perform({ type: "shortcut", op: "record", id: "rippleTrimIn" }),
  ).toBe(true);
  // The menu bar's own keys are not the page's to change.
  expect(
    await model.perform({ type: "shortcut", op: "record", id: "save" }),
  ).toBe(false);
  expect(actions).toEqual([
    { type: "shortcut", op: "record", id: "rippleTrimIn" },
  ]);
  model.dispose();
});

test("extension categories combine search, capability and status", async () => {
  const { model } = fixture({
    extensions: [
      { ...extension(0), name: "Glow", includes: ["effects", "panels"] },
      { ...extension(1), name: "Glow Tools", enabled: false, attention: "error" },
      { ...extension(2), name: "Notes", type: "Panels", attention: "missing" },
      { ...extension(3), source: "Built in" },
    ],
  });
  model.show("extensions");
  expect(model.extensionCounts).toEqual({ all: 3, enabled: 2, off: 1, attention: 2 });
  model.filterExtensions("glow", "Panels");
  expect(model.extensions.map((item) => item.name)).toEqual(["Glow"]);
  expect(model.extensionCategory(model.extensions[0]!)).toBe("Panels");
  model.filterExtensions("", "All Types");
  model.setExtensionFilter("attention");
  expect(model.extensions.map((item) => item.name)).toEqual(["Glow Tools", "Notes"]);
  model.setExtensionFilter("off");
  expect(model.extensions.map((item) => item.name)).toEqual(["Glow Tools"]);
  await model.search("notes");
  expect(model.extensions).toEqual([]);
  model.dispose();
});

test("extension disclosure starts collapsed, persists across navigation, and auto-expands on search or type filter", () => {
  const { model } = fixture({
    extensions: [
      { ...extension(0), type: "Effects" },
      { ...extension(1), type: "Panels" },
    ],
  });
  model.show("extensions");
  expect(model.extensionGroupOpen("Effects")).toBe(false);
  expect(model.extensionGroupOpen("Panels")).toBe(false);
  model.setExtensionGroupOpen("Effects", true);
  model.select("general");
  model.select("extensions");
  expect(model.extensionGroupOpen("Effects")).toBe(true);
  expect(model.extensionGroupOpen("Panels")).toBe(false);
  model.filterExtensions("", "Panels");
  expect(model.extensionGroupOpen("Panels")).toBe(true);
  model.filterExtensions("", "All Types");
  expect(model.extensionGroupOpen("Panels")).toBe(false);
  model.filterExtensions("Fixture 1");
  expect(model.extensionGroupOpen("Panels")).toBe(true);
  model.dispose();
});
test("an extension's page asked for before the host lists it opens, with its History, when it is", async () => {
  const { model, actions } = fixture({ extensions: [] });
  model.openExtension("fixture-0");
  await Promise.resolve();
  expect(model.active).toBe("extensions");
  expect(model.detailId).toBeUndefined();
  expect(actions).toEqual([]);
  model.publish(publication({ revision: 5, extensions: [extension()] }));
  await Promise.resolve();
  expect(model.detailId).toBe("fixture-0");
  expect(actions).toEqual([{ type: "extension.history", id: "fixture-0" }]);
  model.dispose();
});
test("an extension's page opens from elsewhere whatever the list's filter hides, and asks for its History", async () => {
  const { model, actions } = fixture({ extensions: [{ ...extension(), enabled: false }] });
  model.show();
  model.setExtensionFilter("enabled");
  model.openExtension("fixture-0");
  await Promise.resolve();
  expect(model.active).toBe("extensions");
  expect(model.detailId).toBe("fixture-0");
  expect(actions).toEqual([{ type: "extension.history", id: "fixture-0" }]);
  model.openExtension("missing");
  expect(model.detailId).toBe("fixture-0");
  model.dispose();
});
