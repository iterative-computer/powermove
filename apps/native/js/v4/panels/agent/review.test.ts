import { expect, test } from "bun:test";
import type { BuiltinEnv } from "../../src/builtin";
import type { Json } from "../../src/protocol";
import { fixture } from "./fixtures";
import type { Action, AgentModel } from "./contract";
import { reviewBridge } from "./review";

function setup(installed = true) {
  const pub = fixture();
  const sent: Json[][] = [],
    actions: Action[] = [];
  let update = () => {};
  let capture = async (_: Json[]) => {};
  let insert = async (_: Json[]) => {};
  const env = {
    host: { identity: { project: pub.snapshot.projectId } },
    workspace: {
      getLayout: async () => ({
        contributedPanels: installed ? [{ id: "aero-review" }] : [],
      }),
      runCommand: async (_: string, args: Json[]) => sent.push(args),
      notify: async () => {},
    },
    commands: {
      register: ({ id }: { id: string }, cb: typeof insert) => {
        if (id === "reviewCapture") capture = cb;
        else insert = cb;
        return () => {};
      },
    },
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
    },
  };
  const dispose = reviewBridge(env, model);
  return {
    capture,
    pub,
    sent,
    actions,
    dispose,
    async change(text: string) {
      pub.snapshot.draft.text = text;
      update();
      await Promise.resolve();
    },
    async tag(replace: string, project = pub.snapshot.projectId) {
      await insert([
        { project, replace, prompt: "Layer @Headline (ID title)" },
      ]);
    },
  };
}
test("a standard provider gets the picker and only the trailing fragment leaves its draft", async () => {
  const x = setup();
  await x.change("do not expose this @He");
  expect(x.sent).toEqual([["synthetic-project", "He"]]);
  await x.tag("He");
  expect(x.actions).toEqual([
    {
      type: "draft",
      text: "do not expose this Layer @Headline (ID title) ",
      selection: [46, 46],
      base: "do not expose this @He",
    },
  ]);
  x.dispose?.();
  await x.change("Next @");
  expect(x.sent).toHaveLength(1);
});
test("a stale insertion cannot affect a different draft or project", async () => {
  const x = setup();
  await x.change("Test a@site.com");
  expect(x.sent).toHaveLength(0);
  await x.change("Test @foo");
  await x.tag("bar");
  await x.tag("foo", "other");
  expect(x.actions).toHaveLength(0);
});
test("an absent preview extension gets no commands", async () => {
  const x = setup(false);
  await x.change("Mention @");
  expect(x.sent).toHaveLength(0);
});

test("a review capture starts the native picker for this project without sending", async () => {
  const x = setup();
  await x.capture(["other"]);
  expect(x.actions).toHaveLength(0);
  await x.capture(["synthetic-project"]);
  expect(x.actions).toEqual([{ type: "pickRegion" }]);
  x.pub.snapshot.composerDisabled = true;
  await expect(x.capture(["synthetic-project"])).rejects.toThrow();
  x.pub.snapshot.composerDisabled = false;
  x.pub.snapshot.attachments = Array(6).fill({});
  await expect(x.capture(["synthetic-project"])).rejects.toThrow();
  x.dispose?.();
  await x.capture(["synthetic-project"]);
  expect(x.actions).toHaveLength(1);
});
