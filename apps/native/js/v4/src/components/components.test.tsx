import { fileURLToPath } from "node:url";
import { test, expect } from "bun:test";
import type { ComponentChild } from "preact";
import { createRoot, type Commit } from "../index";
import type { SurfaceRoot } from "../renderer";
import * as UI from "./index";
import { replay } from "../../eval/native-wire";
import { read } from "../../test/reader";

function recorder() {
  const commits: Commit[] = [];
  const root = createRoot(async (commit) => {
    commits.push(structuredClone(commit));
    return { accepted: true, revision: commit.baseRevision + 1 };
  });
  return { root, commits };
}
function node(root: SurfaceRoot, kind: string) {
  return [...root.host.nodes.values()].find(
    (n) => n.props["data-pm-component"] === kind,
  )!;
}
async function event(
  root: SurfaceRoot,
  id: number,
  type: string,
  key?: string,
) {
  await root.dispatch(
    {
      revision: root.inspect().revision,
      target: id,
      preventDefault: true,
      deliveries: [{ id, capture: false }],
    },
    type,
    { key },
  );
}
/** Each part of the kit: what it is, how it is made, how it reads. */
const parts: [string, () => ComponentChild, string[]][] = [
  [
    "inspector-row",
    () => (
      <UI.InspectorRow label="Position">
        <UI.NumberField value={12} binding="x" unit="px" />
      </UI.InspectorRow>
    ),
    ['NumberInput "Position" = "12 pixels"'],
  ],
  [
    "number-field",
    () => (
      <UI.NumberField label="Opacity" value={100} binding="opacity" unit="%" />
    ),
    ['NumberInput "Opacity" = "100 percent"'],
  ],
  [
    "text-field",
    () => <UI.TextField label="Name" value="Authored 🎬" binding="name" />,
    ['TextInput "Name" = "Authored 🎬"'],
  ],
  [
    "text-field, multiline",
    () => (
      <UI.TextField
        label="Text"
        value={"Made with\nPowermove"}
        binding="text"
        multiline
      />
    ),
    ['TextInput "Text" = "Made with\\nPowermove"'],
  ],
  [
    "pop-up-button",
    () => (
      <UI.PopUpButton
        label="Quality"
        value={null}
        binding="quality"
        options={[
          { v: null, label: "Auto" },
          { v: false, label: "Draft" },
        ]}
      />
    ),
    ['ComboBox "Quality": Auto | Draft'],
  ],
  [
    "segmented-control",
    () => (
      <UI.SegmentedControl
        label="Axis"
        value="x"
        options={[{ id: "x", label: "X" }]}
        onChange={() => {}}
      />
    ),
    ['RadioGroup "Axis"', 'RadioButton "X" on'],
  ],
  [
    "checkbox",
    () => <UI.Checkbox label="Visible" value={false} binding="visible" mixed />,
    ['CheckBox "Visible" mixed'],
  ],
  [
    "toggle",
    () => <UI.Toggle label="Enabled" value={true} binding="enabled" />,
    ['CheckBox "Enabled" on'],
  ],
  [
    "colour-well",
    () => <UI.ColourWell label="Colour" value="#123456" binding="colour" />,
    ['ColorWell "Colour" = "#123456"'],
  ],
  [
    "disclosure-group",
    () => (
      <UI.DisclosureGroup label="Transform" open onChange={() => {}}>
        <UI.TextField label="Name" value="Layer" binding="name" />
      </UI.DisclosureGroup>
    ),
    ['DisclosureTriangle "Transform" open', 'TextInput "Name" = "Layer"'],
  ],
  [
    "list",
    () => (
      <UI.List label="Effects">
        <UI.ListItem label="Blur" selected onSelect={() => {}} />
      </UI.List>
    ),
    ['List "Effects"', 'ListItem "Blur" selected'],
  ],
  [
    "tree",
    () => (
      <UI.Tree label="Layers">
        <UI.TreeItem
          label="Group"
          expanded
          onExpand={() => {}}
          onSelect={() => {}}
        >
          <UI.Tree label="Children">
            <UI.TreeItem label="Layer" onSelect={() => {}} />
          </UI.Tree>
        </UI.TreeItem>
      </UI.Tree>
    ),
    [
      'Tree "Layers"',
      'TreeItem "Group" open',
      'Tree "Children"',
      'TreeItem "Layer"',
    ],
  ],
  [
    "toolbar-item",
    () => <UI.ToolbarItem label="Select" active />,
    ['Button "Select" on'],
  ],
  [
    "sheet-anchor",
    () => (
      <UI.SheetAnchor label="Composition Settings" anchor={0} open>
        <UI.TextField label="Name" binding="name" value="Composition" />
      </UI.SheetAnchor>
    ),
    ['Dialog "Composition Settings"', 'TextInput "Name" = "Composition"'],
  ],
  [
    "popover-anchor",
    () => (
      <UI.PopoverAnchor label="Colour" anchor={0} open onClose={() => {}}>
        <UI.ColourWell label="Colour" binding="colour" value="#abcdef" />
      </UI.PopoverAnchor>
    ),
    ['Dialog "Colour"', 'ColorWell "Colour" = "#abcdef"'],
  ],
  [
    "progress-row",
    () => <UI.ProgressRow label="Rendering" value={0.25} />,
    ['ProgressIndicator "Rendering" = "0.25"'],
  ],
  [
    "empty-state",
    () => (
      <UI.EmptyState
        label="No Effects"
        explanation="Add an effect to this layer."
        action={<UI.ToolbarItem label="Add Effect" />}
      />
    ),
    [
      'Group "No Effects"',
      '"Add an effect to this layer."',
      'Button "Add Effect"',
    ],
  ],
  [
    "switch",
    () => (
      <UI.SettingsRoot label="Settings">
        <UI.Switch label="Reopen Last Project" value binding="reopen" />
      </UI.SettingsRoot>
    ),
    ['Group "Settings"', 'Switch "Reopen Last Project" on'],
  ],
  [
    "secure-field",
    () => <UI.SecureField label="API Key" binding="keychain:provider" />,
    ['PasswordInput "API Key"'],
  ],
  [
    "colour-well, minimal",
    () => (
      <UI.ColorWell
        label="Background"
        value="color(display-p3 1 0.125 0 / .7)"
        binding="background"
        minimal
      />
    ),
    ['ColorWell "Background" = "color(display-p3 1 0.125 0 / .7)"'],
  ],
  [
    "colour-popover",
    () => (
      <UI.ColorPopover
        label="Background"
        binding="background"
        anchor={0}
        open
        fill
        onClose={() => {}}
      />
    ),
    ['Dialog "Background"'],
  ],
  [
    "form-group",
    () => (
      <UI.FormGroup title="Appearance">
        <UI.FormRow
          label="Appearance"
          detail="Follow your system setting."
          control={
            <UI.PopUpButton
              label="Appearance"
              value="system"
              binding="scheme"
              options={["system"]}
            />
          }
        />
      </UI.FormGroup>
    ),
    [
      '"Follow your system setting."',
      'ComboBox "Appearance" = "system": system',
    ],
  ],
  [
    "viewer-gizmo",
    () => (
      <UI.ViewerGizmo
        label="Scale Top Left"
        kind="transform"
        position={{ x: 12.5, y: -2 }}
      />
    ),
    ['Button "Scale Top Left"'],
  ],
  [
    "viewer-overlay",
    () => (
      <UI.ViewerOverlay label="Viewer Controls">
        <UI.PopUpButton
          id="viewer.zoom"
          label="Zoom"
          value="fit"
          binding="zoom"
          widthSample="Fit (100 %)"
          options={[
            { v: "fit", label: "Fit" },
            { v: "separator", label: "", separator: true },
            { v: "in", label: "Zoom In", keyEquivalent: "⌘=" },
          ]}
        />
      </UI.ViewerOverlay>
    ),
    [
      'Group "Viewer Controls"',
      'ComboBox "Zoom" = "Fit": Fit | — | Zoom In ⌘=',
    ],
  ],
  [
    "banner",
    () => (
      <UI.Banner
        label="Media offline in this frame"
        severity="warning"
        symbol="exclamationmark.triangle"
        action={<UI.PushButton label="Retry" />}
        onDismiss={() => {}}
      />
    ),
    [
      'Status "Media offline in this frame"',
      'Button "Retry"',
      'Button "Dismiss"',
    ],
  ],
  [
    "empty-state, with a symbol",
    () => (
      <UI.EmptyState
        label="No Composition"
        explanation="Open a project to start editing."
        symbol="sidebar.trailing"
      />
    ),
    ['Group "No Composition"', '"Open a project to start editing."'],
  ],
  [
    "push-button",
    () => <UI.PushButton label="Delete…" role="destructive" />,
    ['Button "Delete…"'],
  ],
];

test.each(parts)("%s reads as it should", async (name, part, lines) => {
  const { root, commits } = recorder();
  await root.render(part());
  const n = node(root, name.split(",")[0]);
  if (name === "text-field, multiline") expect(n.type).toBe("textarea");
  expect(read(commits).lines).toEqual(lines);
  expect(replay(commits).at(-1).components).toContain(n.id);
  root.dispose();
});
/** The kit's look, once for each part: tokens, and what the native side draws
 * it from. The panels' tests leave styles out, so a change here is a change of
 * look everywhere: read its diff. */
test("the kit's styles", async () => {
  const styles: Record<string, unknown> = {};
  for (const [name, part] of parts) {
    const { root } = recorder();
    await root.render(part());
    for (const { props, type } of root.host.nodes.values()) {
      const { menu, ...drawn } = (props.metadata as any)?.pmKit ?? {};
      const style = Object.entries(props.style ?? {}).map(
        ([key, value]: [string, any]) => [key, value.token ?? value],
      );
      const look = { ...Object.fromEntries(style), ...drawn };
      const own = props["data-pm-component"] ?? props["data-pm-slot"] ?? type;
      const known = Object.entries(styles).some(
        ([key, value]) =>
          key.endsWith(`› ${own}`) && Bun.deepEquals(value, look),
      );
      if (Object.keys(look).length && !known) styles[`${name} › ${own}`] = look;
    }
    root.dispose();
  }
  expect(styles).toMatchSnapshot();
});
test("row association, shared token column, unit colour and authored numeric descriptors survive the wire", async () => {
  const { root, commits } = recorder();
  await root.render(
    <UI.InspectorRow label="Position X">
      <UI.NumberField
        value={42.125}
        binding="original"
        min={-100}
        max={200}
        step={0.25}
        precision={3}
        unit="px"
      />
    </UI.InspectorRow>,
  );
  const n = node(root, "number-field");
  const row = replay(commits).at(-1);
  expect(row.nodes[n.id].props).toMatchObject({
    value: 42.125,
    binding: "original",
    step: 0.25,
    precision: 3,
    unit: "px",
    min: -100,
    max: 200,
  });
  expect(n.props.style).toMatchObject({
    unitColor: UI.token("colors.muted"),
    fontVariantNumeric: "tabular-nums",
    textAlign: "left",
  });
  // The host sizes a row's columns: the value slot pins no width.
  expect(
    [...root.host.nodes.values()].find(
      (n) => n.props["data-pm-slot"] === "value",
    )!.props.style,
  ).toBeUndefined();
  expect(n.props.labelledBy).toBeDefined();
  root.dispose();
});
test("segmented keyboard navigation skips disabled choices, requests focus and keeps one tab stop", async () => {
  const { root, commits } = recorder();
  const changes: string[] = [];
  const options = [
    { id: "x", label: "X" },
    { id: "y", label: "Y", disabled: true },
    { id: "z", label: "Z" },
  ];
  const render = (value: string) => (
    <UI.SegmentedControl
      label="Axis"
      options={options}
      value={value}
      onChange={(id) => changes.push(id)}
    />
  );
  await root.render(render("x"));
  const segments = [...root.host.nodes.values()].filter(
    (n) => n.props["data-pm-component"] === "segment",
  );
  await event(root, segments[0].id, "keydown", "ArrowRight");
  expect(changes).toEqual(["z"]);
  expect(node(root, "segmented-control").props.focusRequest).toBe(
    segments[2].props.id,
  );
  await root.render(render("z"));
  const row = replay(commits).at(-1);
  expect(row.diagnostics).toEqual([]);
  expect(row.focusOrder).toEqual([segments[2].id]);
  await event(root, segments[2].id, "keydown", "Home");
  expect(changes).toEqual(["z", "x"]);
  root.dispose();
});
test("disclosure removes hidden descendants from focus and accessibility together", async () => {
  const { root, commits } = recorder();
  let open = true;
  const render = () => (
    <UI.DisclosureGroup
      label="Transform"
      open={open}
      onChange={(v) => (open = v)}
    >
      <UI.TextField label="Name" value="Layer" binding="name" />
    </UI.DisclosureGroup>
  );
  await root.render(render());
  const hiddenId = node(root, "text-field").id;
  await event(root, node(root, "disclosure-button").id, "click");
  await root.render(render());
  const row = replay(commits).at(-1);
  expect(row.nodes[hiddenId]).toBeUndefined();
  expect(row.focusOrder).toEqual([node(root, "disclosure-button").id]);
  root.dispose();
});
test("list and tree expose selected state, neutral fill, full keyboard actions and disabled guards", async () => {
  const { root, commits } = recorder();
  const actions: unknown[] = [];
  await root.render(
    <UI.Tree label="Layers">
      <UI.TreeItem
        label="Group"
        selected
        expanded
        onSelect={() => actions.push("select")}
        onExpand={(v) => actions.push(v)}
      />
      <UI.TreeItem
        label="Locked"
        disabled
        onSelect={() => actions.push("wrong")}
      />
    </UI.Tree>,
  );
  const item = node(root, "tree-item");
  expect(item.props.style).toMatchObject({
    background: UI.token("colors.selected_fill"),
  });
  await event(root, item.id, "keydown", "ArrowLeft");
  await event(root, item.id, "keydown", "Enter");
  const disabled = [...root.host.nodes.values()].find(
    (n) => n.props.label === "Locked",
  )!;
  await event(root, disabled.id, "click");
  expect(actions).toEqual([false, "select"]);
  expect(replay(commits).at(-1).focusOrder).toEqual([item.id]);
  root.dispose();
});
test("popover Esc closes the innermost transient; closed anchors retain no subtree", async () => {
  const { root, commits } = recorder();
  let open = true;
  const render = () => (
    <UI.PopoverAnchor
      label="Colour"
      anchor={0}
      open={open}
      onClose={() => (open = false)}
    >
      <UI.TextField label="Hex" value="abcdef" binding="colour" />
    </UI.PopoverAnchor>
  );
  await root.render(render());
  await event(root, node(root, "popover-anchor").id, "keydown", "Escape");
  await root.render(render());
  expect(replay(commits).at(-1).accessibility).toHaveLength(1);
  expect(root.host.root.children).toHaveLength(0);
  root.dispose();
});
test("progress has explicit determinate and indeterminate states without a fake percentage", async () => {
  const { root } = recorder();
  await root.render(<UI.ProgressRow label="Rendering" />);
  expect(node(root, "progress-row").props["data-pm-indeterminate"]).toBe(true);
  expect(node(root, "progress-row").props.value).toBeUndefined();
  for (const value of [NaN, Infinity, -0.1, 1.1])
    expect(() => UI.ProgressRow({ label: "Rendering", value })).toThrow();
  root.dispose();
});
test("wire validator flags missing names, visual literals and undersized hit targets", async () => {
  const { root, commits } = recorder();
  await root.render(
    <UI.TextField
      value="text"
      binding="name"
      style={{
        height: 22,
        background: "red",
        minHeight: UI.token("metrics.symbol_action"),
      }}
    />,
  );
  const row = replay(commits).at(-1);
  expect(row.accepted).toBe(true);
  expect(row.diagnostics.map((d: { code: string }) => d.code).sort()).toEqual(
    ["missingLabel", "nonTokenValue", "nonTokenValue", "smallHitTarget"].sort(),
  );
  root.dispose();
});

test("UI kit bundles and mounts with no Node, Chromium, window, Buffer or global document", async () => {
  const { runInNewContext } = await import("node:vm");
  const build = await Bun.build({
    entrypoints: [
      fileURLToPath(new URL("./nodefree-fixture.tsx", import.meta.url)),
    ],
    target: "browser",
    format: "iife",
    minify: true,
  });
  expect(build.success).toBe(true);
  const context: {
    kitProbe?: Promise<unknown>;
    structuredClone: typeof structuredClone;
  } = { structuredClone };
  runInNewContext(await build.outputs[0].text(), context);
  expect(await context.kitProbe).toEqual({
    revision: 1,
    components: 3,
    process: "undefined",
    document: "undefined",
    window: "undefined",
    buffer: "undefined",
  });
});

test("inspector leading and trailing actions stay outside the shared value column", async () => {
  const { root, commits } = recorder();
  await root.render(
    <UI.InspectorRow
      label="Scale"
      leading={<UI.ToolbarItem label="Toggle Keyframe" />}
      trailing={<UI.ToolbarItem label="Link Axes" />}
    >
      <UI.NumberField value={100} binding="scale" unit="%" />
    </UI.InspectorRow>,
  );
  const slots = node(root, "inspector-row").children.map(
    (n) => n.props["data-pm-slot"],
  );
  expect(slots).toEqual(["leading", "label", "value", "trailing"]);
  expect(replay(commits).at(-1).diagnostics).toEqual([]);
  root.dispose();
});

test("a Viewer asks for the live picture and lays its tools and children over it", async () => {
  const { root, commits } = recorder();
  await root.render(
    <UI.Viewer
      fit="cover"
      inset={12}
      style={{ borderRadius: UI.token("metrics.panel_radius") }}
    >
      <text>Over it</text>
    </UI.Viewer>,
  );
  const surfaces = () =>
    [...root.host.nodes.values()]
      .filter((n) => n.props.surface)
      .map((n) => n.props.surface);
  expect(surfaces()).toEqual([
    "viewer.picture",
    "viewer.overlays",
    "viewer.gizmos",
    "viewer.comments",
  ]);
  const picture = [...root.host.nodes.values()].find(
    (n) => n.props.surface === "viewer.picture",
  )!;
  expect(picture.props.metadata).toEqual({ fit: "cover", inset: 12 });
  expect(replay(commits).at(-1).diagnostics).toEqual([]);
  await root.render(<UI.Viewer tools={false} />);
  expect(surfaces()).toEqual(["viewer.picture"]);
  expect(() => UI.Viewer({ inset: -1 })).toThrow(RangeError);
  root.dispose();
});
