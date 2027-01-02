import { useLayoutEffect, useReducer } from "preact/hooks";
import { ToolbarItem } from "../../src/components";
import { ExportModel, isProgress } from "./model";
import { here } from "../../src/ui";
/** Shell keeps the registered command/menu and shortcut arbitration. */
export function ExportButton({ model }: { model: ExportModel }) {
  const [, update] = useReducer((n) => n + 1, 0);
  useLayoutEffect(() => model.subscribe(() => update(null)), [model]);
  const state = model.state;
  const running =
    isProgress(state.run) || state.run.phase === "choosingDestination";
  return (
    <ToolbarItem
      id="export.toolbar"
      label="Export"
      title={running ? "View export progress" : here("Export (⌘E)", "Export (Ctrl+E)")}
      disabled={!state.project}
      onClick={() => {
        void model.show().catch(() => update(null));
      }}
    />
  );
}
