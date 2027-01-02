import type { BuiltinEnv, Mounted } from "../../src/builtin";

type Screen = {
  page: string;
  query: string;
  items: { id: string; name: string; detail: string; openable?: boolean }[];
  total: number;
  busy: boolean;
  error?: string | null;
  selection?: string;
  sort?: string;
  layout?: string;
  detail?: string;
  profile?: string;
};
type Action = (kind: string, value?: string) => void;

// Replace either placeholder or the entire return value with your own JSX.
// For example, render state.items with onClick={() => act("open", item.id)}.
export function ScreenView({ state, act }: { state: Screen; act: Action }) {
  return (
    <div role="group" label={state.page} style={{ display: "flex", flexDirection: "row", position: "absolute", inset: "fill" }}>
      <div id="screen.sidebar" role="group" label="Navigation" />
      <div id="screen.content" role="group" label="Content" />
    </div>
  );
}

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const root = env.root();
  let last = "";
  const refresh = async () => {
    const state = (env.native("screen.state") as Screen | null) ?? {
      page: env.panel, query: "", items: [], total: 0, busy: false,
    };
    const stamp = JSON.stringify(state);
    if (stamp === last) return;
    last = stamp;
    const act: Action = (kind, value) => {
      void env.platform("screen.action", { page: state.page, kind, value }).catch(error => {
        env.native("screen.actionError", String(error));
      });
    };
    await root.render(<ScreenView state={state} act={act} />);
  };
  await refresh();
  let pending: Promise<unknown> = Promise.resolve();
  return {
    root, refresh,
    publish: () => { pending = refresh().catch(env.report); },
    settle: () => pending,
    dispose: () => root.dispose(),
  };
}
