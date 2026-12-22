import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

test("agents create, inspect and revise an Agent Group by stable layer id", async () => {
  const commands = [];
  const sandbox = {
    __registry: { effects: [], transitions: [], compositionTools: [] },
    __call(tool, body) {
      if (tool === "get_timeline") {
        return JSON.stringify({
          strips: [
            {
              id: "g",
              type: "group",
              smartControls: commands[0].smartControls,
            },
          ],
        });
      }
      assert.equal(tool, "apply_commands");
      commands.push(...JSON.parse(body).commands);
      return JSON.stringify({ results: [{ data: { id: "g" } }] });
    },
  };
  const source = ["geometry.js", "api.js"]
    .map((file) => readFileSync(new URL(`../src/script/${file}`, import.meta.url), "utf8"))
    .join("\n");
  vm.runInNewContext(source, sandbox);
  const { layers } = sandbox.pm;
  const controls = [{ layer: "a", path: "c.text", label: "Title" }];
  const group = await layers.agentGroup(["a", "b"], "Intro", controls);
  assert.equal(group, "g");
  const [created] = await layers.list();
  assert.deepEqual(JSON.parse(JSON.stringify(created.smartControls)), controls);
  assert.equal(created.agentControls, created.smartControls);
  await layers.setAgentControls(group, []);
  await layers.stretchAgentGroup(group, 1.5);
  assert.deepEqual(commands, [
    {
      type: "group_layers",
      targets: ["a", "b"],
      name: "Intro",
      smartControls: controls,
    },
    { type: "set_smart_controls", target: "g", controls: [] },
    { type: "stretch_smart_group", target: "g", factor: 1.5 },
  ]);
});
