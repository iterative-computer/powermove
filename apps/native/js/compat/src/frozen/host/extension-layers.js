// Extracted from v1.2.0 apps/desktop/src/renderer/src/kernel/extension-layers.ts.
import {
  gradientDeclarations,
  validateGradientStops,
} from "../../viewer-handles";
const ID = /^[a-z][a-z0-9._-]{0,79}$/;
const PARAM = /^[a-zA-Z][a-zA-Z0-9_]{0,63}$/;
const COLOR = /^#[0-9a-f]{6}(?:[0-9a-f]{2})?$/i;
const MAX_FRAGMENT_BYTES = 96_000;
const FORBIDDEN_KEYS = new Set(["__proto__", "prototype", "constructor"]);
function validateJson(value, path, seen, budget, depth = 0) {
  if (++budget.nodes > 10_000 || depth > 32)
    throw new Error(`extension layer defaults are too large at ${path}`);
  if (value == null || typeof value === "string" || typeof value === "boolean")
    return;
  if (typeof value === "number" && Number.isFinite(value)) return;
  if (!value || typeof value !== "object")
    throw new Error(`extension layer defaults must be JSON at ${path}`);
  if (seen.has(value))
    throw new Error(`extension layer defaults contain a cycle at ${path}`);
  seen.add(value);
  if (Array.isArray(value)) {
    value.forEach((item, index) =>
      validateJson(item, `${path}[${index}]`, seen, budget, depth + 1),
    );
    return;
  }
  const prototype = Object.getPrototypeOf(value);
  if (prototype !== Object.prototype && prototype !== null)
    throw new Error(
      `extension layer defaults must use plain objects at ${path}`,
    );
  for (const [key, item] of Object.entries(value)) {
    if (FORBIDDEN_KEYS.has(key))
      throw new Error(`extension layer defaults contain unsafe key "${key}"`);
    validateJson(item, `${path}.${key}`, seen, budget, depth + 1);
  }
}
function legacyValidateParam(param, seen) {
  if (!param || typeof param !== "object")
    throw new Error("extension layer parameter must be an object");
  if (!PARAM.test(param.k))
    throw new Error(
      `extension layer parameter has invalid key "${String(param.k)}"`,
    );
  if (seen.has(param.k))
    throw new Error(`extension layer parameter "${param.k}" is duplicated`);
  seen.add(param.k);
  if (typeof param.label !== "string" || !param.label.trim())
    throw new Error(`extension layer parameter "${param.k}" needs a label`);
  const raw = param;
  const key = param.k;
  if (raw.type === "color") {
    if (typeof raw.def !== "string" || !COLOR.test(raw.def))
      throw new Error(
        `extension layer parameter "${key}" needs a hex color default`,
      );
    return;
  }
  if (raw.type === "toggle") {
    if (typeof raw.def !== "boolean")
      throw new Error(
        `extension layer parameter "${key}" needs a boolean default`,
      );
    return;
  }
  if (
    ![raw.def, raw.min, raw.max].every(
      (value) => typeof value === "number" && Number.isFinite(value),
    )
  ) {
    throw new Error(
      `extension layer parameter "${key}" needs finite numeric bounds`,
    );
  }
  const numeric = raw;
  if (
    numeric.min > numeric.max ||
    numeric.def < numeric.min ||
    numeric.def > numeric.max
  ) {
    throw new Error(
      `extension layer parameter "${key}" default must be inside its bounds`,
    );
  }
}
export function validateExtensionLayerDefinition(definition) {
  if (!definition || typeof definition !== "object")
    throw new Error("layers.register requires a definition");
  if (!ID.test(definition.id))
    throw new Error(
      `extension layer has invalid id "${String(definition.id)}"`,
    );
  if (typeof definition.label !== "string" || !definition.label.trim())
    throw new Error(`extension layer "${definition.id}" needs a label`);
  if (!Number.isSafeInteger(definition.version) || definition.version < 1)
    throw new Error(
      `extension layer "${definition.id}" needs a positive integer version`,
    );
  if (definition.color != null && !COLOR.test(definition.color))
    throw new Error(`extension layer "${definition.id}" has an invalid color`);
  for (const [key, value] of [
    ["width", definition.width],
    ["height", definition.height],
  ]) {
    if (
      value != null &&
      (!Number.isFinite(value) || value < 1 || value > 16384)
    ) {
      throw new Error(
        `extension layer "${definition.id}" ${key} must be between 1 and 16384`,
      );
    }
  }
  if (!Array.isArray(definition.params)) {
    throw new Error(
      `extension layer "${definition.id}" "params" must be an array`,
    );
  }
  const seen = new Set();
  for (const param of definition.params) validateParam(param, seen);
  if (definition.defaults != null)
    validateJson(definition.defaults, "defaults", new WeakSet(), { nodes: 0 });
  if (definition.renderer?.kind === "layer3d") {
    if (!["object", "light", "camera"].includes(definition.renderer.role))
      throw new Error("Invalid 3D layer role");
  } else if (definition.renderer?.kind === "scene3d") {
    // Scene graphs are validated by the kernel's typed edit boundary.
  } else if (definition.renderer?.kind === "mesh") {
    if (!PARAM.test(definition.renderer.assetField)) {
      throw new Error(
        `extension layer "${definition.id}" mesh renderer needs a safe assetField`,
      );
    }
  } else if (definition.renderer?.kind === "fragment") {
    const fragment = definition.renderer.fragment;
    if (typeof fragment !== "string" || !/\bvoid\s+main\s*\(/.test(fragment)) {
      throw new Error(
        `extension layer "${definition.id}" fragment needs void main()`,
      );
    }
    if (new TextEncoder().encode(fragment).length > MAX_FRAGMENT_BYTES) {
      throw new Error(
        `extension layer "${definition.id}" fragment is too large`,
      );
    }
  } else {
    throw new Error(
      `extension layer "${definition.id}" needs a supported renderer`,
    );
  }
}
/** Assemble the renderer without persisting its code in the project file. */
function legacyExtensionLayerFragment(definition, preamble) {
  if (definition.renderer.kind !== "fragment")
    throw new Error(
      `extension layer "${definition.id}" is not a fragment renderer`,
    );
  const uniforms = definition.params
    .map((param) => {
      if (param.type === "color") return `uniform vec3 u_${param.k};`;
      if (param.type === "toggle") return `uniform bool u_${param.k};`;
      return `uniform float u_${param.k};`;
    })
    .join("\n");
  return `${preamble}\n${uniforms}\n${definition.renderer.fragment}`;
}

function validateParam(param, seen) {
  if (param?.type === "gradientStops") {
    legacyValidateParam(
      { ...param, type: "number", def: 0, min: 0, max: 1 },
      seen,
    );
    validateGradientStops(param.def);
  } else legacyValidateParam(param, seen);
}
export function extensionLayerFragment(definition, preamble) {
  const stops = definition.params.filter((p) => p.type === "gradientStops");
  if (!stops.length) return legacyExtensionLayerFragment(definition, preamble);
  validateExtensionLayerDefinition(definition);
  return legacyExtensionLayerFragment(
    {
      ...definition,
      params: definition.params.filter((p) => p.type !== "gradientStops"),
    },
    preamble + "\n" + stops.map((p) => gradientDeclarations(p.k)).join("\n"),
  );
}
