import { createEffectsExtension } from "./index";
import type { Registry, Target } from "./model";
import type { BuiltinEnv, Mounted } from "../../src/builtin";

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const { native, host, transport, rootOptions, fields, report } = env;
  let registryPublish: ((registry: Registry) => void) | undefined;
  const mounted = await createEffectsExtension({
    transport,
    host,
    rootOptions,
    bindings: fields(["search", "scope"]),
    subscriptionPrefix: "effects",
    viewport: { start: 0, size: 32 },
    onError: report,
    adapter: {
      registry: {
        subscribe(publish) {
          publish(native("effects.registry"));
          registryPublish = publish;
          return () => {
            registryPublish = undefined;
          };
        },
      },
      target: () => native("effects.target") as Target | null,
      // A transition goes on the selection's In, as v1's Add did.
      add: (item, target) => {
        const args: Record<string, string> = {
          definition: item.id,
          target: target.id,
        };
        if (item.kind === "preset") {
          args.preset = item.id.slice(7);
          return [{ command: "preset.apply", args }];
        }
        if (item.kind !== "transition")
          return [{ command: "effect.add", args }];
        args.definition = item.id.replace(/^transition:/, "");
        return [{ command: "transition.add", args }];
      },
      reveal: (_item, target) => ({
        command: "effect.reveal",
        args: { target: target.id },
      }),
    },
  });
  const refresh = () =>
    registryPublish?.(native("effects.registry") as Registry);
  mounted.model.presetRenameBinding = fields(["rename"]).rename;
  mounted.model.presetMenu = async (id) => {
    const choice = await env.platform("contextMenu", [
      { id: "rename", label: "Rename…" },
      { id: "delete", label: "Delete" },
    ]);
    if (choice === "rename") {
      mounted.model.renamingPreset = id;
      mounted.model.notifyPresetChange();
    }
    if (choice === "delete") await mounted.model.presetAction?.(id, "delete");
  };
  mounted.model.presetAction = async (id, action, name) => {
    if (action === "delete")
      mounted.model.deletedPresetName =
        (native("presets.list") as any[]).find((p) => p.id === id.slice(7))
          ?.name ?? "Preset";
    native("presets.action", { id: id.slice(7), action, name });
    if (action === "undo") mounted.model.deletedPresetName = null;
    mounted.model.renamingPreset = null;
    refresh();
  };
  (mounted as Mounted).publish = () => {
    refresh();
    return Promise.resolve();
  };
  return mounted;
}
