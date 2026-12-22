// Extracted from v1.2.0 apps/desktop/src/renderer/src/controls/binding.ts.
const commandBinding = (label, origin, command) => ({
  mode: "command",
  label,
  ...(origin ? { origin } : {}),
  command,
});
/** Inspector/generated-panel channel edit with the exact legacy intent flags. */
export function channelBinding(api, layerId, channel, options = {}) {
  const path = channel.replace(/^properties\./, "").replace(/^transform\./, "");
  const time = () => {
    const source = options.time;
    return typeof source === "function"
      ? source()
      : (source ?? api.transport.time());
  };
  let scale = null;
  const prepare = () => {
    if (path !== "scale.x" && path !== "scale.y") return;
    const layer = typeof layerId === "string" ? api.model.layer(layerId) : null;
    const primary = Number(layer && api.anim.ev(layer, path, time()));
    const other = Number(
      layer &&
        api.anim.ev(layer, path === "scale.x" ? "scale.y" : "scale.x", time()),
    );
    scale = {
      linked: !!layer?.scaleLinked,
      animated: !!(
        layer?.p?.["scale.x"]?.kf?.length || layer?.p?.["scale.y"]?.kf?.length
      ),
      other,
      ratio: Math.abs(primary) > 1e-8 ? other / primary : 1,
    };
  };
  const binding = commandBinding(
    options.label ?? path,
    options.origin,
    (value) => {
      const command = {
        type: "set_property",
        target: layerId,
        path,
        value: value,
        time: time(),
        mode: "auto",
        preserveHandEdits: false,
        markIntent: "human",
      };
      if (!scale?.linked && !scale?.animated) return command;
      const keyed = scale.animated ? { ...command, mode: "keyframe" } : command;
      return [
        keyed,
        {
          ...keyed,
          path: path === "scale.x" ? "scale.y" : "scale.x",
          value: scale.linked ? Number(value) * scale.ratio : scale.other,
        },
      ];
    },
  );
  return { ...binding, prepare };
}
/** Mirrors sourceBinding's `layer.*` → set_layer path. */
export function layerFieldBinding(_api, layerId, field, options = {}) {
  const key = String(field).replace(/^layer\./, "");
  return commandBinding(options.label ?? key, options.origin, (value) => ({
    type: "set_layer",
    target: layerId,
    patch: { [key]: value },
  }));
}
/** Mirrors sourceBinding's `content.*` → set_content path. */
export function contentBinding(_api, layerId, field, options = {}) {
  const key = field.replace(/^content\./, "");
  return commandBinding(options.label ?? key, options.origin, (value) => ({
    type: "set_content",
    target: layerId,
    patch: { [key]: value },
  }));
}
/** Mirrors sourceBinding's direct composition fields and work-area endpoints. */
export function compositionBinding(api, field, options = {}) {
  const key = String(field).replace(/^composition\./, "");
  return commandBinding(options.label ?? key, options.origin, (value) => {
    if (key === "workArea.start" || key === "workArea.end") {
      const index = key.endsWith("start") ? 0 : 1;
      const project = api.project.get();
      const duration = Number(project?.dur ?? 0);
      const source = project?.work ?? [0, duration];
      const workArea = [Number(source[0]) || 0, Number(source[1]) || duration];
      const frame = 1 / Math.max(1, Number(project?.fps) || 30);
      const clamp = api.util.clamp;
      workArea[index] =
        index === 0
          ? clamp(Number(value), 0, Math.max(0, workArea[1] - frame))
          : clamp(
              Number(value),
              Math.min(duration, workArea[0] + frame),
              duration,
            );
      return { type: "set_composition", patch: { workArea } };
    }
    return { type: "set_composition", patch: { [key]: value } };
  });
}
