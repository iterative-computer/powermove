//! Legacy GLSL programs (effects, transitions, shader and extension
//! fragment layers) as Metal compiles them in WebGL today (plan section 11;
//! amendments 9 and 22: level 1 content draws as today).
//!
//! Today's compositor runs on ANGLE's Metal back end: ANGLE translates the
//! GLSL to its own MSL and Metal compiles it with fast math. The engine
//! translates the same GLSL with glslang and naga (`pm_glsl`) and, before
//! this module, let wgpu write naga's MSL. The two MSL texts call different
//! Metal built-ins for some GLSL built-ins, and under fast math those differ
//! in the last bits; at a threshold or a steep curve the last bit is a code
//! value or a whole posterize level. So the engine writes the MSL itself
//! (naga's writer with wgpu-hal's options and resource slots, compiled as a
//! passthrough module with Metal's default fast math, as wgpu compiles naga
//! modules) and makes the calls ANGLE makes ([`angle_calls`]).
//!
//! The mapping comes from ANGLE's own output: `WEBGL_debug_shaders`'
//! `getTranslatedShaderSource` in Chromium with `--use-angle=metal` and
//! `--enable-privileged-webgl-extensions` (the dump script is described in
//! `docs/engine/shaders.md`, "ANGLE's MSL"). Each entry is proved by the
//! shader corpus against WebGL (`tests/effects_webgl.rs`, bit-exact counts
//! with `PM_SHADER_STATS`).
//!
//! A device without passthrough MSL (not the Metal back end) keeps wgpu's
//! own translation ([`stage_module`] returns the naga module).

mod nearest_half;

use std::borrow::Cow;

use pm_gpu::glsl::naga;

/// GLSL built-ins whose naga MSL call differs from ANGLE's, as
/// (naga's call, ANGLE's call) prefixes. naga writes every built-in with
/// the `metal::` namespace, which no user identifier can carry, so a
/// prefix match is exact.
///
/// - `pow`: ANGLE emits `metal::powr` (GLSL leaves `pow(x, y)` undefined for
///   `x < 0`, Metal's `powr` likewise); naga emits `metal::pow`. Under fast
///   math they round differently: built-in Levels at gamma 1 differed in
///   about 10% of pixels by one binary16 step (`effects_webgl`,
///   `builtin/effect/levels` defaults, viewport, hdr) and is bit-exact with
///   `powr`.
/// - `normalize`: ANGLE emits `metal::fast::normalize` (vectors; the scalar
///   overload is `sign`, `pm_glsl`'s polyfill).
/// - `tanh`: ANGLE emits `metal::precise::tanh`.
pub const ANGLE_CALLS: &[(&str, &str)] = &[
    ("metal::pow(", "metal::powr("),
    ("metal::normalize(", "metal::fast::normalize("),
    ("metal::tanh(", "metal::precise::tanh("),
];

/// Polyfills `pm_glsl` injects whose Metal body is ANGLE's single call, as
/// (function name prefix, ANGLE's call). `pm_round` computes ties away from
/// zero itself so that every back end rounds as WebGL; on Metal its body
/// becomes `return metal::round(x);`, the call ANGLE writes for `round`
/// (ties away from zero, the same value).
pub const ANGLE_POLYFILLS: &[(&str, &str)] = &[("pm_round_u0028", "metal::round")];

/// naga's MSL with ANGLE's calls ([`ANGLE_CALLS`], [`ANGLE_POLYFILLS`]).
pub fn angle_calls(msl: &str) -> String {
    let mut out = msl.to_owned();
    for (naga_call, angle_call) in ANGLE_CALLS {
        out = out.replace(naga_call, angle_call);
    }
    for (function, angle_call) in ANGLE_POLYFILLS {
        out = in_functions(&out, function, |text| single_call(text, angle_call));
    }
    out
}

/// A one-parameter function whose body is replaced by `return call(param);`.
/// naga writes the signature, its parameters, then `) {` ending a line; a
/// function not written that way is kept as it is.
fn single_call(function: &str, call: &str) -> String {
    let Some(open) = function.find('(') else {
        return function.to_owned();
    };
    let Some(close) = function.find(") {\n") else {
        return function.to_owned();
    };
    let params = &function[open + 1..close];
    let Some(param) = params.split_whitespace().last().filter(|p| {
        !params.contains(',') && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }) else {
        return function.to_owned();
    };
    format!(
        "{}    return {call}({param});\n}}\n",
        &function[..close + 4]
    )
}

/// `msl` with `edit` applied to every function whose name starts with
/// `prefix` (its signature through the `}` that closes it). naga writes a
/// function as its signature from column 0 (`<type> <name>(`), its
/// parameters, then the body up to a `}` alone on a line.
fn in_functions(msl: &str, prefix: &str, edit: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(msl.len());
    let mut lines = msl.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let starts = !line.starts_with(char::is_whitespace)
            && line
                .split_whitespace()
                .nth(1)
                .is_some_and(|name| name.starts_with(prefix));
        if !starts {
            out.push_str(line);
            continue;
        }
        let mut body = String::from(line);
        for line in lines.by_ref() {
            body.push_str(line);
            if line.trim_end() == "}" {
                break;
            }
        }
        out.push_str(&edit(&body));
    }
    out
}

/// A stage of a legacy program for a pipeline: the module and its entry
/// point name.
pub struct Stage {
    pub module: wgpu::ShaderModule,
    pub entry_point: String,
    /// The MSL the module was compiled from (`None`: wgpu's own
    /// translation of the naga module).
    pub msl: Option<String>,
    /// The naga module itself, when wgpu translated it (fragment stages).
    naga: Option<Box<naga::Module>>,
}

impl Stage {
    /// This fragment stage for RGBA16F targets: its color outputs rounded to
    /// the nearest half ([`half_store`]). `None` when it stays as it is.
    pub fn for_half(&mut self, device: &wgpu::Device, label: &str) -> Option<Result<Stage, String>> {
        if let Some(mut module) = self.naga.take() {
            return nearest_half::round_outputs(&mut module)
                .then(|| Ok(naga_stage(device, label, *module)));
        }
        let source = half_store(self.msl.as_deref()?, &self.entry_point)?;
        self.msl = None;
        Some(msl_stage(device, label, source, &self.entry_point).map(|s| Stage { msl: None, ..s }))
    }
}

/// A stage wgpu translates.
fn naga_stage(device: &wgpu::Device, label: &str, module: naga::Module) -> Stage {
    Stage {
        module: device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Naga(Cow::Owned(module)),
        }),
        entry_point: "main".to_owned(),
        msl: None,
        naga: None,
    }
}

/// One bind group layout entry as wgpu-hal sees it: group, binding, and
/// kind. The legacy layouts (`effects::program`) are a fragment group
/// (the default block, then each sampler's texture and sampler) and a
/// vertex group (the vertex stage's default block).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Buffer { group: u32, binding: u32 },
    Texture { group: u32, binding: u32 },
    Sampler { group: u32, binding: u32 },
}

/// The Metal slots wgpu-hal gives `entries` (each group's entries in
/// binding order, only those visible to the stage): every visible buffer,
/// texture, and sampler takes the next slot of its kind
/// (`wgpu-hal/src/metal/device.rs`, `create_pipeline_layout`).
pub fn slots(entries: &[Entry]) -> Vec<pm_gpu::msl::Slot> {
    let mut sorted = entries.to_vec();
    let key = |e: &Entry| match *e {
        Entry::Buffer { group, binding }
        | Entry::Texture { group, binding }
        | Entry::Sampler { group, binding } => (group, binding),
    };
    sorted.sort_by_key(key);
    let (mut buffers, mut textures, mut samplers) = (0u8, 0u8, 0u8);
    sorted
        .iter()
        .map(|e| {
            let (group, binding) = key(e);
            let mut slot = pm_gpu::msl::Slot {
                group,
                binding,
                buffer: None,
                texture: None,
                sampler: None,
            };
            match e {
                Entry::Buffer { .. } => {
                    slot.buffer = Some(buffers);
                    buffers += 1;
                }
                Entry::Texture { .. } => {
                    slot.texture = Some(textures);
                    textures += 1;
                }
                Entry::Sampler { .. } => {
                    slot.sampler = Some(samplers);
                    samplers += 1;
                }
            }
            slot
        })
        .collect()
}

/// naga's MSL for the single `stage` entry point of `module` with ANGLE's
/// calls, and the entry point's MSL name.
pub fn write(
    module: &naga::Module,
    stage: naga::ShaderStage,
    entries: &[Entry],
) -> Result<(String, String), pm_glsl::Failure> {
    write_with_trust(module, stage, entries, false)
}

pub fn write_with_trust(
    module: &naga::Module,
    stage: naga::ShaderStage,
    entries: &[Entry],
    trusted: bool,
) -> Result<(String, String), pm_glsl::Failure> {
    let slots: Vec<pm_glsl::compiler::Slot> = slots(entries)
        .into_iter()
        .map(|s| pm_glsl::compiler::Slot {
            group: s.group,
            binding: s.binding,
            buffer: s.buffer,
            texture: s.texture,
            sampler: s.sampler,
        })
        .collect();
    let (source, entry) = if trusted {
        pm_glsl::compiler::msl_trusted_in_process(module, stage, &slots)?
    } else {
        pm_glsl::compiler::msl(module, stage, slots, pm_glsl::cache::DEFAULT_DEADLINE)?
    };
    Ok((angle_calls(&source), entry))
}

pub fn compiler_slots(entries: &[Entry]) -> Vec<pm_glsl::compiler::Slot> {
    slots(entries)
        .into_iter()
        .map(|s| pm_glsl::compiler::Slot {
            group: s.group,
            binding: s.binding,
            buffer: s.buffer,
            texture: s.texture,
            sampler: s.sampler,
        })
        .collect()
}

/// The fragment MSL of a program drawing into an RGBA16F target: each float
/// color output is converted to `half` in the shader, where MSL's
/// conversion rounds to the nearest even half, so the target's store is
/// exact. Metal's own render-target conversion truncates f32 toward zero,
/// which biases every pass of an effect chain down by up to one half step.
/// naga writes the entry point's outputs as `struct main_Output` and returns
/// them with one `return main_Output { ... };` per exit; `None` when the
/// source is not written that way.
pub fn half_store(msl: &str, entry_point: &str) -> Option<String> {
    const OUTPUT: &str = "struct main_Output {\n";
    let start = msl.find(OUTPUT)? + OUTPUT.len();
    let end = start + msl[start..].find("};\n")?;
    let mut members = Vec::new();
    let mut converted = String::new();
    for line in msl[start..end].lines() {
        let line = line.trim().strip_suffix(';')?;
        let (declaration, attribute) = line.split_once(" [[")?;
        let (ty, name) = declaration.rsplit_once(' ')?;
        let half = match ty {
            _ if !attribute.starts_with("color(") => None,
            "float" => Some("half"),
            "metal::float2" => Some("metal::half2"),
            "metal::float3" => Some("metal::half3"),
            "metal::float4" => Some("metal::half4"),
            _ => None,
        };
        members.push(format!("    {} {name} [[{attribute};", half.unwrap_or(ty)));
        converted.push_str(&match half {
            Some(h) => format!("{h}(o.{name}), "),
            None => format!("o.{name}, "),
        });
    }
    let signature = format!("fragment main_Output {entry_point}(");
    let at = msl.find(&signature)?;
    let (head, body) = msl.split_at(at);
    let returns = body.matches("return main_Output {").count();
    if returns == 0 || members.is_empty() {
        return None;
    }
    let body = body
        .replacen(
            &signature,
            &format!("fragment pm_half_Output {entry_point}("),
            1,
        )
        .lines()
        .map(
            |line| match line.trim_start().strip_prefix("return main_Output {") {
                Some(rest) => {
                    let indent = &line[..line.len() - line.trim_start().len()];
                    rest.strip_suffix(" };")
                        .map(|values| format!("{indent}return pm_half(main_Output {{{values} }});"))
                        .unwrap_or_else(|| line.to_owned())
                }
                None => line.to_owned(),
            },
        )
        .collect::<Vec<_>>()
        .join("\n");
    if body.matches("return pm_half(").count() != returns {
        return None;
    }
    Some(format!(
        "{head}struct pm_half_Output {{\n{}\n}};\npm_half_Output pm_half(main_Output o) {{ return pm_half_Output {{ {} }}; }}\n{body}\n",
        members.join("\n"),
        converted.trim_end_matches(", ")
    ))
}

/// A stage compiled from MSL `source` (passthrough).
pub fn msl_stage(
    device: &wgpu::Device,
    label: &str,
    source: String,
    entry_point: &str,
) -> Result<Stage, String> {
    let compiled = pm_gpu::msl::from_source(device, label, &source, entry_point)?;
    Ok(Stage {
        module: compiled.module,
        entry_point: compiled.entry_point,
        msl: Some(source),
        naga: None,
    })
}

pub fn stage_module_with_trust(
    device: &wgpu::Device,
    label: &str,
    module: naga::Module,
    stage: naga::ShaderStage,
    entries: &[Entry],
    trusted: bool,
) -> Result<Stage, pm_glsl::Failure> {
    if !pm_gpu::msl::supported(device) {
        let kept = (stage == naga::ShaderStage::Fragment).then(|| Box::new(module.clone()));
        return Ok(Stage {
            naga: kept,
            ..naga_stage(device, label, module)
        });
    }
    let (source, entry_point) = write_with_trust(&module, stage, entries, trusted)?;
    msl_stage(device, label, source, &entry_point)
        .map_err(|e| pm_glsl::Failure::new(pm_glsl::FailureStage::NagaValidate, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angle_calls_replace_only_namespaced_builtins() {
        let msl = "float pow_(float x){ return x; }\nfloat a = metal::pow(x, y) + metal::powr(x, y) + pow_(1.0);\nmetal::float3 b = metal::pow(v, metal::float3(2.0));";
        let out = angle_calls(msl);
        assert_eq!(
            out,
            "float pow_(float x){ return x; }\nfloat a = metal::powr(x, y) + metal::powr(x, y) + pow_(1.0);\nmetal::float3 b = metal::powr(v, metal::float3(2.0));"
        );
    }

    #[test]
    fn round_is_angles_only_inside_the_round_polyfill() {
        let msl = "float pm_round_u0028_f1_u003b(\n    thread float& x\n) {\n    float _e1 = x;\n    return metal::rint(_e1);\n}\n\nfragment main_(){\n    float r = metal::rint(y);\n}\n";
        let out = angle_calls(msl);
        assert!(
            out.contains(") {\n    return metal::round(x);\n}\n"),
            "{out}"
        );
        assert!(
            !out.contains("_e1"),
            "the polyfill's own body is replaced: {out}"
        );
        assert!(
            out.contains("float r = metal::rint(y);"),
            "roundEven stays: {out}"
        );
    }

    #[test]
    fn round_polyfill_reaches_naga_as_a_named_function() {
        // The prefix `ANGLE_POLYFILLS` matches what naga writes for
        // `pm_glsl`'s polyfill.
        let src = "#version 300 es\nprecision highp float;\nin vec2 v_uv;\nuniform float u_x;\nout vec4 o;\nvoid main(){ o = vec4(round(u_x), roundEven(u_x), round(v_uv)); }\n";
        let p = pm_glsl::translate(src, 0).expect("translates");
        let msl = pm_glsl::pipeline::msl(&p.fragment.module).expect("msl");
        let out = angle_calls(&msl);
        assert_eq!(out.matches("metal::round(").count(), 2, "{out}");
        assert!(out.contains("metal::rint("), "roundEven: {out}");
        // Each `pm_round` overload's body is ANGLE's single call.
        let overloads = std::cell::RefCell::new(Vec::new());
        in_functions(&out, "pm_round_u0028", |f| {
            overloads.borrow_mut().push(f.to_owned());
            f.to_owned()
        });
        let overloads = overloads.into_inner();
        assert_eq!(overloads.len(), 2, "{out}");
        for f in &overloads {
            let body = &f[f.find(") {\n").expect("naga's signature") + 4..];
            let lines: Vec<&str> = body.lines().map(str::trim).collect();
            assert_eq!(lines.len(), 2, "{f}");
            assert!(
                lines[0].starts_with("return metal::round(") && lines[0].ends_with(");"),
                "{f}"
            );
            assert_eq!(lines[1], "}", "{f}");
        }
    }

    #[test]
    fn half_store_converts_color_outputs_at_every_return() {
        let msl = "struct main_Output {\n    metal::float4 member [[color(0)]];\n    float gl_FragDepth [[depth(any)]];\n};\nfragment main_Output main_(\n  main_Input varyings [[stage_in]]\n) {\n    if (x) {\n        return main_Output { a, d };\n    }\n    return main_Output { _e7, d };\n}\n";
        let out = half_store(msl, "main_").expect("naga's form");
        assert!(out.contains("struct pm_half_Output {\n    metal::half4 member [[color(0)]];\n    float gl_FragDepth [[depth(any)]];\n};"), "{out}");
        assert!(
            out.contains("return pm_half_Output { metal::half4(o.member), o.gl_FragDepth };"),
            "{out}"
        );
        assert!(out.contains("fragment pm_half_Output main_("), "{out}");
        assert_eq!(
            out.matches("return pm_half(main_Output {").count(),
            2,
            "{out}"
        );
        assert!(!out.contains("        return main_Output {"), "{out}");
        // Not naga's form: left to the caller.
        assert!(half_store("fragment float4 main_() { return x; }", "main_").is_none());
    }

    #[test]
    fn single_call_keeps_what_it_does_not_recognize() {
        let f = "float pm_round_u0028_f1_u0029_(\n    float x\n) {\n    float t = metal::trunc(x);\n    return t;\n}\n";
        assert_eq!(
            single_call(f, "metal::round"),
            "float pm_round_u0028_f1_u0029_(\n    float x\n) {\n    return metal::round(x);\n}\n"
        );
        let two =
            "float pm_round_u0028_f1_u0029_(\n    float x,\n    float y\n) {\n    return x;\n}\n";
        assert_eq!(single_call(two, "metal::round"), two);
        let odd = "float pm_round_u0028_f1_u0029_(float x) { return x; }\n";
        assert_eq!(single_call(odd, "metal::round"), odd);
    }

    #[test]
    fn slots_follow_wgpu_hal_per_kind_in_binding_order() {
        // The fragment group of a program with two samplers (images at 1
        // and 2, samplers at 33 and 34) and its default block at 0.
        let s = slots(&[
            Entry::Sampler {
                group: 0,
                binding: 34,
            },
            Entry::Texture {
                group: 0,
                binding: 2,
            },
            Entry::Buffer {
                group: 0,
                binding: 0,
            },
            Entry::Sampler {
                group: 0,
                binding: 33,
            },
            Entry::Texture {
                group: 0,
                binding: 1,
            },
        ]);
        type Row = (u32, Option<u8>, Option<u8>, Option<u8>);
        let got: Vec<Row> = s
            .iter()
            .map(|s| (s.binding, s.buffer, s.texture, s.sampler))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, Some(0), None, None),
                (1, None, Some(0), None),
                (2, None, Some(1), None),
                (33, None, None, Some(0)),
                (34, None, None, Some(1)),
            ]
        );
    }
}
