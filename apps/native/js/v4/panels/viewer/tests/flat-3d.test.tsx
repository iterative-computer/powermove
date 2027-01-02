import { expect, test } from "bun:test";
import { ViewerPanel, type ViewerActions } from "../panel";
import { fixture, recorder } from "./helpers";

const actions: ViewerActions = { drive() {}, open() {}, command() {} };

test("2.5D shows the navigation switch without Studio preview quality", async () => {
  const state = fixture();
  state.model!.studio = { tier: "fast", look: "camera", hasScene: false };
  const { root } = recorder();
  await root.render(<ViewerPanel state={state} actions={actions} />);
  const ids = root.inspect().nodes.map((node) => node.props.id);
  expect(ids).toContain("viewer.dimension");
  expect(ids).not.toContain("viewer.studio.tier");
  await root.dispose();
});

test("a narrow viewer's switch shows symbols, then the name goes, then the zoom", async () => {
  const seen = async (width?: number) => {
    const state = fixture();
    state.model!.studio = { tier: "fast", look: "camera", hasScene: true, width };
    state.model!.fit = true;
    state.host.transport = null;
    const { root } = recorder();
    await root.render(<ViewerPanel state={state} actions={{ ...actions, tabMenu: async () => null }} />);
    const nodes = root.inspect().nodes;
    const symbols = nodes.flatMap((n) => (n.props.attr as { symbol?: string } | undefined)?.symbol ?? []);
    const has = (id: string) => nodes.some((n) => n.props.id === id);
    await root.dispose();
    return [symbols.filter((s) => s === "camera" || s === "cube").length, nodes.some((n) => `${n.props.id}`.startsWith("timeline:tab:")), has("viewer.zoom"), has("viewer.quality")];
  };
  expect(await seen()).toEqual([0, true, true, true]);
  expect(await seen(400)).toEqual([0, true, true, true]);
  expect(await seen(340)).toEqual([2, true, true, true]);
  expect(await seen(260)).toEqual([2, false, true, true]);
  expect(await seen(180)).toEqual([2, false, false, true]);
});
