import { test, expect } from "bun:test";
import { createRoot, type Commit } from "../src";
import { replay } from "../eval/native-wire";
test("real JSX commits validate in Rust and an invalid tail keeps the entire last tree", async () => {
  const commits: Commit[] = [];
  const root = createRoot(async (c) => {
    commits.push(c);
    return { accepted: true, revision: c.baseRevision + 1 };
  });
  await root.render(
    <div>
      <input checked={true} value="original" />
      <button>Run</button>
    </div>,
  );
  const input = root.host.root.firstChild!.children[0];
  await root.render(
    <div>
      <input checked={false} value="" />
      <button>Run</button>
    </div>,
  );
  await root.render(
    <div>
      <input value="original" />
      <button>Run</button>
    </div>,
  );
  const invalid: Commit = {
    baseRevision: 3,
    ops: [
      { op: "setProps", id: input.id, patch: { value: "partial" } },
      { op: "remove", id: 999999 },
    ],
  };
  const rows = replay([...commits, invalid, { baseRevision: 3, ops: [] }]);
  expect(rows.map((r) => r.accepted)).toEqual([true, true, true, false, true]);
  expect(rows[3].nodes).toEqual(rows[2].nodes);
  expect(rows[4].nodes[input.id].input.displayed).toBe("original");
});
