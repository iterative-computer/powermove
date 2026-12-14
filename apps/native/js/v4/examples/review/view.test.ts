import { expect, test } from "bun:test";
import { createElement } from "preact";
import { createRoot } from "../../src";
import type { BuiltinEnv } from "powermove/builtin";
import { initial, main, sample, update } from "./aero";
import { mount } from "./index";

test("review layers, reply and capture without leaving the comparison", async () => {
  const project = {
    project: sample,
    composition: { id: main, fps: 30, duration: 15, name: "Main" },
    layers: [],
    time: 1,
  };
  let state = initial();
  state.branches[0]!.submitted!.title = "An alternate title";
  state = update(state, {
    type: "comment",
    note: {
      id: "demo",
      branchId: "ipad",
      frame: 30,
      text: "Try this",
      author: "Mara",
      source: "Web review",
    },
  });
  const makeRoot = () =>
    createRoot(async (commit) => ({
      accepted: true,
      revision: commit.baseRevision + 1,
    }));
  const root = makeRoot(),
    recents = makeRoot();
  const captures: string[] = [];
  const bar = new Map<string, () => void>();
  const env = {
    root: () => root,
    host: {
      subscribe: async (
        _id: string,
        _source: string,
        cb: (p: unknown) => Promise<void>,
      ) => {
        await cb(project);
        return () => {};
      },
      query: async () => ({ value: project }),
    },
    toolbar: {
      contribute: (item: { id: string; onClick: () => void }) => {
        bar.set(item.id, item.onClick);
        return () => bar.delete(item.id);
      },
    },
    slots: {
      contribute: (slot: string, render: () => null) => {
        if (slot === "home.recents")
          void recents.render(createElement(render, {}));
        return () => {};
      },
    },
    net: {
      fetch: async (_url: string, opts: { body?: string }) => {
        if (opts.body) state = update(state, JSON.parse(opts.body).action);
        return { ok: true, text: JSON.stringify(state) };
      },
    },
    platform: async (operation: string) => {
      captures.push(operation);
      return { name: "Capture.png", path: "demo.png", size: 128 };
    },
    workspace: { runCommand: async () => {}, openPanel: async () => {} },
  } as unknown as BuiltinEnv;
  const panel = await mount(env);
  const byId = (id: string, r = root) =>
    r.inspect().nodes.find((n) => n.props.id === id);
  const press = async (id: string, r = root) => {
    const button = byId(id, r);
    expect(button, id).toBeDefined();
    await r.drive(button!.id, "click", {});
    await Bun.sleep(20);
  };
  try {
    for (let i = 0; i < 25 && !byId("see-edits", recents); i++)
      await Bun.sleep(20);
    expect(byId("reply-demo")).toBeUndefined();
    await press("see-edits", recents);
    await press("layer-Title");
    await press("layer-Text above title");
    expect(byId("take-title-titletrue")).toBeDefined();
    expect(byId("take-subtitle-positiontrue")).toBeDefined();
    await press("take-title-titletrue");
    await press("take-title-positiontrue");
    expect(byId("take-title-sizetrue")).toBeDefined();
    await press("reply-demo");
    await root.drive(byId("branch-reply")!.id, "input", {
      value: "Looks good.",
    });
    await press("post-reply");
    expect(state.notes[0]?.replies).toEqual(["Looks good."]);
    expect(byId("take-title-sizetrue")).toBeDefined();
    bar.get("aero-comments")!();
    await Bun.sleep(30);
    for (const id of [
      "filter",
      "filter-state",
      "draft",
      "attach",
      "capture",
      "reply-demo",
    ])
      expect(byId(id), id).toBeDefined();
    await root.drive(byId("draft")!.id, "input", { value: "@" });
    await Bun.sleep(30);
    expect(byId("pick-comment-demo")).toBeDefined();
    for (const n of state.notes.filter((n) => !n.branchId))
      expect(byId("pick-comment-" + n.id)).toBeUndefined();
    await root.drive(byId("draft")!.id, "input", { value: "" });
    await press("capture");
    expect(captures).toEqual(["ext.workspace.pickCommentRegion"]);
    expect(byId("remove-file-0")).toBeDefined();
    await press("inspect-0");
    await press("take-title-sizefalse");
    expect(byId("merge")).toBeDefined();
    expect(state.branches[0]!.status).toBe("In review");
  } finally {
    await panel.dispose();
    await recents.dispose();
  }
});
