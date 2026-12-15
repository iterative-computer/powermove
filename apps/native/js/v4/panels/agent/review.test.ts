import { expect, test } from "bun:test";
import type { BuiltinEnv } from "../../src/builtin";
import type { Json } from "../../src/protocol";
import { fixture } from "./fixtures";
import type { Action, AgentModel } from "./contract";
import {
  reviewBridge,
  addReference,
  type ReviewItem,
  type ReviewOptions,
} from "./review";
const comment: ReviewItem = {
  kind: "comment",
  id: "a",
  text: "Move it 🟠",
  frame: 120,
  time: "0:04",
  author: "Dana",
  composition: "one",
};
function setup(installed = true) {
  const pub = fixture(),
    actions: Action[] = [],
    sent: Json[][] = [];
  const callbacks = new Map<string, (args: Json[]) => void>();
  let update = () => {},
    options: ReviewOptions | undefined;
  const env = {
    host: {
      identity: { project: pub.snapshot.projectId },
      // A built-in panel's plain project query has no composition or layers.
      query: async (_: string, channels?: string[]) => ({
        value:
          channels?.[0] === "composition"
            ? { id: "one" }
            : channels?.[0] === "layers"
              ? [{ name: "Title", id: "title", type: "text" }]
              : { project: pub.snapshot.projectId },
      }),
    },
    messages: {
      send: async (_: string, data: Json[]) => {
        if (installed) sent.push(data);
      },
      on: (channel: string, cb: () => void) => {
        callbacks.set(channel, cb);
        return () => callbacks.delete(channel);
      },
    },
    commands: {
      register: ({ id }: { id: string }, cb: (args: Json[]) => void) => {
        callbacks.set(id, cb);
        return () => callbacks.delete(id);
      },
    },
    report: console.error,
  } as unknown as BuiltinEnv;
  const model: AgentModel = {
    inspect: () => pub,
    subscribe: (cb) => {
      update = cb;
      return () => {
        update = () => {};
      };
    },
    dispatch: async (a) => {
      actions.push(a);
      if (a.type === "draft") pub.snapshot.draft.text = a.text;
      if (a.type === "citations") pub.snapshot.draft.citations = a.citations;
      update();
    },
  };
  const dispose = reviewBridge(env, model, (items) => (options = items));
  return {
    model,
    sent,
    callbacks,
    pub,
    actions,
    dispose,
    options: () => options,
    async change(text: string) {
      pub.snapshot.draft.text = text;
      update();
      await new Promise((done) => setTimeout(done));
    },
  };
}
test("Agent searches layers locally and never sends the draft or query to Comments", async () => {
  const x = setup();
  await x.change("private example @He");
  expect(x.sent).toEqual([["synthetic-project", "one", "1"]]);
  await x.change("private example @Hea");
  expect(x.sent).toHaveLength(1);
  expect(x.options()?.items[0]?.text).toBe("Title");
  x.callbacks.get("reviewItems")!(["synthetic-project", "1", [comment]]);
  expect(x.options()?.items).toHaveLength(2);
  await x.change("private example");
  x.callbacks.get("reviewItems")!(["synthetic-project", "1", [comment]]);
  expect(x.options()?.items).toEqual([]);
  x.dispose?.();
});
test("an inline reference preserves prose and includes the exact comment and frame once", async () => {
  const x = setup();
  await x.change("Move @Da");
  await addReference(x.model, comment, "Move @Da");
  await addReference(x.model, comment);
  expect(x.pub.snapshot.draft.text).toBe("Move ");
  expect(x.pub.snapshot.draft.citations).toHaveLength(1);
  expect(x.pub.snapshot.draft.citations![0]).toMatchObject({
    text: comment.text,
    end: comment.text.length,
    review: { frame: 120, author: "Dana" },
  });
  expect(x.actions.some((a) => a.type === "submit")).toBeFalse();
});
test("a stale picker or a different project cannot alter the draft", async () => {
  const x = setup();
  await x.change("New draft");
  await addReference(x.model, comment, "Old @Da");
  await x.callbacks.get("reviewDraft")!([
    { project: "other", reference: comment },
  ]);
  expect(x.actions).toHaveLength(0);
});
test("layers are available with no Aero extension", async () => {
  const x = setup(false);
  await x.change("@");
  expect(x.sent).toHaveLength(0);
  expect(x.options()?.items[0]?.kind).toBe("layer");
});
test("a saved @ draft asks again once Comments has loaded", async () => {
  const x = setup();
  x.callbacks.get("aero-review:ready")!([]);
  expect(x.sent).toHaveLength(0);
  await x.change("@");
  x.callbacks.get("aero-review:ready")!([]);
  expect(x.sent).toEqual([
    ["synthetic-project", "one", "1"],
    ["synthetic-project", "one", "1"],
  ]);
  x.dispose?.();
  expect(x.callbacks.size).toBe(0);
});
