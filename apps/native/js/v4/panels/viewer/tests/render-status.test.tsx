import { beforeAll, expect, test } from "bun:test";
import { ViewerPanel, type ViewerActions } from "../panel";
import { binaries, fixture, recorder, replay } from "./helpers";
import { snapshot } from "../contract";

// A cold Rust build is setup work, not part of a five-second UI assertion.
beforeAll(() => {
  binaries();
}, 120_000);

const actions: ViewerActions = { drive() {}, open() {}, command() {} };

test("a quick 3D preview never flashes a badge or leaves a completion message", async () => {
  const s = fixture();
  const { root } = recorder();
  const status = () =>
    root.inspect().nodes.find((n) => n.props.id === "viewer.studio.status");
  const update = () => root.render(<ViewerPanel state={s} actions={actions} />);
  try {
    s.model!.studio = {
      tier: "refine",
      hasScene: true,
      render: { id: 1, width: 1920, height: 1080 },
    };
    await update();
    expect(status()).toBeUndefined();
    s.model!.studio = {
      tier: "refine",
      refine: { stage: "complete", samplesDone: 32, samplesTarget: 32 },
    };
    await update();
    await Bun.sleep(400);
    expect(status()).toBeUndefined();
  } finally {
    await root.dispose();
  }
});

test("slow frames report real resolution and samples, then clear on completion or cancellation", async () => {
  const s = fixture();
  const { root, commits } = recorder();
  const status = () =>
    root.inspect().nodes.find((n) => n.props.id === "viewer.studio.status");
  const update = () => root.render(<ViewerPanel state={s} actions={actions} />);
  try {
    const job = { id: 1, width: 1920, height: 1080 };
    s.model!.studio = { tier: "refine", render: job };
    await update();
    await Bun.sleep(420);
    expect(status()?.props.label).toBe("Rendering preview, 1920 × 1080");
    s.model!.studio.refine = {
      stage: "sampling",
      samplesDone: 8,
      samplesTarget: 32,
    };
    await update();
    expect(status()?.props.label).toBe("Refining, 8 / 32 samples");
    s.model!.studio.refine = {
      stage: "denoising",
      samplesDone: 32,
      samplesTarget: 32,
    };
    await update();
    expect(status()?.props.label).toBe("Reducing noise, 1920 × 1080");
    for (const result of replay(commits)) {
      expect(result.accepted).toBe(true);
      expect(result.wireDiagnostics).toEqual([]);
      for (const appearance of result.appearances)
        expect(appearance.diagnostics).toEqual([]);
    }
    s.model!.studio.refine.stage = "complete";
    await update();
    expect(status()).toBeUndefined();
    s.model!.studio = { tier: "refine", render: { ...job, id: 2 } };
    await update();
    expect(status()).toBeUndefined();
    await Bun.sleep(420);
    expect(status()).toBeDefined();
    // A replacement gets its own delay even without an intervening idle update.
    s.model!.studio = { tier: "refine", render: { ...job, id: 3 } };
    await update();
    expect(status()).toBeUndefined();
    await Bun.sleep(420);
    expect(status()).toBeDefined();
    // Accelerated and cached frames end without a sample report.
    s.model!.studio = { tier: "refine" };
    await update();
    expect(status()).toBeUndefined();
    s.model!.studio = { tier: "refine", render: { ...job, id: 4 } };
    await update();
    s.model!.studio = { tier: "live" };
    await update();
    await Bun.sleep(420);
    expect(status()).toBeUndefined();
  } finally {
    await root.dispose();
  }
});

test("invalid frame dimensions never reach the preview badge", () => {
  const s = fixture();
  s.model!.studio = { tier: "refine", render: { id: 1, width: 0, height: 1080 } };
  expect(() => snapshot(s)).toThrow("Invalid preview job");
});
