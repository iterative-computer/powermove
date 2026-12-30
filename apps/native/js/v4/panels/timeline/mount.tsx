import { mountTimeline } from "./extension";
import type { BuiltinEnv, Mounted } from "../../src/builtin";

interface MenuRow {
  id: string;
  label: string;
  intent?: unknown;
  children?: (MenuRow | null)[];
}
export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const { native, platform, host, transport, command, report } = env;
  const p = await mountTimeline({
    transport,
    host,
    instance: "timeline",
    window: { first: 0, visible: 32 },
    onError: report,
    retireSurface: async () => {},
    model: {
      inspect: async (window) => native("timeline.frame", window),
      act: async (intent) => {
        if (intent.type === "open") {
          await platform("timeline.effect", { kind: "command", name: "open" });
        } else if (
          intent.type === "graphOptions" ||
          intent.type === "tabContext" ||
          intent.type === "textAnimatorMenu" ||
          intent.type === "columnsMenu" ||
          intent.type === "optionsMenu" ||
          (intent.type === "switch" && (intent.name === "parent" || intent.name === "matte"))
        ) {
          const rows = await command<(MenuRow | null)[]>("panel.timeline.menu", intent);
          const choice = await platform(
            "contextMenu",
            intent.type === "optionsMenu"
              ? { items: rows, anchor: intent.anchor }
              : rows,
          );
          const row = rows
            .flatMap((r) => [r, ...(r?.children ?? [])])
            .find((r) => r?.id === choice);
          if (row?.intent) await command("panel.timeline", row.intent);
        } else await command("panel.timeline", intent);
      },
      dispose: async () => {
        await command("panel.timeline.dispose");
      },
    },
  });
  const mounted: Mounted = p;
  mounted.settle = () => p.settled();
  mounted.refresh = () => p.session.refresh();
  return mounted;
}
