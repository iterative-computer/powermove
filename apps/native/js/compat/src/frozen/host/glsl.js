// Extracted from v1.2.0 apps/desktop/src/renderer/src/kernel/glsl.ts.
import effectPreamble from "../../effect-shader-preamble.json";
import { gradientDeclarations } from "../../viewer-handles";
export const EFFECT_ID = /^[a-zA-Z][a-zA-Z0-9._-]{0,63}$/;
export const PARAM_KEY = /^[a-z][a-zA-Z0-9]*$/;
export const MAX_PASSES = 8;
export const MAX_FRAG_BYTES = 64 * 1024;
const isColor = (param) => param.type === "color";
function validateParams(params, what) {
  if (!Array.isArray(params))
    throw new Error(`${what}: "params" must be an array`);
  const seen = new Set();
  for (const param of params) {
    if (!param || typeof param !== "object")
      throw new Error(`${what}: each param must be an object`);
    if (typeof param.k !== "string" || !PARAM_KEY.test(param.k))
      throw new Error(
        `${what}: invalid param key "${String(param?.k)}" (expected ${PARAM_KEY})`,
      );
    if (seen.has(param.k))
      throw new Error(`${what}: duplicate param key "${param.k}"`);
    seen.add(param.k);
  }
  return params;
}
function validateFrag(frag, what) {
  if (typeof frag !== "string" || frag.length === 0)
    throw new Error(`${what}: "frag" must be a non-empty string`);
  if (frag.length > MAX_FRAG_BYTES)
    throw new Error(
      `${what}: shader is too large (${frag.length} > ${MAX_FRAG_BYTES} bytes)`,
    );
  return frag;
}
export function validateEffect(def) {
  if (!def || typeof def !== "object")
    throw new Error("effect: definition must be an object");
  const what = `effect "${String(def.id)}"`;
  if (typeof def.id !== "string" || !EFFECT_ID.test(def.id))
    throw new Error(`effect: invalid id "${String(def.id)}"`);
  if (typeof def.label !== "string" || !def.label)
    throw new Error(`${what}: "label" is required`);
  if (typeof def.group !== "string" || !def.group)
    throw new Error(`${what}: "group" is required`);
  if (def.backdrop != null && typeof def.backdrop !== "boolean")
    throw new Error(`${what}: "backdrop" must be a boolean`);
  const passes = def.passes ?? 1;
  if (!Number.isInteger(passes) || passes < 1 || passes > MAX_PASSES)
    throw new Error(`${what}: "passes" must be an integer 1..${MAX_PASSES}`);
  validateParams(def.params, what);
  validateFrag(def.frag, what);
  return def;
}
export function validateTransition(def) {
  if (!def || typeof def !== "object")
    throw new Error("transition: definition must be an object");
  const what = `transition "${String(def.id)}"`;
  if (typeof def.id !== "string" || !EFFECT_ID.test(def.id))
    throw new Error(`transition: invalid id "${String(def.id)}"`);
  if (typeof def.label !== "string" || !def.label)
    throw new Error(`${what}: "label" is required`);
  validateParams(def.params, what);
  validateFrag(def.frag, what);
  return def;
}
/** `uniform` declarations for the named params, in declaration order. */
function legacyParamDeclarations(params) {
  return params.map(
    (param) => `uniform ${isColor(param) ? "vec3" : "float"} u_${param.k};`,
  );
}
/**
 * Value a non-color param contributes to its `float` uniform. Toggles are
 * declared as floats and bind as 0/1 — GLSL ES 3.00 has `bool`, but the legacy
 * compositor's uniform setter only speaks float/vec3/int.
 */
export function paramFloat(param, value) {
  if (param.type === "toggle") return value ? 1 : 0;
  const n = Number(value);
  return Number.isFinite(n) ? n : 0;
}
/** `#define u_p<i>|u_c<i> u_<k>` aliases keeping positional shader bodies valid. */
function legacyParamAliases(params) {
  return params.map(
    (param, index) =>
      `#define ${isColor(param) ? "u_c" : "u_p"}${index} u_${param.k}`,
  );
}
/** Declarations the preamble already provides are skipped (GLSL forbids redeclaration). */
function unlessDeclared(pre, name, line) {
  return new RegExp(`\\bu_${name}\\b`).test(pre) ? [] : [line];
}
function assemble(pre, lines, frag) {
  const head = lines.filter(Boolean).join("\n");
  return `${pre}\n${head}\nvoid main(){\n${frag}\n}\n`;
}
/** Build the legacy `PM.FX[id]` shape from a kernel effect definition. */
function legacyToLegacyFx(def, pre) {
  validateEffect(def);
  const params = def.params;
  const passes = def.passes ?? 1;
  const keepOrig = def.keepOrig === true;
  const backdrop = def.backdrop === true;
  const frag = def.rawShader
    ? def.frag
    : assemble(
        pre,
        [
          ...paramDeclarations(params),
          ...unlessDeclared(pre, "pass", "uniform int u_pass;"),
          ...(keepOrig
            ? unlessDeclared(pre, "orig", "uniform sampler2D u_orig;")
            : []),
          ...(backdrop
            ? unlessDeclared(pre, "backdrop", "uniform sampler2D u_backdrop;")
            : []),
          ...paramAliases(params),
        ],
        def.frag,
      );
  return {
    label: def.label,
    group: def.group,
    passes,
    params,
    frag,
    keepOrig,
    backdrop,
  };
}
/** Build the legacy transition shape from a kernel transition definition. */
export function toLegacyTransition(def, pre) {
  validateTransition(def);
  const params = def.params;
  const frag = def.rawShader
    ? def.frag
    : assemble(
        pre,
        [
          ...unlessDeclared(pre, "from", "uniform sampler2D u_from;"),
          ...unlessDeclared(pre, "to", "uniform sampler2D u_to;"),
          ...unlessDeclared(pre, "prog", "uniform float u_prog;"),
          ...paramDeclarations(params),
          ...paramAliases(params),
        ],
        def.frag,
      );
  return { label: def.label, group: def.group ?? "Transitions", params, frag };
}

export function paramDeclarations(params) {
  return params.flatMap((p) =>
    p.type === "gradientStops"
      ? [gradientDeclarations(p.k)]
      : legacyParamDeclarations([p]),
  );
}
export function paramAliases(params) {
  return legacyParamAliases(params).map((alias, i) =>
    params[i].type === "gradientStops" ? "" : alias,
  );
}
export function toLegacyFx(def, pre) {
  if (!def.rawShader) {
    if (!pre.includes("u_effectScale")) pre += "\n" + effectPreamble.scale;
    if (def.viewerHandles?.length && !pre.includes("u_layerUV"))
      pre += "\n" + effectPreamble.viewerHandles + "\n";
    if (def.backdrop === true && !pre.includes("u_backdrop"))
      pre += "\n" + effectPreamble.backdrop;
  }
  return legacyToLegacyFx(def, pre);
}
