import { expect, test } from "bun:test";
import { createRoot } from "../../src/index";
import { bindings, fixture } from "./fixtures";
import { noteDate, noteMeta, SettingsPanel } from "./index";

test("a note's quiet line says who kept it, when, and whether this turn did (S6)", () => {
  expect(noteMeta({ author: "agent", resolved: false }, "Today, 10:38 AM", true)).toBe(
    "Agent · Today, 10:38 AM · Kept in this turn",
  );
  expect(noteMeta({ author: "user", resolved: true }, "", false)).toBe("You · Resolved");
});

test("a note's time is the Mac's clock, not the bundled ICU zone rules (PMV-7)", () => {
  // The Mac keeps Vancouver on permanent UTC-7 (MST); V8's bundled ICU still
  // has PST, UTC-8. The host's offset is what the note reads by.
  const mst = () => -7 * 60;
  const pst = () => -8 * 60;
  const now = Date.UTC(2026, 11, 17, 9, 0);
  const kept = Date.UTC(2026, 11, 17, 8, 44);
  expect(noteDate(kept, now, mst)).toBe("Today, 1:44 AM");
  expect(noteDate(kept, now, pst)).toBe("Today, 12:44 AM");
  // Just past local midnight is today by the host's clock, yesterday by ICU's.
  const midnight = Date.UTC(2026, 11, 17, 7, 30);
  expect(noteDate(midnight, now, mst)).toBe("Today, 12:30 AM");
  expect(noteDate(midnight, now, pst)).toBe("Dec 16, 2026");
  expect(noteDate(undefined, now, mst)).toBe("");
  // By default it asks the runtime for the OS's offset (`__localOffset`).
  const host = globalThis as { __localOffset?: (at: number) => number };
  host.__localOffset = mst;
  try {
    expect(noteDate(kept, now)).toBe("Today, 1:44 AM");
  } finally {
    delete host.__localOffset;
  }
});
test("the notes a turn kept read so, and the first of them is where the window scrolls (S6)", async () => {
  const note = (id: string, kind: "goal" | "fact", text: string, updatedAt: number) => ({
    id,
    kind,
    text,
    author: "agent",
    updatedAt,
    resolved: false,
  });
  const { model } = fixture({
    project: { id: "p", name: "Fixture" },
    memory: {
      enabled: true,
      entries: [
        note("f1", "fact", "The client is Acme", 3),
        note("g1", "goal", "A 30 second cut", 1),
        note("f2", "fact", "The end card says Charge anywhere", 2),
      ],
      keptNotes: ["f1", "f2"],
    },
  });
  model.show("project", "memory");
  const root = createRoot(async (commit) => ({ accepted: true, revision: commit.baseRevision + 1 }));
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  await root.flush();
  const nodes = root.inspect().nodes;
  const texts = (id: number): string[] => {
    const node = nodes.find((n) => n.id === id)!;
    return [...(node.text ? [node.text] : []), ...node.children.flatMap(texts)];
  };
  const group = (label: string) => nodes.find((n) => n.props.role === "group" && n.props.label === label)!;
  const kept = (label: string) => texts(group(label).id).some((t) => t.endsWith("Kept in this turn"));
  expect(kept("The client is Acme")).toBe(true);
  expect(kept("The end card says Charge anywhere")).toBe(true);
  expect(kept("A 30 second cut")).toBe(false);
  // Facts list newest first, so the newest kept fact is the first kept note.
  const anchors = nodes.filter((n) => n.props.id === "settings.section.kept");
  expect(anchors.map((n) => n.props.label)).toEqual(["The client is Acme"]);
  await root.dispose();
});

test("a note beside its Forget asks its words to wrap, so Forget keeps its width (bug 4)", async () => {
  const text = "IMG_6476 0:02–0:05: the power bank changes hands, then the guest laughs and the camera pans to the street sign";
  const { model } = fixture({
    project: { id: "p", name: "Fixture" },
    memory: {
      enabled: true,
      forget: true,
      entries: [{ id: "n1", kind: "fact", text, author: "agent", updatedAt: 1, resolved: false }],
    },
  });
  model.show("project", "memory");
  const root = createRoot(async (commit) => ({ accepted: true, revision: commit.baseRevision + 1 }));
  await root.render(<SettingsPanel model={model} bindings={bindings} />);
  await root.flush();
  const nodes = root.inspect().nodes;
  const row = nodes.find((n) => n.props.role === "group" && n.props.label === text)!;
  const children = row.children.map((id) => nodes.find((n) => n.id === id)!);
  const copy = children.find(
    (n) => (n.props.metadata as { settingsLayout?: string } | undefined)?.settingsLayout === "copy",
  )!;
  expect(copy.props.metadata).toEqual({ settingsLayout: "copy", wrapTitle: 3 });
  const words = (id: number): string => {
    const node = nodes.find((n) => n.id === id)!;
    return (node.text ?? "") + node.children.map(words).join("");
  };
  // The note's words are the copy's first child: the row's title.
  expect(words(copy.children[0]!)).toBe(text);
  // Forget stands beside it, outside the copy: the row's trailing control.
  const trailing = children.filter((n) => n !== copy);
  expect(trailing.map((n) => [n.props.label, words(n.id)])).toContainEqual(
    expect.arrayContaining(["Forget"]),
  );
  await root.dispose();
});
