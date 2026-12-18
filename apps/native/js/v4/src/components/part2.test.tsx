import { test, expect } from "bun:test";
import { createRoot, type Commit } from "../index";
import * as UI from "./index";
import { replay } from "../../eval/native-wire";

function recorder() {
  const commits: Commit[] = [];
  const root = createRoot(async (commit) => {
    commits.push(structuredClone(commit));
    return { accepted: true, revision: commit.baseRevision + 1 };
  });
  return { root, commits };
}
test("Switch outside Settings is diagnosed without changing the old Toggle checkbox", async () => {
  const { root, commits } = recorder();
  await root.render(<UI.Switch label="Invalid switch" binding="test" value />);
  expect(
    replay(commits)
      .at(-1)
      .diagnostics.map((d: any) => d.code),
  ).toEqual(["switchOutsideSettings"]);
  await root.render(<UI.Toggle label="Enabled" binding="test" value />);
  expect(replay(commits).at(-1).diagnostics).toEqual([]);
  root.dispose();
});
test("SecureField rejects secret values and callbacks before any wire publication", () => {
  for (const extra of [
    { value: "synthetic-sensitive-text" },
    { control: "text" },
    { onInput: () => {} },
    { onChange: () => {} },
    { children: "secret" },
  ]) {
    expect(() =>
      UI.SecureField({
        label: "API Key",
        binding: "keychain:provider",
        ...extra,
      } as any),
    ).toThrow("only a native binding");
  }
});
test("ColourPopover Esc cancels and closed content is removed", async () => {
  const { root, commits } = recorder();
  const closes: boolean[] = [];
  const render = (open: boolean) => (
    <UI.ColourPopover
      label="Background"
      binding="background"
      anchor={0}
      open={open}
      onClose={(cancel) => closes.push(cancel)}
    />
  );
  await root.render(render(true));
  const n = [...root.host.nodes.values()].find(
    (n) => n.props["data-pm-component"] === "colour-popover",
  )!;
  await root.dispatch(
    {
      revision: root.inspect().revision,
      target: n.id,
      preventDefault: true,
      deliveries: [{ id: n.id, capture: false }],
    },
    "keydown",
    { key: "Escape" },
  );
  expect(closes).toEqual([true]);
  await root.render(render(false));
  expect(replay(commits).at(-1).accessibility).toHaveLength(1);
  root.dispose();
});
test("menu additions preserve the frozen primitive schema and typed values", async () => {
  const { root, commits } = recorder();
  await root.render(
    <UI.PopUpButton
      label="Resolution"
      binding="quality"
      value={null}
      widthSample="Auto (Quarter)"
      options={[
        {
          v: null,
          label: "Auto",
          detail: "Lowers resolution while playing to keep up",
        },
        { v: "separator", label: "", separator: true },
        { v: false, label: "Full", keyEquivalent: "⌘1" },
      ]}
    />,
  );
  const row = replay(commits).at(-1);
  expect(row.wireDiagnostics).toEqual([]);
  const n = Object.values(row.nodes).find(
    (n: any) => n.props["data-pm-component"] === "pop-up-button",
  ) as any;
  expect(n.props.options).toEqual([
    { v: null, label: "Auto" },
    { v: false, label: "Full" },
  ]);
  expect(n.props.metadata.pmKit.widthSample).toBe("Auto (Quarter)");
  expect(n.props.metadata.pmKit.menu[1].separator).toBe(true);
  expect(n.props.metadata.pmKit.menu[2].keyEquivalent).toBe("⌘1");
  root.dispose();
});
test("gizmo authored geometry is exact, finite and never scaled in JSX", async () => {
  for (const kind of [
    "transform",
    "rotation",
    "anchor",
    "path-vertex",
    "tangent",
  ] as const) {
    const { root, commits } = recorder();
    await root.render(
      <UI.ViewerGizmo
        label={kind}
        kind={kind}
        position={{ x: -0.125, y: 1000000.25 }}
        selected
      />,
    );
    expect(
      replay(commits)
        .at(-1)
        .diagnostics.filter((d: any) => d.code !== "missingDesignToken"),
    ).toEqual([]);
    root.dispose();
  }
  expect(() =>
    UI.ViewerGizmo({
      label: "Handle",
      kind: "transform",
      position: { x: NaN, y: 0 },
    }),
  ).toThrow("finite");
});
test("banner action and dismissal callbacks dispatch by stable id", async () => {
  const { root, commits } = recorder();
  let dismissed = 0;
  await root.render(
    <UI.Banner
      label="Couldn’t draw this frame. Showing the last good frame."
      severity="error"
      symbol="exclamationmark.triangle"
      action={<UI.PushButton label="Retry" />}
      onDismiss={() => dismissed++}
    />,
  );
  const n = [...root.host.nodes.values()].find(
    (n) => n.props.label === "Dismiss",
  )!;
  await root.dispatch(
    {
      revision: root.inspect().revision,
      target: n.id,
      preventDefault: true,
      deliveries: [{ id: n.id, capture: false }],
    },
    "click",
    {},
  );
  expect(dismissed).toBe(1);
  expect(replay(commits).at(-1).diagnostics).toEqual([]);
  root.dispose();
});
