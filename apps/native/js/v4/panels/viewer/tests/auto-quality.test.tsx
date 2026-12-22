import { expect, test } from "bun:test";
import { ViewerPanel } from "../panel";
import { fixture, recorder } from "./helpers";
import { resolutionTitle } from "../contract";

test("3D offers Auto and Full Quality and keeps the Auto label steady", async () => {
  const s = fixture();
  const model = s.model!;
  model.studio = { tier: "refine", hasScene: true };
  model.quality = "0.5";
  model.effectiveQuality = 0.75;
  const seen: unknown[][] = [];
  const { root } = recorder();
  try {
    await root.render(
      <ViewerPanel
        state={s}
        actions={{
          open() {},
          command() {},
          drive: (...args) => { seen.push(args); },
        }}
      />,
    );
    const popup = root.inspect().nodes.find((n) => n.props.id === "viewer.quality")!;
    expect(popup.props.value).toBe("auto");
    expect(popup.props.options).toEqual([
      { v: "auto", label: "Auto" },
      { v: "1", label: "Full Quality" },
    ]);
    expect(popup.props.label).toContain("75 percent");
    for (const value of ["1", "0.25", "0.5", "auto"])
      await root.drive(popup.id, "change", { value });
    expect(seen).toEqual([["viewer.quality", "1"], ["viewer.quality", "auto"]]);
    expect(resolutionTitle(model)).toBe("Auto");
    model.quality = "1";
    expect(resolutionTitle(model)).toBe("Full Quality");
  } finally {
    await root.dispose();
  }
});
