import { expect, test } from "bun:test";
import { createElement } from "preact";
import { createRoot } from "../../src";
import type { BuiltinEnv } from "powermove/builtin";
import { initial, main, sample, statusOf, update } from "./aero";
import { mount } from "./index";

test("comments and revisions share one list, one review and one set of decisions", async () => {
  const project = {
    project: sample,
    composition: { id: main, fps: 30, duration: 15, name: "Main" },
    layers: [],
    time: 1,
  };
  let state = initial();
  const makeRoot = () =>
    createRoot(async (commit) => ({
      accepted: true,
      revision: commit.baseRevision + 1,
    }));
  // The app checks every change to the panel and drops the panel if one fails,
  // so the same checker reads everything this test drew.
  const commits: string[] = [];
  const root = createRoot(async (commit) => {
      commits.push(JSON.stringify(commit));
      return { accepted: true, revision: commit.baseRevision + 1 };
    }),
    recents = makeRoot();
  const captures: string[] = [];
  const bar = new Map<string, () => void>();
  const header: Record<string, unknown> = {};
  const actions = new Map<string, () => void>();
  const labels = new Map<string, string | undefined>();
  // An Agent that is still loading when the panel first says hello.
  const heard = new Map<string, (data: unknown) => void>();
  let shownPanels = ["agent"],
    layoutChanged = () => {};
  let hellos = 0,
    target: unknown;
  const env = {
    messages: {
      on: (channel: string, cb: (data: unknown) => void) => {
        heard.set(channel, cb);
        return () => heard.delete(channel);
      },
      send: async (channel: string, data: unknown) => {
        if (channel === "aero-review:target") target = data;
        if (channel === "aero-review:ready" && ++hellos === 3)
          heard.get("agent:comment-box")!(sample);
      },
    },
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
    panelHeader: {
      modify: (_panel: string, patch: object) => {
        Object.assign(header, patch);
        return () => {};
      },
      contribute: (
        _panel: string,
        a: { id: string; label?: string; onClick: () => void },
      ) => {
        actions.set(a.id, a.onClick);
        labels.set(a.id, a.label);
        return () => {};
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
    workspace: {
      runCommand: async () => {},
      openPanel: async () => {},
      getLayout: async () => ({ shownPanels }),
    },
    events: {
      on: (event: string, cb: () => void) => {
        if (event === "layout") layoutChanged = cb;
        return () => {};
      },
    },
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
    for (let i = 0; i < 25 && !byId("card-branch:ipad"); i++)
      await Bun.sleep(20);
    const cards = () =>
      root
        .inspect()
        .nodes.map((n) => String(n.props.id ?? ""))
        .filter((id) => id.startsWith("card-"))
        .sort();
    const all = ["branch:ipad", "snare", "title", "kicker"];
    const is = (ids: string[]) =>
      expect(cards()).toEqual(ids.map((id) => "card-" + id).sort());
    is(all);
    await Bun.sleep(50);
    expect(header.title).toBe("Review");
    expect(header.badge).toBe("4");

    // One box: the panel's own goes once the Agent answers, however late.
    expect(byId("draft")).toBeDefined();
    for (let i = 0; i < 60 && !target; i++) await Bun.sleep(50);
    await Bun.sleep(50);
    expect(target).toMatchObject({ project: sample, place: "Main" });
    expect(byId("draft")).toBeUndefined();
    const asked = hellos;
    await Bun.sleep(600);
    expect(hellos).toBe(asked);

    // A narrow panel keeps the values and decisions, not the preview.
    const resize = async (width: number) => {
      await root.drive(byId("panel-width")!.id, "resize", {
        value: { width, height: 1 },
      });
      await Bun.sleep(150);
    };
    const name = () => labels.get("state");
    expect(name()).toBe("Open");
    await resize(200);
    expect(name()).toBeUndefined();
    expect(byId("resolve-title")).toBeDefined();
    await resize(334);
    expect(name()).toBe("Open");

    // Only a proposed change can be denied. A plain comment is just resolved.
    expect(byId("deny-title")).toBeDefined();
    expect(byId("deny-snare")).toBeUndefined();
    await press("deny-title");
    expect(statusOf(state.notes.find((n) => n.id === "title")!)).toBe("denied");
    is(all.filter((id) => id !== "title"));
    await press("undo-decision");
    expect(statusOf(state.notes.find((n) => n.id === "title")!)).toBe("open");

    const show = async (id: string) => {
      actions.get("state")!();
      await Bun.sleep(20);
      await press("filter-" + id);
    };
    await show("revisions");
    is(["branch:ipad", "title"]);
    await show("comments");
    is(["snare", "kicker"]);
    await show("open");

    // A comment's replies open in its card.
    await press("reply-snare");
    await root.drive(byId("branch-reply")!.id, "input", { value: "Will do." });
    await press("post-reply");
    expect(state.notes.find((n) => n.id === "snare")!.replies).toEqual([
      "Will do.",
    ]);

    // A revision opens in its own review, and the next one is a step away.
    await press("go-title");
    expect(byId("revision")).toBeDefined();
    expect(byId("next-revision")!.props.disabled).toBe(true);
    await press("previous-revision");

    // This branch and Main both changed the size, so one has to be chosen.
    await press("resolve-branch:ipad");
    expect(state.branches[0]!.status).toBe("In review");
    await press("take-size-true");
    expect(byId("take-position-true")).toBeUndefined();
    await root.drive(byId("branch-reply")!.id, "input", {
      value: "Looks good.",
    });
    await press("post-reply");
    expect(state.notes[0]).toMatchObject({
      branchId: "ipad",
      text: "Looks good.",
    });
    expect(byId("take-size-true")!.props["aria-pressed"]).toBe(true);

    // Denying moves straight on to the next open revision.
    await press("deny-branch:ipad");
    expect(state.branches[0]!.status).toBe("Denied");
    expect(byId("deny-title")).toBeDefined();
    await press("close-revision");
    is(all.slice(1));

    // With the Agent closed, the panel has its own box again.
    shownPanels = [];
    layoutChanged();
    await Bun.sleep(50);
    await root.drive(byId("draft")!.id, "input", { value: "@" });
    await Bun.sleep(30);
    expect(byId("pick-comment-snare")).toBeDefined();
    await root.drive(byId("draft")!.id, "input", { value: "" });
    await press("capture");
    expect(captures.filter((c) => c !== "focus")).toEqual([
      "ext.workspace.pickCommentRegion",
    ]);
    expect(byId("remove-file-0")).toBeDefined();
    const checked = Bun.spawnSync([process.env.PM_SURFACE_WIRE!], {
      stdin: Buffer.from(commits.join("\n") + "\n"),
    });
    const refused = checked.stdout
      .toString()
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line))
      .filter((r) => !r.accepted)
      .map((r) => r.error);
    expect(refused).toEqual([]);
  } finally {
    await panel.dispose();
    await recents.dispose();
  }
});
