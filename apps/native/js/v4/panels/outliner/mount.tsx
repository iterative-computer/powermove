import { createRoot } from "../../src";
import type { BuiltinEnv, Mounted } from "../../src/builtin";
import { COMMAND, OutlinerModel, type Line, type SceneState } from "./model";
import { OutlinerPanel, ROWS } from "./panel";

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const {
    native,
    platform,
    host,
    transport,
    rootOptions,
    command,
    fields,
    report,
  } = env;
  const model = new OutlinerModel(
    () => native("outliner.state") as SceneState,
    (action) => command(COMMAND, action),
    report,
  );
  const run = (name: string) =>
    void platform("command", { name, args: [] }).catch(report);
  // One outline at a time: a part's replaces its layer's.
  let outlined = "";
  const point = (line: Line | null) => {
    const next = !line
      ? ""
      : line.part === undefined
        ? `layerHover:${line.layer}`
        : `partHover:${line.layer}:${line.part}`;
    if (next === outlined) return;
    const was = outlined.split(":")[0];
    outlined = next;
    if (was && was !== next.split(":")[0]) run(`${was}:`);
    if (next) run(next);
  };
  const root = createRoot(transport, report, rootOptions);
  const cleanups: (() => Promise<void> | void)[] = [];
  try {
    for (const query of ["selection", "project"] as const)
      cleanups.push(
        await host.subscribe(`outliner:${query}`, query, () => model.refresh()),
      );
    model.refresh();
    await root.render(
      <OutlinerPanel
        model={model}
        bindings={fields(["search", "rename"])}
        rowHeight={
          (native("project.layout", { view: "list" }) as { rowHeight: number })
            .rowHeight
        }
        point={point}
        reveal={(index) =>
          void platform("list.show", { list: ROWS, index }).catch(report)
        }
      />,
    );
  } catch (error) {
    await root.dispose();
    for (const cleanup of cleanups) await cleanup();
    throw error;
  }
  return {
    root,
    publish: () => model.refresh(),
    settle: () => model.settled(),
    refresh: async () => model.refresh(),
    async dispose() {
      point(null);
      await root.dispose();
      for (const cleanup of cleanups) await cleanup();
    },
  };
}
