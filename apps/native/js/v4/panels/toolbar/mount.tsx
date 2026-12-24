import type { BuiltinEnv, Mounted, ToolbarDeclarationItem } from "../../src/builtin";

/** The title item includes the native Home cell and project tabs.
 * Tasks, a shared project's push and pull (`sync`) and Agent use their existing native visibility/state rules.
 * AppKit owns every item's drawing, spacing and glass treatment.
 */
export const toolbar: ToolbarDeclarationItem[] = [
  { id: "title", kind: "builtin:title", placement: "leading" },
  { id: "gap-before-tools", kind: "flexibleSpace" },
  { id: "tools", kind: "builtin:tools", placement: "center" },
  { id: "add", kind: "builtin:add", placement: "center", centered: false },
  { id: "gap-after-tools", kind: "flexibleSpace" },
  { id: "tasks", kind: "builtin:tasks", placement: "trailing" },
  { id: "task-spacing", kind: "space" },
  { id: "sync", kind: "builtin:sync", placement: "trailing" },
  { id: "sync-spacing", kind: "space" },
  { id: "agent", kind: "builtin:agent", placement: "trailing" },
  { id: "export", kind: "builtin:export", placement: "trailing" },
  { id: "panel-spacing", kind: "space" },
  { id: "panelLibrary", kind: "builtin:panelLibrary", placement: "trailing" },
  { id: "settings", kind: "builtin:settings", placement: "trailing" },
];

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  env.native("toolbar.declare", toolbar);
  const root = env.root();
  return { root, dispose: () => root.dispose() };
}
