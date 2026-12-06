import type { BuiltinEnv, Mounted } from "../../src/builtin";
import { createRoot, type SurfaceRoot } from "../../src";

type Tab = { id: string; title: string; icon?: string; badge?: string; closable: boolean };
type Region = {
  key: string;
  epoch: number;
  kind: "docked" | "floating";
  tabs: Tab[];
  active: string;
  hidden: boolean;
  visible: boolean;
  collapsed: boolean;
  maximized: boolean;
  bounds: { x: number; y: number; w: number; h: number };
  dock?: string;
  group?: number;
  shellTitle?: boolean;
  customTools?: boolean;
  stickyOffset?: number;
  overflow?: boolean;
  scroll?: { offset: number; limit: number; viewport: number; first: number; visibleCount: number };
  headerStyle?: unknown;
  tabStyle?: unknown;
  actions?: { id: string; label?: string; icon?: string; tooltip: string; active: boolean; command: string }[];
};

// The host interprets the tab primitives in this tree in authored order.
// Keep each native tab identity exactly once: native docking and accessibility
// follow that identity, not its label or its position.
export function PanelHeader({ region }: { region: Region }) {
  return (
    <div id="panel-header.strip" role="group" label="Panel header">
      {region.tabs.map((tab) => (
        <text key={tab.id} id={`panel-header.tab.${tab.id}`}>
          {tab.title}
        </text>
      ))}
    </div>
  );
}

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const root = env.root();
  await root.render(<div role="group" label="Panel headers"><text>Panel headers</text></div>);
  const regions = new Map<string, { epoch: number; root: SurfaceRoot; stamp: string }>();
  let pending: Promise<unknown> = Promise.resolve();
  const refresh = async () => {
    const facts = (env.native("chrome.panelHeaders") as Region[] | null) ?? [];
    for (const [key, entry] of regions) {
      if (!facts.some((region) => region.key === key && region.epoch === entry.epoch)) {
        regions.delete(key);
        await entry.root.dispose();
      }
    }
    for (const region of facts) {
      let entry = regions.get(region.key);
      if (!entry) {
        const regionRoot = createRoot(
          async (commit) => env.native("chrome.panelHeader.commit", {
            key: region.key, epoch: region.epoch, commit,
          }),
          env.report,
          env.rootOptions,
        );
        entry = { root: regionRoot, epoch: region.epoch, stamp: "" };
        regions.set(region.key, entry);
      }
      const stamp = JSON.stringify(region);
      if (entry.stamp !== stamp) {
        await entry.root.render(<PanelHeader region={region} />);
        entry.stamp = stamp;
      }
    }
  };
  await refresh();
  const publish = () => {
    pending = pending.then(refresh).catch(env.report);
  };
  return {
    root,
    refresh: async () => { publish(); await pending; },
    publish,
    settle: () => pending,
    dispose: async () => {
      await pending;
      for (const entry of regions.values()) await entry.root.dispose();
      regions.clear();
      await root.dispose();
    },
  };
}
