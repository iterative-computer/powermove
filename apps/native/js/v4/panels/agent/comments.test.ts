import { expect, test } from "bun:test";
import type { BuiltinEnv } from "../../src/builtin";
import type { Json } from "../../src/protocol";
import { commentBridge, type CommentBox } from "./comments";

function setup() {
  const heard = new Map<string, (data: Json) => void>();
  const sent: [string, any][] = [];
  const state: Partial<CommentBox> = {};
  let asked = 0;
  const env = {
    host: { identity: { project: "film" } },
    messages: {
      send: async (channel: string, data: Json) => void sent.push([channel, data]),
      on: (channel: string, run: (data: Json) => void) => {
        heard.set(channel, run);
        return () => heard.delete(channel);
      },
    },
    report: (e: unknown) => {
      throw e;
    },
  } as unknown as BuiltinEnv;
  const bridge = commentBridge(env, ({ asked: ask, ...change }) => {
    Object.assign(state, change);
    if (ask) asked++;
  });
  return { heard, sent, state, bridge, asked: () => asked };
}
const start = {
  id: "local-1",
  project: "film",
  composition: "main",
  place: "Main",
  time: "0:06",
};

test("the prompt announces itself, again when Comments loads later", () => {
  const x = setup();
  x.heard.get("aero-review:ready")!(null);
  expect(x.sent).toEqual([
    ["agent:comment-box", "film"],
    ["agent:comment-box", "film"],
  ]);
  x.bridge.stop();
  expect(x.heard.size).toBe(0);
});
test("only this project's Comments can be a target", () => {
  const x = setup();
  const target = { ...start, people: ["Dana"], files: [] };
  x.heard.get("aero-review:target")!(target);
  expect(x.state.target?.people).toEqual(["Dana"]);
  x.heard.get("aero-review:target")!({ ...target, project: "other" });
  expect(x.state.target).toBeUndefined();
  x.heard.get("aero-review:compose")!("other");
  expect(x.asked()).toBe(0);
  x.heard.get("aero-review:compose")!("film");
  expect(x.asked()).toBe(1);
});
test("a comment is done once Comments has it, at the frame it started on", async () => {
  const x = setup();
  const done = x.bridge.post(start, "Nice cut", []);
  const [channel, data] = x.sent.at(-1)!;
  expect(channel).toBe("agent:comment");
  expect(data).toMatchObject({ project: "film", text: "Nice cut", start });
  expect(x.bridge.post(start, "Twice", [])).rejects.toThrow("still being posted");
  x.heard.get("aero-review:posted")!({ key: "someone else" });
  x.heard.get("aero-review:posted")!({ key: data.key });
  await done;
});
test("a refusal or silence is reported, so the words stay", async () => {
  const x = setup();
  const refused = x.bridge.post(start, "Nice cut", []);
  x.heard.get("aero-review:posted")!({
    key: x.sent.at(-1)![1].key,
    error: "Open the local Aero demo to reconnect.",
  });
  expect(refused).rejects.toThrow("reconnect");
  await refused.catch(() => {});
  expect(x.bridge.post(undefined, "Nice cut", [], 5)).rejects.toThrow("did not answer");
});
