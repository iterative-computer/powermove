import { expect, test } from "bun:test";
import type { VNode } from "preact";
import { recorder } from "../../test/helpers";
import * as UI from "./index";

const lines = (stands: UI.Standing[]) =>
  UI.flow(stands, (s) => s).map((line) => line.length);
const repeat = (kind: UI.Standing, n: number) =>
  Array.from({ length: n }, () => kind);

test("values with marks go two or three to a line, and never leave one alone at four", () => {
  expect(lines(repeat("marked", 2))).toEqual([2]);
  expect(lines(repeat("marked", 3))).toEqual([3]);
  expect(lines(repeat("marked", 4))).toEqual([2, 2]);
  expect(lines(repeat("marked", 5))).toEqual([3, 2]);
  expect(lines(repeat("marked", 7))).toEqual([3, 2, 2]);
});

test("names and checks go two up, and a line never mixes how values stand", () => {
  expect(lines(repeat("named", 3))).toEqual([2, 1]);
  expect(lines(["marked", "named", "named", "check", "wide", "wide"])).toEqual([
    1, 2, 1, 1, 1,
  ]);
});

async function drawn(tree: VNode) {
  const { root } = recorder();
  await root.render(tree);
  const nodes = [...root.host.nodes.values()];
  return {
    root,
    texts: () => nodes.filter((n) => n.type === "text"),
    id: (id: string) => nodes.find((n) => n.props.id === id)!,
  };
}

test("a value's field takes its label and its mark from its place", async () => {
  const f = await drawn(
    <UI.Values>
      <UI.Value label="Width" mark="width">
        <UI.NumberField id="w" value={12} binding="w" unit="px" />
      </UI.Value>
      <UI.Value label="Amount">
        <UI.NumberField id="a" value={3} binding="a" unit="px" />
      </UI.Value>
    </UI.Values>,
  );
  expect(f.id("w").props.label).toBe("Width");
  expect(f.id("w").props.metadata).toMatchObject({
    prefix: UI.MARKS.width,
    quietUnit: true,
  });
  // Named over its well: no mark, and its unit is written.
  expect(f.id("a").props.label).toBe("Amount");
  expect(f.id("a").props.metadata ?? {}).not.toHaveProperty("prefix");
  expect(f.id("a").props.metadata ?? {}).not.toHaveProperty("quietUnit");
  await f.root.dispose();
});

test("a section with nothing in it is its title and what adds to it", async () => {
  let added = 0;
  const f = await drawn(
    <UI.Section
      label="Shake"
      open
      inert
      onChange={() => {}}
      actions={
        <UI.SectionAction
          id="add"
          label="Add Shake"
          symbol="plus"
          onActivate={() => added++}
        />
      }
    />,
  );
  const add = f.id("add");
  expect(add.props.label).toBe("Add Shake");
  await f.root.dispatch(
    {
      revision: f.root.inspect().revision,
      target: add.id,
      preventDefault: false,
      deliveries: [{ id: add.id, capture: false }],
    },
    "click",
    {},
  );
  expect(added).toBe(1);
  await f.root.dispose();
});
