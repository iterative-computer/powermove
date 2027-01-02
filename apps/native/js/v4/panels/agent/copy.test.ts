import { expect, test } from "bun:test";
import { createRoot, type Json } from "../../src";
import { HostClient } from "../../src/host-api";
import { withRows } from "./fixtures";
import { mount } from "./mount";

test("Copy message waits for the clipboard even when the project revision is stale", async () => {
  const text = "Keep **this** 🎬\n" + "Line two. ".repeat(90);
  const publication = withRows([{
    id: "history:u", commandId: "u", chosen: {}, open: false,
    value: { role: "user", text },
  }]);
  let revision = 1;
  const commands: string[] = [];
  const host = new HostClient(
    { realm: "synthetic-agent", project: publication.snapshot.projectId, generation: 1 },
    async (request) => {
      const op = request.operation;
      if (op.type === "command") commands.push(op.command);
      if (op.type === "command" && op.command === "panel.agent.dispatch" &&
          request.expectedRevision !== revision) {
        return { ...request, accepted: false, revision, error: "Kernel changed" };
      }
      return {
        ...request, accepted: true, revision,
        value: op.type === "command" ? publication as unknown as Json : undefined,
      };
    },
  );
  const writes: unknown[] = [];
  const errors: unknown[] = [];
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => { finish = resolve; });
  const panel = await mount({
    host,
    root: () => createRoot(async (c) => ({ accepted: true, revision: c.baseRevision + 1 })),
    report: (error) => errors.push(error),
    platform: async (operation, input) => {
      writes.push({ operation, input });
      if (writes.length === 1) throw new Error("Clipboard unavailable");
      await pending;
    },
  });
  const { root } = panel;
  const button = () => root.inspect().nodes.find((n) => n.props.label === "Copy message")!;
  try {
    const source = root.inspect().nodes.find((n) => n.props.label === "Transcript text")!;
    await root.drive(source.id, "select", { selection: [0, 4] });
    expect(root.inspect().nodes.some((n) => n.props.label === "Cite selection")).toBe(true);
    // A project edit lands while the panel still shows the previous revision.
    revision++;
    await root.drive(button().id, "click");
    await root.flush();
    expect(commands).toEqual(["panel.agent.read"]);
    expect(writes).toEqual([{ operation: "ext.clipboard.writeText", input: { text } }]);
    expect(errors).toHaveLength(1);
    expect(button().props.title).toBe("Copy failed");
    await root.drive(button().id, "click");
    expect(button().props.title).not.toBe("Copied");
    finish();
    await Bun.sleep(0);
    await root.flush();
    expect(writes).toHaveLength(2);
    expect(button().props.title).toBe("Copied");
  } finally {
    await panel.dispose();
  }
});
