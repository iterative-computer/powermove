//! Effects and transitions through the production GLSL pipeline (plan
//! section 11; section 8, "effect pass" and "transition" nodes, the
//! watchdog; contract 10). Design notes: `docs/engine/effects.md`.
//!
//! - [`Effects`]: the definition set of a renderer (the winning
//!   registrations the kernel pushes, contract 10), each definition's
//!   translation through `pm_glsl` (cached by source hash), compiled
//!   programs, and the per-effect GPU watchdog.
//! - `plan`: what a layer's effects and transition need at a frame (the
//!   effect pass and transition nodes of the render graph).
//! - `exec`: the compositor's `runEffects`, `runTransition`, and the layer
//!   buffer around them, in GL row order.
//! - `program`: a translated program as wgpu pipelines, and GL's uniform
//!   binding rules.
//!
//! Built-ins keep their GLSL (section 11): the 16 effects and 4
//! transitions run through the same pipeline as every Store or agent
//! shader; [`builtin_definitions`] embeds their snapshots as the kernel
//! produces them (`tools/effects/builtins.ts`).

pub(crate) mod bounds;
mod brush;
pub(crate) mod exec;
pub mod fallback;
mod loops;
pub mod plan;
pub(crate) mod prewarm;
pub mod program;
pub mod resources;
pub(crate) mod retry;
pub mod versions;
pub mod watchdog;

use std::collections::BTreeMap;
use std::sync::Arc;

use pm_glsl::{Failure, Prepared};
use pm_protocol::common::{DefinitionId, Seq};
use pm_protocol::definitions::{
    DefinitionKind, DefinitionSet, DefinitionSetSnapshot, DefinitionSnapshot, DefinitionsUpdate,
    UpdateError,
};
use pm_protocol::error::{
    EngineError, ErrorCode, ErrorDetail, ErrorScope, Retry, ShaderDiagnostic,
};

use program::GpuProgram;
pub use watchdog::Watchdog;

/// The compositor's vertex shader every legacy program links with.
pub use pm_glsl::VERTEX;

/// Where a definition stands.
#[derive(Debug, Clone)]
pub enum Status {
    /// Translated; draws.
    Ready,
    /// WebGL refuses the program too (or the engine's budget stops a program
    /// that stalls WebGL): today it renders nothing and is skipped, so the
    /// engine skips it the same way and reports the diagnostics.
    Refused(Failure),
    /// A WebGL-valid program the engine cannot run: it needs the decision 19
    /// fallback runner, so layers using it are routed (not drawn wrong).
    NeedsFallback(Failure),
}

struct Entry {
    /// The source hash the status belongs to.
    key: pm_glsl::Key,
    status: Status,
    prepared: std::sync::OnceLock<Arc<Prepared>>,
    /// Built on first use (the Metal compiler runs there).
    program: Option<GpuProgram>,
    /// The last build failed because of the compiler: built again after
    /// its backoff.
    retry: Option<retry::Retry>,
    /// Its shader addresses physical texels ([`physical_idiom`]).
    physical: bool,
    /// Its shader may read the clock ([`reads_clock`]).
    clock: bool,
    /// True only when the fragment source matches a compiled-in shipped
    /// built-in shader verbatim, allowing in-process translation/finish.
    trusted_builtin: bool,
    /// Deferred source `(glsl, line_offset)`: a verified compiled-in
    /// built-in's, so unused transitions and historical revisions never run
    /// glslang on open, or one whose compiler failed (not its source),
    /// translated again by the first frame that draws it.
    lazy_source: Option<(String, u32)>,
    /// Statically proven uniform-only early-return identity guard extracted
    /// from the top of `main()` (e.g. `if (res >= 0.999) { o = crisp; return; }`).
    /// When the entire guard holds for a step's evaluated parameters, the shader is
    /// guaranteed bit-identical to `u_tex` and the entire effect pass is skipped.
    identity: std::sync::OnceLock<Option<IdentityGuard>>,
}

impl Entry {
    // First use may be identity analysis, prewarm, or a draw. All three
    // must see the same translated program and active uniform blocks.
    fn prepared(&self, cache: &pm_glsl::Cache, context: &str) -> Result<&Arc<Prepared>, Failure> {
        if let Some(prepared) = self.prepared.get() {
            return Ok(prepared);
        }
        let (src, offset) = self.lazy_source.as_ref().ok_or_else(|| {
            Failure::new(pm_glsl::FailureStage::Rewrite, "no prepared program")
        })?;
        let translated = if self.trusted_builtin {
            prepare_trusted_shared(cache, context, src, *offset)
        } else {
            cache.prepare(src, *offset)
        };
        let prepared = translated.as_ref().as_ref().map_err(Clone::clone)?;
        Ok(self.prepared.get_or_init(|| Arc::new(prepared.clone())))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

#[derive(Debug, Clone)]
struct IdentityClause {
    param: String,
    scale: UniformScale,
    clamp01: bool,
    op: CmpOp,
    rhs: f32,
}

#[derive(Debug, Clone, Copy)]
enum UniformScale {
    Multiply(f32),
    Divide(f32),
}

impl IdentityClause {
    fn holds(&self, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        // Match uniform1f and GLSL float rounding at comparison boundaries.
        let mut v = match self.scale {
            UniformScale::Multiply(n) => value as f32 * n,
            UniformScale::Divide(n) => value as f32 / n,
        };
        if !v.is_finite() {
            return false;
        }
        if self.clamp01 {
            v = v.clamp(0.0, 1.0);
        }
        match self.op {
            CmpOp::Lt => v < self.rhs,
            CmpOp::Le => v <= self.rhs,
            CmpOp::Gt => v > self.rhs,
            CmpOp::Ge => v >= self.rhs,
            CmpOp::Eq => v == self.rhs,
        }
    }
}

fn strip_glsl_comments(source: &str) -> String {
    let mut code = String::with_capacity(source.len());
    let mut rest = source;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("//") {
            rest = r.find('\n').map_or("", |i| &r[i..]);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.find("*/").map_or("", |i| &r[i + 2..]);
            code.push(' ');
        } else {
            let c = rest.chars().next().unwrap();
            code.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    code
}

fn param_uniform(
    key: &str,
    index: usize,
    color: bool,
    fragment: Option<&pm_glsl::reflect::Block>,
    vertex: Option<&pm_glsl::reflect::Block>,
) -> String {
    let named = format!("u_{key}");
    if program::active(fragment, &named) || program::active(vertex, &named) {
        named
    } else {
        format!("{}{index}", if color { "u_c" } else { "u_p" })
    }
}

type UniformParams<'a> = std::collections::HashMap<String, Option<&'a str>>;

fn resolve_uniform_param(name: &str, params: &UniformParams<'_>) -> Option<String> {
    if name == "u_pass" || !is_ident(name) {
        return None;
    }
    Some(params.get(name)?.as_ref()?.to_string())
}

/// Strip only a pair enclosing the entire expression, preserving call arguments.
fn unwrap_parens(expr: &str) -> &str {
    let expr = expr.trim();
    if let Some(inner) = expr.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        let mut depth = 0;
        for byte in inner.bytes() {
            match byte {
                b'(' => depth += 1,
                b')' if depth == 0 => return expr,
                b')' => depth -= 1,
                _ => {}
            }
        }
        if depth == 0 {
            return inner.trim();
        }
    }
    expr
}

fn parse_uniform_scale(
    expr: &str,
    params: &UniformParams<'_>,
) -> Option<Uniform> {
    let e = unwrap_parens(expr);
    if let Some(inner) = e.strip_prefix("clamp(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3
            && parts[1].parse::<f32>().ok() == Some(0.0)
            && parts[2].parse::<f32>().ok() == Some(1.0)
            && let Some((param, scale, _)) = parse_uniform_scale(parts[0], params)
        {
            return Some((param, scale, true));
        }
        return None;
    }
    if let Some((lhs, rhs)) = e.split_once('/') {
        let param = resolve_uniform_param(lhs.trim(), params)?;
        let denom: f32 = rhs.trim().parse().ok()?;
        if denom.is_finite() && denom != 0.0 {
            return Some((param, UniformScale::Divide(denom), false));
        }
        return None;
    }
    if let Some((lhs, rhs)) = e.split_once('*') {
        if let Some(param) = resolve_uniform_param(lhs.trim(), params)
            && let Ok(mult) = rhs.trim().parse::<f32>()
            && mult.is_finite()
        {
            return Some((param, UniformScale::Multiply(mult), false));
        }
        if let Some(param) = resolve_uniform_param(rhs.trim(), params)
            && let Ok(mult) = lhs.trim().parse::<f32>()
            && mult.is_finite()
        {
            return Some((param, UniformScale::Multiply(mult), false));
        }
        return None;
    }
    let param = resolve_uniform_param(e, params)?;
    Some((param, UniformScale::Multiply(1.0), false))
}

fn is_direct_tex_sample(expr: &str) -> bool {
    let compact: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
    compact == "texture(u_tex,v_st)"
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !s.as_bytes()[0].is_ascii_digit()
}

#[derive(Debug, Clone)]
enum IdentityGuard {
    Unproven,
    Comparison(IdentityClause),
    All(Vec<Self>),
    Any(Vec<Self>),
}

impl IdentityGuard {
    fn holds(&self, params: &[plan::Param]) -> bool {
        match self {
            Self::Unproven => false,
            Self::All(terms) => terms.iter().all(|t| t.holds(params)),
            Self::Any(terms) => terms.iter().any(|t| t.holds(params)),
            Self::Comparison(c) => params.iter().any(|p| {
                p.key == c.param && matches!(p.value, plan::Binding::Float(v) if c.holds(v))
            }),
        }
    }
}

type Uniform = (String, UniformScale, bool);

fn parse_guard(
    expr: &str,
    params: &UniformParams<'_>,
    aliases: &std::collections::HashMap<&str, Option<Uniform>>,
    remaining: usize,
) -> Option<IdentityGuard> {
    let remaining = remaining.checked_sub(1)?;
    let expr = unwrap_parens(expr);
    // Split only at the current nesting level, lowest precedence first.
    for op in ["||", "&&"] {
        let mut depth = 0usize;
        let mut start = 0;
        let mut terms = Vec::new();
        for (i, c) in expr.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.checked_sub(1)?,
                _ if i >= start && depth == 0 && expr[i..].starts_with(op) => {
                    terms.push(parse_guard(&expr[start..i], params, aliases, remaining)?);
                    start = i + op.len();
                }
                _ => {}
            }
        }
        if depth != 0 {
            return None;
        }
        if start != 0 {
            terms.push(parse_guard(&expr[start..], params, aliases, remaining)?);
            return Some(if op == "||" {
                IdentityGuard::Any(terms)
            } else {
                IdentityGuard::All(terms)
            });
        }
    }

    let (lhs, op, rhs) = [
        (">=", CmpOp::Ge),
        ("<=", CmpOp::Le),
        ("==", CmpOp::Eq),
        (">", CmpOp::Gt),
        ("<", CmpOp::Lt),
    ]
    .into_iter()
    .find_map(|(sym, op)| expr.split_once(sym).map(|(l, r)| (l.trim(), op, r.trim())))?;
    let rhs = rhs.parse::<f32>().ok().filter(|n| n.is_finite())?;
    let (param, scale, clamp01) = match aliases.get(lhs) {
        // Literal-only terms are safe to ignore as proofs in a disjunction.
        Some(None) => return Some(IdentityGuard::Unproven),
        Some(Some(binding)) => binding.clone(),
        None => parse_uniform_scale(lhs, params)?,
    };
    Some(IdentityGuard::Comparison(IdentityClause {
        param,
        scale,
        clamp01,
        op,
        rhs,
    }))
}

fn parse_identity_clauses(
    prepared: &Prepared,
    source: &str,
    params: &[pm_protocol::definitions::ParamSpec],
) -> Option<IdentityGuard> {
    // GLSL line splicing and CR line endings can change where comments end.
    if source.contains(['\\', '\r']) {
        return None;
    }
    let code = strip_glsl_comments(source);
    if code.lines().any(|line| {
        line.trim_start().starts_with('#') && !line.trim_start().starts_with("#version ")
    }) {
        return None;
    }
    let (header, main) = code.split_once("void main")?;
    let mut floats = std::collections::HashSet::new();
    for declaration in header.split([';', '}']) {
        let mut words = declaration.split_whitespace();
        if words.next() == Some("uniform") && words.next() == Some("float") {
            for name in declaration.split_once("float")?.1.split(',').map(str::trim) {
                if is_ident(name) {
                    floats.insert(name);
                }
            }
        }
    }
    // Reject possible local declarations, including function parameters and
    // comma-separated declarators. Only global uniforms may declare u_* names.
    for statement in code.split([';', '}']) {
        if statement.split_whitespace().next() == Some("uniform") {
            continue;
        }
        for (at, _) in statement.match_indices("u_") {
            let before = &statement[..at];
            if before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let previous = before.trim_end().chars().next_back();
            if previous.is_none_or(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ',' | ']')) {
                return None;
            }
        }
    }
    let fragment = prepared.fragment.reflection.block.as_ref();
    let vertex = prepared.vertex.reflection.block.as_ref();
    let mut bindings = UniformParams::new();
    for (index, spec) in params.iter().enumerate() {
        use pm_protocol::definitions::ParamSpec;
        if matches!(spec, ParamSpec::GradientStops { .. }) {
            // Generated count and stop uniforms can overwrite numeric guards.
            return None;
        }
        let color = matches!(spec, ParamSpec::Color { .. });
        let name = param_uniform(spec.key(), index, color, fragment, vertex);
        let numeric = matches!(spec, ParamSpec::Number { .. })
            && floats.contains(name.as_str())
            && program::active(fragment, &name);
        bindings
            .entry(name)
            .and_modify(|p| *p = None)
            .or_insert(numeric.then_some(spec.key()));
    }
    let params = &bindings;
    let (signature, body) = main.split_once('{')?;
    if signature.trim() != "()" {
        return None;
    }
    let (prefix, block) = body.split_once('{')?;
    let mut statements = prefix.split(';');
    let guard = statements.next_back()?.trim().strip_prefix("if")?.trim();
    let condition = guard.strip_prefix('(')?.strip_suffix(')')?;
    let mut samples = std::collections::HashSet::new();
    let mut aliases = std::collections::HashMap::new();
    // Only immutable declarations before the first guard. Reject assignments,
    // swizzles, calls with out parameters and any other unknown side effects.
    for stmt in statements {
        let (decl, rhs) = stmt.split_once('=')?;
        let mut words = decl.split_whitespace();
        let ty = words.next()?;
        let name = words.next()?;
        if !is_ident(name)
            || words.next().is_some()
            || name.starts_with("u_")
            || matches!(name, "v_st" | "o")
        {
            return None;
        }
        match ty {
            "vec4" if is_direct_tex_sample(rhs) => {
                samples.insert(name);
            }
            "float" => {
                let binding = if rhs.trim().parse::<f32>().is_ok_and(f32::is_finite) {
                    None
                } else {
                    Some(parse_uniform_scale(rhs, params)?)
                };
                aliases.insert(name, binding);
            }
            _ => return None,
        }
    }
    let (block, _) = block.split_once('}')?;
    let (assignment, ret) = block.split_once(';')?;
    let (output, rhs) = assignment.split_once('=')?;
    if ret.trim() != "return;"
        || output.trim() != "o"
        || !(is_direct_tex_sample(rhs) || samples.contains(rhs.trim()))
    {
        return None;
    }
    parse_guard(condition, params, &aliases, 32)
}

fn is_trusted_builtin_glsl(source: &str, line_offset: u32) -> bool {
    static TRUSTED: std::sync::OnceLock<std::collections::HashSet<pm_glsl::Key>> =
        std::sync::OnceLock::new();
    let set = TRUSTED.get_or_init(|| {
        let mut keys = std::collections::HashSet::new();
        for def in builtin_definitions()
            .definitions
            .into_iter()
            .chain(versions::builtin_snapshot().definitions)
        {
            if let Some(glsl) = def.glsl {
                keys.insert(pm_glsl::Key::new(&glsl.source, glsl.body_line_offset, ""));
            }
        }
        keys
    });
    set.contains(&pm_glsl::Key::new(source, line_offset, ""))
}

fn prepare_trusted_shared(
    cache: &pm_glsl::Cache,
    context: &str,
    source: &str,
    line_offset: u32,
) -> Arc<Result<Prepared, Failure>> {
    type SharedMap = std::collections::HashMap<(String, pm_glsl::Key), Arc<Result<Prepared, Failure>>>;
    static SHARED: std::sync::OnceLock<std::sync::Mutex<SharedMap>> = std::sync::OnceLock::new();
    let key = (context.to_owned(), cache.key(source, line_offset));
    if let Ok(guard) = SHARED.get_or_init(Default::default).lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    let prepared = cache.prepare_trusted(&loops::tight(source), line_offset);
    if let Ok(mut guard) = SHARED.get_or_init(Default::default).lock() {
        if guard.len() < 512 {
            guard.insert(key, prepared.clone());
        }
    }
    prepared
}

/// Whether GLSL `source` may read `u_time` or `u_frame`: it names one again
/// after declaring it, or splices lines (which could spell a name in parts).
fn reads_clock(source: &str) -> bool {
    source.matches("u_time").count() > 1
        || source.matches("u_frame").count() > 1
        || source.contains('\\')
}

/// Whether GLSL `source` addresses the physical raster: `texelFetch`,
/// `texelFetchOffset`, `textureSize` or `gl_FragCoord` outside comments.
/// Such a shader cannot be given composition pixels in place of the texels
/// it is drawn on, so its chain draws at the composition's density
/// (`crate::plan::comp_pass`).
pub(crate) fn physical_idiom(source: &str) -> bool {
    let mut code = String::with_capacity(source.len());
    let mut rest = source;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("//") {
            rest = r.find('\n').map_or("", |i| &r[i..]);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.find("*/").map_or("", |i| &r[i + 2..]);
            code.push(' ');
        } else {
            let c = rest.chars().next().unwrap();
            code.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    // A fetch of the fragment's own texel (`texelFetch(t, ivec2(gl_FragCoord.xy),
    // 0)`) reads the same pixel at any density: it is not physical addressing.
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let mut own = 0;
    let mut at = 0;
    while let Some(i) = compact[at..].find("texelFetch(") {
        let start = at + i + "texelFetch(".len();
        let rest = &compact[start..];
        let name = rest.find(',').filter(|&n| {
            n > 0
                && rest[..n]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if let Some(n) = name
            && rest[n..].starts_with(",ivec2(gl_FragCoord.xy),0)")
        {
            own += 1;
        }
        at = start;
    }
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let count = |word: &str| {
        code.split(|c: char| !ident(c))
            .filter(|w| *w == word)
            .count()
    };
    count("texelFetch") > own
        || count("gl_FragCoord") > own
        || count("texelFetchOffset") > 0
        || count("textureSize") > 0
}

#[cfg(test)]
mod physical_tests {
    use super::physical_idiom;
    #[test]
    fn physical_addressing_is_found_and_own_pixel_reads_are_not() {
        assert!(physical_idiom(
            "o = texelFetch(u_tex, ivec2(v_px) + ivec2(1, 0), 0);"
        ));
        assert!(physical_idiom("ivec2 s = textureSize(u_tex, 0);"));
        assert!(physical_idiom("vec2 uv = gl_FragCoord.xy / u_res;"));
        assert!(!physical_idiom(
            "vec4 c = texelFetch( u_tex , ivec2(gl_FragCoord.xy), 0 );"
        ));
        assert!(!physical_idiom(
            "// texelFetch(u_tex, p, 0)\n/* textureSize */ o = texture(u_tex, v_st);"
        ));
        assert!(physical_idiom(
            "vec4 c = texelFetch(u_tex, ivec2(gl_FragCoord.xy), 0); vec4 d = texelFetch(u_tex, ivec2(gl_FragCoord.xy) + 1, 0);"
        ));
    }

    fn num(key: &str) -> pm_protocol::definitions::ParamSpec {
        pm_protocol::definitions::ParamSpec::Number {
            key: key.into(),
            default: 0.,
            min: 0.,
            max: 100.,
            step: None,
        }
    }

    fn parse_guard(
        source: &str,
        params: &[pm_protocol::definitions::ParamSpec],
    ) -> Option<super::IdentityGuard> {
        let shader = format!(
            "#version 300 es\nprecision highp float;
             in vec2 v_st; uniform sampler2D u_tex; uniform int u_pass; out vec4 o;
             void mutate(inout vec4 c) {{ c *= .5; }} {source}"
        );
        let prepared = pm_glsl::pipeline::prepare_trusted_in_process(&shader, 0).unwrap();
        super::parse_identity_clauses(&prepared, source, params)
    }

    #[test]
    fn identity_requires_builtin_origin_even_for_bundled_source() {
        use pm_protocol::definitions::DefinitionOrigin;

        let mut effects = super::Effects::new("test");
        let mut set = super::builtin_definitions();
        set.definitions.retain(|d| d.id.as_str() == "blur");
        let def = &set.definitions[0];
        let key = (def.kind, def.id.clone());
        effects.set_snapshot(&set).unwrap();
        assert!(effects.identity_guard(&key).is_some());
        for origin in [
            DefinitionOrigin::Local,
            DefinitionOrigin::Fork,
            DefinitionOrigin::Store,
        ] {
            set.definitions[0].origin = origin;
            effects.set_snapshot(&set).unwrap();
            assert!(effects.identity_guard(&key).is_none());
        }
    }

    #[test]
    fn identity_rejects_ambiguous_comment_endings() {
        for source in [
            r"uniform float u_amount; void main() {
                // keep the picture when amount is low \
                if (u_amount < .5) { o = texture(u_tex, v_st); return; }
                o = vec4(u_amount, 0., 0., 1.); }",
            "uniform float u_amount;
             void main() {
                 if (u_amount < 1.) {
                     o = texture(u_tex,v_st); // dim\r o *= 0.375;
                     return;
                 }
                 o = vec4(1.);
             }",
        ] {
            assert!(parse_guard(source, &[num("amount")]).is_none());
        }
    }

    #[test]
    fn identity_rebinds_positional_guards_on_reinstall() {
        let mut effects = super::Effects::new("test");
        let mut set = super::builtin_definitions();
        set.definitions.retain(|d| d.id.as_str() == "blur");
        let def = &mut set.definitions[0];
        def.params.push(num("second"));
        let key = (def.kind, def.id.clone());
        for expected in ["amount", "second"] {
            effects.set_snapshot(&set).unwrap();
            let Some(super::IdentityGuard::Comparison(c)) = effects.identity_guard(&key) else {
                panic!("expected blur guard");
            };
            assert_eq!(c.param, expected);
            set.definitions[0].params.swap(0, 1);
        }
    }

    #[test]
    fn identity_rejects_toggle_falling_back_over_numeric_guard() {
        let source = "uniform float u_p1;
            void main() {
                if (u_p1 < .5) { o = texture(u_tex,v_st); return; }
                float u_enabled = 1.;
                o = vec4(u_enabled);
            }";
        let toggle = pm_protocol::definitions::ParamSpec::Toggle {
            key: "enabled".into(),
            default: true,
        };
        let inactive = "uniform float u_p1, u_enabled; void main() {
            if (u_p1 < .5) { o = texture(u_tex,v_st); return; } o = vec4(1.); }";
        let params = [num("p1"), toggle];
        assert!(parse_guard(source, &params).is_none());
        assert!(parse_guard(inactive, &params).is_none());
    }

    #[test]
    fn identity_rejects_shadowed_uniform_after_guard() {
        let source = "uniform float u_amount; void main() {
            if (u_amount < .5) { o = texture(u_tex,v_st); return; }
            float u_amount = 1.; o = vec4(u_amount); }";
        assert!(parse_guard(source, &[num("amount")]).is_none());
    }

    #[test]
    fn identity_rejects_unbound_positional_alias() {
        let source = "uniform float u_amount, u_p0;
            void main() { if (u_p0 > .25) { o = texture(u_tex,v_st); return; }
            o = vec4(u_amount); }";
        assert!(parse_guard(source, &[num("amount")]).is_none());
    }

    #[test]
    fn identity_rejects_gradient_count_overwriting_numeric_guard() {
        use pm_protocol::definitions::{GradientStop, ParamSpec};
        let source = "uniform float u_rampCount; void main() {
            if (u_rampCount < 1.) { o = texture(u_tex,v_st); return; } o = vec4(1.); }";
        let ramp = ParamSpec::GradientStops {
            key: "ramp".into(),
            default: vec![
                GradientStop { position: 0., color: [0.; 4] },
                GradientStop { position: 1., color: [1.; 4] },
            ],
        };
        assert!(parse_guard(source, &[num("rampCount")]).is_some());
        assert!(parse_guard(source, &[num("rampCount"), ramp]).is_none());
    }

    #[test]
    fn identity_requires_a_declared_float_and_number_parameter() {
        let source = "uniform float u_amount; void main() {
            if (u_amount > .25) { o = texture(u_tex,v_st); return; } o = vec4(0.); }";
        for ty in ["int", "bool", "vec4"] {
            let shader = source
                .replace("float", ty)
                .replace("u_amount > .25", "float(u_amount) > .25");
            assert!(parse_guard(&shader, &[num("amount")]).is_none());
        }
        let toggle = pm_protocol::definitions::ParamSpec::Toggle {
            key: "amount".into(),
            default: false,
        };
        assert!(parse_guard(source, &[toggle]).is_none());
    }

    #[test]
    fn identity_requires_a_uniform_guard_and_an_untouched_sample() {
        use super::plan::{Binding, Param};
        let parse = |body: &str| {
            parse_guard(
                &format!("uniform float u_resolve; void main() {{ {body} o = vec4(0.); }}"),
                &[num("resolve")],
            )
        };
        for body in [
            "if ((u_resolve < 1. || u_resolve >= 99.) && v_st.x < 0.5) { o = texture(u_tex,v_st); return; }",
            "if (u_resolve < 1. || texture(u_tex,v_st).r > 0.) { o = texture(u_tex,v_st); return; }",
            "vec4 c = texture(u_tex,v_st); c.rgb *= 0.5; if (u_resolve < 1.) { o = c; return; }",
            "vec4 c = texture(u_tex,v_st); mutate(c); if (u_resolve < 1.) { o = c; return; }",
            "float r = u_resolve; r++; if (r < 1.) { o = texture(u_tex,v_st); return; }",
        ] {
            assert!(parse(body).is_none(), "{body}");
        }
        let threshold = parse("if (u_resolve < 1.) { o = texture(u_tex,v_st); return; }").unwrap();
        assert!(!threshold.holds(&[Param {
            key: "resolve".into(),
            color: false,
            value: Binding::Float(1. - f64::EPSILON),
        }]));
        let guard = parse("vec4 c = texture(u_tex,v_st); if ((u_resolve < 1. || u_resolve >= 99.) && u_resolve > 0.) { o = c; return; }").unwrap();
        for (value, expected) in [(0., false), (0.5, true), (50., false), (100., true)] {
            assert_eq!(
                guard.holds(&[Param {
                    key: "resolve".into(),
                    color: false,
                    value: Binding::Float(value),
                }]),
                expected
            );
        }
    }

    #[test]
    fn identity_clauses_detected_for_dot_matrix_blur_and_progressive_blur() {
        let dm = parse_guard(
            "uniform float u_resolve; void main() {\n\
               vec4 crisp = texture(u_tex, v_st);\n\
               float res = clamp(u_resolve / 100.0, 0.0, 1.0);\n\
               if (res >= 0.999) { o = crisp; return; }\n\
               o = vec4(1.0);\n\
             }",
            &[num("pitch"), num("resolve")],
        );
        let dm = dm.unwrap();
        assert!(dm.holds(&[super::plan::Param {
            key: "resolve".into(),
            color: false,
            value: super::plan::Binding::Float(100.),
        }]));
        let super::IdentityGuard::Comparison(dm) = dm else {
            panic!("expected one uniform comparison");
        };
        assert_eq!(dm.param, "resolve");
        assert!(dm.holds(100.0));
        assert!(!dm.holds(50.0));

        let blur = parse_guard(
            "uniform float u_p0; void main() {\n\
               float r = u_p0;\n\
               if (r < .25) { o = texture(u_tex, v_st); return; }\n\
               vec2 dir = u_pass == 0 ? vec2(1., 0.) : vec2(0., 1.);\n\
               o = vec4(0.0);\n\
             }",
            &[num("amount")],
        );
        let super::IdentityGuard::Comparison(blur) = blur.unwrap() else {
            panic!("expected one uniform comparison");
        };
        assert_eq!(blur.param, "amount");
        assert!(blur.holds(0.0));
        assert!(!blur.holds(4.0));

        let pb = parse_guard(
            "uniform float u_mix; void main() {\n\
               vec4 original = texture(u_tex, v_st);\n\
               float radius = 5.0;\n\
               if (radius < 0.001 || u_mix <= 0.0) { o = original; return; }\n\
               o = vec4(0.0);\n\
             }",
            &[num("radius"), num("mix")],
        );
        let super::IdentityGuard::Any(terms) = pb.unwrap() else {
            panic!("expected disjunction");
        };
        let [
            super::IdentityGuard::Unproven,
            super::IdentityGuard::Comparison(pb),
        ] = terms.as_slice()
        else {
            panic!("expected one provable mix comparison");
        };
        assert_eq!(pb.param, "mix");
        assert!(pb.holds(0.0));
        assert!(!pb.holds(50.0));
    }
}

/// The renderer's definitions and their programs.
pub struct Effects {
    pub(crate) file_app_version: Option<String>,
    pub(crate) versioned_builtins: bool,
    /// Viewer frames: an effect whose provider isn't installed is bypassed
    /// (its layer draws without it) instead of refusing the layer.
    pub(crate) bypass_missing: bool,
    bypassed: std::sync::Mutex<Vec<crate::LayerFailure>>,
    /// Neutral of a layer map: byte projects have a representable 128 of 255.
    pub(crate) map_midpoint: f64,
    set: DefinitionSet,
    /// Whether any definitions were given. Without them nothing is known
    /// missing either, and effects and transitions are routed.
    configured: bool,
    /// Ids an embedded set lists as missing (`DefinitionSetSnapshot`
    /// carries ids without kinds; contract 10, open question 3).
    missing_ids: std::collections::BTreeSet<DefinitionId>,
    entries: BTreeMap<(DefinitionKind, DefinitionId), Entry>,
    /// Shared by the renderers' definition sets ([`Effects::sibling`]).
    cache: Arc<pm_glsl::Cache>,
    context: String,
    pub watchdog: Watchdog,
    /// The frame's uniforms (draw quads and legacy programs' blocks), its
    /// ranges of shared chunks (a buffer per pass per frame before); here
    /// so the effect runner's mid-frame submit can flush them.
    pub(crate) uniforms: crate::exec::UniformPool,
    /// The frame runs in time slices (`crate::slices`).
    pub(crate) slices: Option<crate::slices::Slices>,
    /// The passes the frame's encoder holds (`crate::slices::relieve`).
    pub(crate) recorded: crate::slices::Recorded,
    /// Effects and transitions only the fallback runner draws
    /// ([`fallback`]).
    pub fallback: fallback::EffectFallback,
    /// What an empty texture unit samples: (0, 0, 0, 1), per format.
    dummies: std::collections::HashMap<wgpu::TextureFormat, pm_gpu::Target>,
    pub(crate) assets: resources::Assets,
    /// The effect types each subtree of the document uses
    /// ([`versions::for_document`]).
    pub(crate) effect_types: crate::doc_walk::SubtreeMemo<String>,
    mips: Option<crate::sampling::gpu::Resampler>,
    /// The reduced copy the frame's blurs sample ([`exec::Gpu::reduced`]);
    /// dropped when the frame is recorded.
    pub(crate) reduced: Option<pm_gpu::Target>,
    simple: PixelPipelines,
    /// Programs built ahead of their first frame (decision PROBE-1).
    prewarm: prewarm::Prewarm,
    /// Cached SHA-256 digest of the active definitions snapshot (invalidated
    /// whenever definitions change) so material capture never re-serializes
    /// every shader definition on every frame.
    definitions_digest: std::sync::OnceLock<[u8; 32]>,
    /// Time frames spent building programs or waiting for builds in
    /// flight (µs; renderer telemetry).
    pub(crate) frame_build_us: u64,
    /// Zero-preserving effect passes keep to the pixels they can change
    /// ([`bounds`]; on unless a test compares against shading everything).
    pub(crate) scissor_passes: bool,
    /// Tests: every program build fails with this, and builds are counted.
    #[cfg(test)]
    fail_builds: Option<Failure>,
    #[cfg(test)]
    builds: u32,
}

/// Per-pixel passes around legacy programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SimpleOp {
    /// `clamp: true`: the effect's output limited to 0..1.
    Clamp,
    /// Premultiplied linear light to premultiplied E (a legacy program's
    /// input with linear blending on).
    EncodeE,
    /// Premultiplied E back to premultiplied linear light (its output).
    ///
    /// Legacy programs write alpha above 1 (glow adds its light over
    /// `u_orig`, so alpha reaches 1 + intensity) and color with no alpha
    /// (emitted light). Both passes divide by alpha only within (floor, 1];
    /// elsewhere the premultiplied color is light and is converted per
    /// channel, as if its alpha were 1 (the frame's output encode does the
    /// same, `composite/ops.wgsl`). Where no linear-light blend touches the
    /// pixel (over black or transparency) it then displays the E value it
    /// displays in Standard.
    DecodeE,
}

type PixelPipeline = Arc<std::sync::OnceLock<(wgpu::RenderPipeline, wgpu::BindGroupLayout)>>;
type PixelPipelines = Arc<
    std::sync::Mutex<std::collections::HashMap<(SimpleOp, wgpu::TextureFormat), PixelPipeline>>,
>;

const SIMPLE_WGSL: &str = "
@group(0) @binding(0) var src: texture_2d<f32>;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
  let a = vec2<f32>(f32(i & 1u), f32(i >> 1u));
  return vec4<f32>(a * 2.0 - 1.0, 0.0, 1.0);
}
fn texel(p: vec4<f32>) -> vec4<f32> {
  return textureLoad(src, vec2<i32>(p.xy), 0);
}
@fragment fn clamp01(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
  return store(clamp(texel(p), vec4<f32>(0.0), vec4<f32>(1.0)));
}
fn coverage(a: f32) -> bool {
  return pm_may_unpremultiply(a) && a <= 1.0;
}
@fragment fn encode(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
  let c = texel(p);
  if (coverage(c.a)) {
    return store(pm_premultiplied_linear_to_e(c));
  }
  return store(vec4<f32>(pm_e_encode3(c.rgb), c.a));
}
@fragment fn decode(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
  let c = texel(p);
  if (coverage(c.a)) {
    return store(pm_premultiplied_e_to_linear(c));
  }
  return store(vec4<f32>(pm_e_decode3(c.rgb), c.a));
}
";

/// The built-in definitions as the kernel snapshots them, and `PM.VERT`
/// (`src/effects/builtins.json`, written by `tools/effects/builtins.ts`).
pub fn builtin_definitions() -> DefinitionSetSnapshot {
    #[derive(serde::Deserialize)]
    struct Builtins {
        vertex: String,
        definitions: Vec<DefinitionSnapshot>,
    }
    let builtins: Builtins = serde_json::from_str(include_str!("builtins.json"))
        .expect("builtins.json is a definition list");
    debug_assert_eq!(builtins.vertex, VERTEX);
    DefinitionSetSnapshot {
        generation: Seq::new(1).expect("1 is safe"),
        definitions: builtins.definitions,
        missing: Vec::new(),
    }
}

pub(crate) fn diagnostics(failure: &Failure) -> Vec<ShaderDiagnostic> {
    failure
        .diagnostics
        .iter()
        .map(|d| ShaderDiagnostic {
            // 0: the problem is in Powermove's preamble or generated
            // declarations, not in a line the author wrote.
            line: d.line.unwrap_or(0),
            column: None,
            message: d.message.clone(),
        })
        .collect()
}

pub(crate) fn truncate(mut message: String) -> String {
    const MAX: usize = pm_protocol::error::MAX_ERROR_MESSAGE_BYTES;
    if message.len() > MAX {
        let mut end = MAX - 3;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
        message.push_str("...");
    }
    message
}

/// The definition-scoped error a failure is reported as (contract 7).
pub fn definition_error(id: &DefinitionId, status: &Status) -> Option<EngineError> {
    let (code, failure, what) = match status {
        Status::Ready => return None,
        Status::Refused(f) => (ErrorCode::ShaderCompile, f, "does not compile"),
        Status::NeedsFallback(f) => (
            ErrorCode::NotHeadlessRenderable,
            f,
            "compiles in WebGL but not in the native engine's pipeline",
        ),
    };
    let message = truncate(format!(
        "The shader of {} {what} ({}: {}).",
        id.as_str(),
        failure.stage.name(),
        failure.message.lines().next().unwrap_or_default()
    ));
    Some(
        EngineError::new(
            code,
            ErrorScope::Definition {
                definition: id.clone(),
            },
            message,
        )
        .with_retry(Retry::AfterUserAction)
        .with_detail(ErrorDetail::ShaderCompile {
            diagnostics: diagnostics(failure),
        }),
    )
}

impl Effects {
    pub(crate) fn take_bypassed(&self) -> Vec<crate::LayerFailure> {
        std::mem::take(&mut *self.bypassed.lock().unwrap())
    }

    fn report_bypassed(
        &self,
        composition: String,
        layer: &pm_model::Node,
        effect: &str,
        feature: &crate::Feature,
    ) {
        self.bypassed.lock().unwrap().push(crate::LayerFailure {
            composition,
            layer: crate::js::layer_id(layer),
            message: format!("effect {effect} bypassed: {feature}"),
        });
    }

    /// `context` names the device (back end and driver) for the
    /// translation cache.
    pub fn new(context: impl Into<String>) -> Effects {
        let context = context.into();
        Effects::with_cache(
            Arc::new(pm_glsl::Cache::new(context.clone(), None)),
            context,
        )
    }

    fn with_cache(cache: Arc<pm_glsl::Cache>, context: String) -> Effects {
        Effects {
            assets: Default::default(),
            effect_types: Default::default(),
            mips: None,
            reduced: None,
            file_app_version: None,
            versioned_builtins: false,
            bypass_missing: false,
            bypassed: Default::default(),
            map_midpoint: 0.5,
            set: DefinitionSet::default(),
            configured: false,
            missing_ids: Default::default(),
            entries: BTreeMap::new(),
            cache,
            context,
            watchdog: Watchdog::default(),
            uniforms: crate::exec::UniformPool::default(),
            slices: None,
            recorded: Default::default(),
            fallback: Default::default(),
            dummies: Default::default(),
            simple: Default::default(),
            prewarm: Default::default(),
            definitions_digest: std::sync::OnceLock::new(),
            frame_build_us: 0,
            scissor_passes: true,
            #[cfg(test)]
            fail_builds: None,
            #[cfg(test)]
            builds: 0,
        }
    }

    /// An empty definition set sharing this one's translation cache (one
    /// per view of a device: each keeps its own programs and watchdog).
    pub fn sibling(&self) -> Effects {
        Effects::with_cache(self.cache.clone(), self.context.clone())
    }

    /// Keeps prepared programs on disk across processes. Siblings made
    /// before the call keep the previous cache.
    pub fn set_cache_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.cache = Arc::new(pm_glsl::Cache::new(self.context.clone(), dir));
    }

    /// Releases retained SPIR-V translation cache entries from memory while
    /// keeping compiled GPU pipelines and the on-disk cache intact, and shuts
    /// down idle prewarm worker threads.
    pub fn clear_translation_cache(&mut self) {
        self.cache.clear_memory();
        self.prewarm.shutdown_idle();
    }

    pub fn configured(&self) -> bool {
        self.configured
    }

    /// Replaces every definition with an embedded set (an export job, a
    /// collected project, `pm-cli`, tests, the interactive engine's view).
    /// Definitions whose source did not change keep their program and their
    /// watchdog record (an effect the watchdog turned off stays off); a
    /// changed or removed one is translated again or dropped.
    pub fn set_snapshot(
        &mut self,
        snapshot: &DefinitionSetSnapshot,
    ) -> Result<Vec<EngineError>, UpdateError> {
        self.versioned_builtins = false;
        self.file_app_version = None;
        let mut set = DefinitionSet::default();
        let generation = snapshot.generation.max(Seq::new(1).expect("safe"));
        let update = DefinitionsUpdate {
            generation,
            full: true,
            upserts: snapshot.definitions.clone(),
            removals: Vec::new(),
        };
        set.apply(&update)?;
        self.missing_ids = snapshot.missing.iter().cloned().collect();
        self.set = set;
        self.definitions_digest = std::sync::OnceLock::new();
        self.configured = true;
        let live: std::collections::BTreeSet<_> = snapshot
            .definitions
            .iter()
            .map(|d| (d.kind, d.id.clone()))
            .collect();
        self.drop_entries(|k| !live.contains(k));
        let failures = self.translate_batch(&snapshot.definitions);
        Ok(failures)
    }

    /// Drops the entries `gone` selects, with their watchdog records.
    fn drop_entries(&mut self, gone: impl Fn(&(DefinitionKind, DefinitionId)) -> bool) {
        let removed: Vec<_> = self.entries.keys().filter(|k| gone(k)).cloned().collect();
        for key in removed {
            self.entries.remove(&key);
            self.watchdog.forget(key.0, &key.1);
        }
    }

    /// Forgets every definition: effects and transitions are routed again.
    pub fn clear(&mut self) {
        self.set = DefinitionSet::default();
        self.definitions_digest = std::sync::OnceLock::new();
        self.configured = false;
        self.missing_ids.clear();
        self.entries.clear();
        self.watchdog.reset();
        self.prewarm = Default::default();
        self.uniforms = Default::default();
    }

    /// Cached SHA-256 digest of `self.snapshot()` (`definitions` + `missing`).
    pub(crate) fn definitions_digest(&self) -> [u8; 32] {
        *self.definitions_digest.get_or_init(|| {
            use sha2::{Digest, Sha256};
            let definitions = self.snapshot();
            let mut h = Sha256::new();
            h.update(serde_json::to_vec(&definitions.definitions).unwrap_or_default());
            h.update(serde_json::to_vec(&definitions.missing).unwrap_or_default());
            h.finalize().into()
        })
    }

    /// The definition set an export job or Collect Project embeds.
    pub fn snapshot(&self) -> DefinitionSetSnapshot {
        let mut snapshot = self.set.snapshot();
        for id in &self.missing_ids {
            if !snapshot.missing.contains(id) && !snapshot.definitions.iter().any(|d| &d.id == id) {
                snapshot.missing.push(id.clone());
            }
        }
        snapshot
    }

    /// Translates a batch of snapshots, preparing cache misses in parallel.
    fn translate_batch(&mut self, snapshots: &[DefinitionSnapshot]) -> Vec<EngineError> {
        let mut misses: Vec<usize> = Vec::new();
        for (i, snapshot) in snapshots.iter().enumerate() {
            let key = (snapshot.kind, snapshot.id.clone());
            let Some(glsl) = &snapshot.glsl else {
                continue;
            };
            let source_key = self.cache.key(&glsl.source, glsl.body_line_offset);
            if self.entries.get(&key).is_some_and(|e| e.key == source_key) {
                continue;
            }
            if is_trusted_builtin_glsl(&glsl.source, glsl.body_line_offset) {
                // Install lazy entries in the second pass, alongside cache hits.
                continue;
            }
            misses.push(i);
        }
        let prepared_misses = if misses.len() > 1 {
            let cache = &self.cache;
            pm_model::parallel::map(misses.len(), |idx| {
                let glsl = snapshots[misses[idx]].glsl.as_ref().unwrap();
                cache.prepare(&glsl.source, glsl.body_line_offset)
            })
        } else {
            misses
                .iter()
                .map(|&snap_idx| {
                    let glsl = snapshots[snap_idx].glsl.as_ref().unwrap();
                    self.cache.prepare(&glsl.source, glsl.body_line_offset)
                })
                .collect()
        };
        let mut miss_iter = misses.into_iter().zip(prepared_misses).peekable();
        let mut failures = Vec::new();
        for (i, snapshot) in snapshots.iter().enumerate() {
            if let Some(&(snap_idx, _)) = miss_iter.peek()
                && snap_idx == i
            {
                let (_, prepared) = miss_iter.next().unwrap();
                if let Some(e) = self.apply_prepared(snapshot, prepared) {
                    failures.push(e);
                }
            } else if let Some(e) = self.translate(snapshot) {
                failures.push(e);
            }
        }
        failures
    }

    /// Translates one snapshot (cached by source); reuses the program when
    /// the source did not change.
    fn translate(&mut self, snapshot: &DefinitionSnapshot) -> Option<EngineError> {
        let key = (snapshot.kind, snapshot.id.clone());
        let Some(glsl) = &snapshot.glsl else {
            self.entries.remove(&key);
            return None;
        };
        let source_key = self.cache.key(&glsl.source, glsl.body_line_offset);
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.key == source_key
        {
            // The program is source-keyed, but positional bindings depend on
            // the current parameter order and types.
            if snapshot.kind == DefinitionKind::Effect {
                entry.identity.take();
            }
            return definition_error(&snapshot.id, &entry.status);
        }
        if is_trusted_builtin_glsl(&glsl.source, glsl.body_line_offset) {
            self.watchdog.forget(snapshot.kind, &snapshot.id);
            self.entries.insert(
                key,
                Entry {
                    key: source_key,
                    status: Status::Ready,
                    prepared: Default::default(),
                    program: None,
                    retry: None,
                    physical: physical_idiom(&glsl.source),
                    clock: reads_clock(&glsl.source),
                    trusted_builtin: true,
                    lazy_source: Some((glsl.source.clone(), glsl.body_line_offset)),
                    identity: Default::default(),
                },
            );
            return None;
        }
        let prepared = self.cache.prepare(&glsl.source, glsl.body_line_offset);
        self.apply_prepared(snapshot, prepared)
    }

    fn apply_prepared(
        &mut self,
        snapshot: &DefinitionSnapshot,
        prepared: Arc<Result<Prepared, Failure>>,
    ) -> Option<EngineError> {
        let key = (snapshot.kind, snapshot.id.clone());
        let Some(glsl) = &snapshot.glsl else {
            self.entries.remove(&key);
            return None;
        };
        let source_key = self.cache.key(&glsl.source, glsl.body_line_offset);
        let mut lazy_source = None;
        let (status, prepared) = match prepared.as_ref() {
            Ok(p) => (Status::Ready, Some(Arc::new(p.clone()))),
            // A compiler that crashed or ran out of time says nothing about
            // this source: the first frame that draws it translates it.
            Err(f) if f.stage.retryable() => {
                lazy_source = Some((glsl.source.clone(), glsl.body_line_offset));
                (Status::Ready, None)
            }
            Err(f) if f.stage.webgl_refuses() => (Status::Refused(f.clone()), None),
            Err(f) => (Status::NeedsFallback(f.clone()), None),
        };
        let error = definition_error(&snapshot.id, &status);
        // A changed definition gets a fresh watchdog record.
        self.watchdog.forget(snapshot.kind, &snapshot.id);
        self.entries.insert(
            key,
            Entry {
                key: source_key,
                status,
                prepared: prepared.map(Into::into).unwrap_or_default(),
                program: None,
                retry: None,
                physical: physical_idiom(&glsl.source),
                clock: reads_clock(&glsl.source),
                trusted_builtin: false,
                lazy_source,
                identity: Default::default(),
            },
        );
        error
    }

    pub fn get(&self, kind: DefinitionKind, id: &str) -> Option<&DefinitionSnapshot> {
        self.set.get(kind, &DefinitionId::from(id))
    }

    pub fn is_missing(&self, kind: DefinitionKind, id: &str) -> bool {
        let id = DefinitionId::from(id);
        self.set.is_missing(kind, &id)
            || (self.set.get(kind, &id).is_none() && self.missing_ids.contains(&id))
    }

    pub fn status(&self, kind: DefinitionKind, id: &str) -> Option<&Status> {
        self.entries
            .get(&(kind, DefinitionId::from(id)))
            .map(|e| &e.status)
    }

    /// What the program of a definition does with noise ([`pm_glsl::noise`]).
    /// One that can't be looked at counts as the worst.
    pub(crate) fn noise(&self, kind: DefinitionKind, id: &str) -> pm_glsl::noise::Noise {
        let entry = self.entries.get(&(kind, DefinitionId::from(id)));
        let Some(entry) = entry.filter(|e| matches!(e.status, Status::Ready)) else {
            return Default::default();
        };
        let Ok(prepared) = entry.prepared(&self.cache, &self.context) else {
            return pm_glsl::noise::Noise::UNKNOWN;
        };
        let program = if entry.trusted_builtin {
            prepared.finish_trusted_in_process()
        } else {
            prepared.finish()
        };
        program.map_or(pm_glsl::noise::Noise::UNKNOWN, |p| pm_glsl::noise::of(&p.fragment.module))
    }

    /// The time a chain of `steps` is drawn with at `time`: zero when no step
    /// reads the clock, so equal chains compare equal at every time (the
    /// samples of a blurred frame, successive frames).
    fn chain_time(&self, steps: &[plan::EffectStep], time: f64) -> f64 {
        let clock = |step: &plan::EffectStep| {
            step.temporal
                || !step.references.is_empty()
                || self
                    .entries
                    .get(&(
                        DefinitionKind::Effect,
                        DefinitionId::from(step.definition.as_str()),
                    ))
                    .is_none_or(|e| e.clock || !matches!(e.status, Status::Ready))
        };
        if steps.iter().any(clock) { time } else { 0. }
    }

    /// Whether `step` is statically proven to execute an early-return identity
    /// (`o = texture(u_tex, v_st); return;`) for its evaluated parameters.
    fn is_identity_step(&self, step: &plan::EffectStep) -> bool {
        if step.clamp
            || step.backdrop
            || step.temporal
            || !step.references.is_empty()
            || !step.assets.is_empty()
            || step.spatial.is_some_and(|s| s.grid.is_some() || s.lod > 0)
        {
            return false;
        }
        self.identity_guard(&(
            DefinitionKind::Effect,
            DefinitionId::from(step.definition.as_str()),
        ))
        .is_some_and(|guard| guard.holds(&step.params))
    }

    fn identity_guard(&self, key: &(DefinitionKind, DefinitionId)) -> Option<&IdentityGuard> {
        let entry = self.entries.get(key)?;
        let def = self.set.get(key.0, &key.1)?;
        // Extensions can reuse bundled source, and snapshots can supply new source.
        if def.origin != pm_protocol::definitions::DefinitionOrigin::BuiltIn
            || !entry.trusted_builtin
            || !matches!(entry.status, Status::Ready)
        {
            return None;
        }
        entry
            .identity
            .get_or_init(|| {
                let glsl = def.glsl.as_ref()?;
                let prepared = entry.prepared(&self.cache, &self.context).ok()?;
                parse_identity_clauses(prepared, &glsl.source, &def.params)
            })
            .as_ref()
    }

    /// The source hash of a definition's program (content keys).
    pub fn source_key(&self, kind: DefinitionKind, id: &str) -> Option<pm_glsl::Key> {
        self.entries
            .get(&(kind, DefinitionId::from(id)))
            .map(|e| e.key)
    }

    /// A 1×1 (0, 0, 0, 1) texture: WebGL2 samples an empty unit so.
    pub(crate) fn dummy(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> pm_gpu::Target {
        self.dummies
            .entry(format)
            .or_insert_with(|| {
                let t = pm_gpu::Target::new(
                    device,
                    "pm empty texture unit",
                    1,
                    1,
                    format,
                    wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                );
                let bytes: Vec<u8> = match format {
                    wgpu::TextureFormat::Rgba32Float => [0.0f32, 0.0, 0.0, 1.0]
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect(),
                    // rgba16float: 0, 0, 0, 1.0 (0x3c00).
                    _ => vec![0, 0, 0, 0, 0, 0, 0x00, 0x3c],
                };
                queue.write_texture(
                    t.texture.as_image_copy(),
                    &bytes,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes.len() as u32),
                        rows_per_image: Some(1),
                    },
                    wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                );
                t
            })
            .clone()
    }

    /// The pipeline of a per-pixel pass.
    pub(crate) fn simple_pipeline(
        &self,
        device: &wgpu::Device,
        op: SimpleOp,
        format: wgpu::TextureFormat,
    ) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout) {
        Self::pixel_pipeline(&self.simple, device, op, format)
    }

    fn pixel_pipeline(
        pipelines: &PixelPipelines,
        device: &wgpu::Device,
        op: SimpleOp,
        format: wgpu::TextureFormat,
    ) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout) {
        let pipeline = pipelines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((op, format))
            .or_default()
            .clone();
        pipeline.get_or_init(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("pm effect pixel pass"),
                source: wgpu::ShaderSource::Wgsl(
                    // `store`: the nearest half on RGBA16F (Metal's
                    // conversion truncates), the value itself otherwise.
                    format!(
                        "{}\n{}\nfn store(c: vec4<f32>) -> vec4<f32> {{ return {}; }}\n{SIMPLE_WGSL}",
                        pm_color::wgsl::COLOR,
                        crate::nearest_half::NEAREST_HALF_WGSL,
                        if format == wgpu::TextureFormat::Rgba16Float {
                            "pm_scene_half_color(c)"
                        } else {
                            "c"
                        }
                    )
                    .into(),
                ),
            });
            let p = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pm effect pixel pass"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(match op {
                        SimpleOp::Clamp => "clamp01",
                        SimpleOp::EncodeE => "encode",
                        SimpleOp::DecodeE => "decode",
                    }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            let layout = p.get_bind_group_layout(0);
            (p, layout)
        }).clone()
    }

    pub(crate) fn prewarm_pixel_passes(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        linear: bool,
    ) -> impl FnOnce() + Send + use<> {
        let pipelines = self.simple.clone();
        let device = device.clone();
        move || {
            Self::pixel_pipeline(&pipelines, &device, SimpleOp::Clamp, format);
            if linear {
                Self::pixel_pipeline(&pipelines, &device, SimpleOp::EncodeE, format);
                Self::pixel_pipeline(&pipelines, &device, SimpleOp::DecodeE, format);
            }
        }
    }

    /// Puts programs the worker built into their definitions (decision
    /// PROBE-1). A build of a source that changed meanwhile is dropped; a
    /// build the device refused turns the definition into a fallback one,
    /// as a failed build on first use does.
    fn absorb(&mut self, built: Vec<prewarm::Built>) {
        for b in built {
            let Some(entry) = self.entries.get_mut(&b.key) else {
                continue;
            };
            if entry.key != b.source
                || entry.program.is_some()
                || !matches!(entry.status, Status::Ready)
            {
                continue;
            }
            match b.result {
                Ok(program) => entry.program = Some(program),
                Err(f) if remembered(&f) => entry.status = Status::NeedsFallback(f),
                // Built again by the first frame that draws it after the
                // backoff.
                Err(f) => entry.retry = Some(retry::Retry::after(entry.retry.as_ref(), f)),
            }
        }
    }

    /// Queues the programs of `first` (the definitions a document uses) to be
    /// built off the frame thread for `format` (decision PROBE-1). Programs
    /// already built or in flight are skipped; unused user definitions compile
    /// on first use instead of spending startup CPU and ~12 MB of memory.
    pub fn prewarm(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        first: &[(DefinitionKind, DefinitionId)],
    ) -> usize {
        self.queue_prewarm(device, format, first, false)
    }

    pub(crate) fn prewarm_selected(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        order: &[prewarm::Key],
    ) -> usize {
        self.queue_prewarm(device, format, order, true)
    }

    fn queue_prewarm(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        order: &[prewarm::Key],
        promote: bool,
    ) -> usize {
        let done = self.prewarm.take();
        self.absorb(done);
        let mut queued = 0;
        for index in 0..order.len() {
            let key = &order[if promote {
                order.len() - 1 - index
            } else {
                index
            }];
            let Some(entry) = self.entries.get_mut(key) else {
                continue;
            };
            if entry.program.is_some() || !matches!(entry.status, Status::Ready) {
                continue;
            }
            let Ok(prepared) = entry.prepared(&self.cache, &self.context) else {
                continue;
            };
            if entry
                .retry
                .as_ref()
                .and_then(retry::Retry::waiting)
                .is_some()
            {
                continue;
            }
            if self.prewarm.queue(
                key.clone(),
                entry.key,
                prepared.clone(),
                entry.trusted_builtin,
                device,
                format,
            ) {
                queued += 1;
            }
            if promote {
                self.prewarm.promote(key, entry.key);
            }
        }
        queued
    }

    /// Time spent building or awaiting native programs since the previous
    /// sample, in microseconds. Call from the renderer's worker.
    pub fn take_program_build_us(&mut self) -> u64 {
        std::mem::take(&mut self.frame_build_us)
    }

    /// The GPU program of a ready definition, built on first use. A build
    /// failure turns the definition into a fallback one.
    pub(crate) fn program(
        &mut self,
        device: &wgpu::Device,
        kind: DefinitionKind,
        id: &str,
        format: wgpu::TextureFormat,
    ) -> Result<&mut GpuProgram, Failure> {
        let entry = self
            .entries
            .get_mut(&(kind, DefinitionId::from(id)))
            .ok_or_else(|| {
                Failure::new(
                    pm_glsl::FailureStage::Rewrite,
                    format!("{id} has no program"),
                )
            })?;
        match &entry.status {
            Status::Ready => {}
            Status::Refused(f) | Status::NeedsFallback(f) => return Err(f.clone()),
        }
        pm_perf::cache(
            pm_perf::Counter::ProgramCacheHits,
            pm_perf::Counter::ProgramCacheMisses,
            entry.program.is_some(),
        );
        let building = entry.program.is_none().then(std::time::Instant::now);
        let _span = entry
            .program
            .is_none()
            .then(|| pm_perf::Span::new(pm_perf::Counter::ProgramMicros));
        if entry.program.is_none() {
            // Built ahead (decision PROBE-1): taken if it finished, waited
            // for if it is being built now.
            let key = (kind, DefinitionId::from(id));
            let done = if self.prewarm.in_flight(&key) && !self.prewarm.reclaim(&key) {
                self.prewarm.wait_for(&key)
            } else {
                self.prewarm.take()
            };
            self.absorb(done);
        }
        let entry = self
            .entries
            .get_mut(&(kind, DefinitionId::from(id)))
            .expect("looked up above");
        if let Status::Refused(f) | Status::NeedsFallback(f) = &entry.status {
            return Err(f.clone());
        }
        if entry.program.is_none() {
            if let Some(f) = entry.retry.as_ref().and_then(retry::Retry::waiting) {
                return Err(f.clone());
            }
            #[cfg(test)]
            let forced = {
                self.builds += 1;
                self.fail_builds.clone()
            };
            #[cfg(not(test))]
            let forced: Option<Failure> = None;
            let built = match forced {
                Some(f) => Err(f),
                None => entry
                    .prepared(&self.cache, &self.context)
                    .and_then(|prepared| {
                        GpuProgram::from_prepared_cached(
                            device,
                            prepared,
                            id,
                            entry.trusted_builtin,
                            Some(&self.cache),
                        )
                    }),
            };
            match built {
                Ok(p) => {
                    entry.program = Some(p);
                    entry.retry = None;
                }
                Err(f) => {
                    if f.stage.webgl_refuses() {
                        entry.status = Status::Refused(f.clone());
                    } else if remembered(&f) {
                        entry.status = Status::NeedsFallback(f.clone());
                    } else {
                        entry.retry = Some(retry::Retry::after(entry.retry.as_ref(), f.clone()));
                    }
                    return Err(f);
                }
            }
        }
        let program = entry.program.as_mut().expect("built above");
        let piped = program.pipeline(device, format).map(|_| ());
        if let Some(at) = building {
            self.frame_build_us += at.elapsed().as_micros() as u64;
        }
        let entry = self
            .entries
            .get_mut(&(kind, DefinitionId::from(id)))
            .expect("looked up above");
        if let Err(f) = piped {
            entry.status = Status::NeedsFallback(f.clone());
            entry.program = None;
            return Err(f);
        }
        Ok(entry.program.as_mut().expect("still built"))
    }
}

/// Whether a program build's failure belongs to the definition (remembered
/// until it changes) or only to this attempt: a crashed or timed-out
/// compiler says nothing about the source, and remembering it kept a
/// healthy project "waiting for a shader compiler slot" for good.
fn remembered(f: &Failure) -> bool {
    !f.stage.retryable()
}

impl crate::composite::EffectHost for Effects {
    fn prepare<'d>(
        &self,
        scope: &mut pm_eval::Scope<'_, 'd>,
        layer: &'d pm_model::Node,
        frame: crate::composite::effects::EffectFrame,
    ) -> pm_eval::JsResult<Result<Option<crate::composite::PreparedEffects>, crate::Feature>> {
        self.prepare_prefix(scope, layer, frame, None)
    }
    fn prepare_source<'d>(
        &self,
        scope: &mut pm_eval::Scope<'_, 'd>,
        layer: &'d pm_model::Node,
        frame: crate::composite::effects::EffectFrame,
        prefix: Option<usize>,
        mut raster: crate::composite::effects::SourceRaster,
        grow: bool,
    ) -> pm_eval::JsResult<
        Result<
            (
                Option<crate::composite::PreparedEffects>,
                crate::composite::effects::SourceRaster,
            ),
            crate::Feature,
        >,
    > {
        let mut steps = match plan::effect_steps_raster(
            scope,
            self,
            layer,
            frame.time,
            (1., 1.),
            prefix,
            Some(raster),
            None,
        )? {
            Ok(s) => s,
            Err(f) => return Ok(Err(f)),
        };
        let failure = |s: &str| crate::Feature::Definition(s.into());
        let mut domains = vec![];
        for step in &steps {
            let Some(def) = versions::main_definition(&step.definition) else {
                return Ok(Err(failure("Effect has no source processing contract")));
            };
            let Some(contract) = def.metadata.get("sourceProcessing") else {
                return Ok(Err(failure(
                    "Effect does not declare source processing support",
                )));
            };
            if step.backdrop || step.temporal || contract.get("geometry").is_some() {
                return Ok(Err(failure(
                    "Source raster backdrop/temporal/brush domain adapter unavailable",
                )));
            }
            let value = |key: &str| {
                step.params
                    .iter()
                    .find(|p| p.key == key)
                    .map_or(0., |p| match p.value {
                        plan::Binding::Float(v) => v,
                        _ => 0.,
                    })
            };
            let enabled = contract
                .get("when")
                .and_then(|v| v.as_str())
                .is_none_or(|k| value(k) != 0.);
            let pad = if grow && enabled {
                (contract
                    .get("pixels")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.)
                    + contract
                        .get("padding")
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str())
                        .map(|k| value(k).abs())
                        .sum::<f64>()
                        * contract
                            .get("factor")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.))
                .ceil()
            } else {
                0.
            };
            raster.extent = match raster.extent.pad(pad) {
                Ok(e) => e,
                Err(e) => return Ok(Err(failure(&e.to_string()))),
            };
            domains.push(raster.extent);
        }
        let (w, h) = match raster.size() {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        let owner = std::sync::Arc::new(raster.owner());
        for (step, domain) in steps.iter_mut().zip(domains) {
            step.owner = Some(owner.clone());
            step.density = owner.pixel_scale;
            step.source_domain = Some((domain, raster.extent));
            if let Some(spatial) = &mut step.spatial {
                let def = versions::main_definition(&step.definition).unwrap();
                if let Some(sampling) = def.metadata.get("sampling") {
                    let radius = step
                        .params
                        .iter()
                        .find(|p| p.key == sampling["radius"].as_str().unwrap())
                        .map_or(0., |p| match p.value {
                            plan::Binding::Float(v) => v,
                            _ => 0.,
                        });
                    spatial.lod = pm_fx_defs::spatial::sample_lod(
                        radius,
                        sampling["support"].as_f64().unwrap(),
                        sampling["maxRadius"].as_f64().unwrap(),
                        owner.pixel_scale,
                        w,
                        h,
                    )
                    .unwrap();
                } else {
                    spatial.lod = w.max(h).ilog2();
                }
            }
        }
        let prepared = if steps.is_empty() {
            None
        } else {
            let sources = steps
                .iter()
                .map(|s| self.source_key(DefinitionKind::Effect, &s.definition))
                .collect();
            Some(crate::composite::PreparedEffects {
                padding: crate::composite::Padding::Full,
                backdrop: false,
                passes: exec::chain_passes(exec::Chain {
                    inputs: vec![],
                    layer: crate::js::layer_id(layer),
                    time: self.chain_time(&steps, frame.time),
                    steps,
                    sources,
                    // Source rasters (`effectSpace: source`) are never a
                    // boundary group's chain: not reviewed here.
                    zero_preserving: false,
                }),
            })
        };
        Ok(Ok((prepared, raster)))
    }
    fn prepare_prefix<'d>(
        &self,
        scope: &mut pm_eval::Scope<'_, 'd>,
        layer: &'d pm_model::Node,
        frame: crate::composite::effects::EffectFrame,
        prefix: Option<usize>,
    ) -> pm_eval::JsResult<Result<Option<crate::composite::PreparedEffects>, crate::Feature>> {
        self.prepare_measured(scope, layer, frame, prefix, None)
    }

    fn take_bypassed(&self) -> Vec<crate::LayerFailure> {
        Effects::take_bypassed(self)
    }

    fn bypasses_refusals(&self) -> bool {
        self.bypass_missing
    }

    fn prepare_measured<'d>(
        &self,
        scope: &mut pm_eval::Scope<'_, 'd>,
        layer: &'d pm_model::Node,
        frame: crate::composite::effects::EffectFrame,
        prefix: Option<usize>,
        measure: Option<&mut dyn pm_eval::text_geom::TextMeasure>,
    ) -> pm_eval::JsResult<Result<Option<crate::composite::PreparedEffects>, crate::Feature>> {
        let mut steps = match plan::effect_steps_frame(
            scope,
            self,
            layer,
            frame.time,
            frame.scale,
            prefix,
            None,
            measure,
            frame.owner,
            frame.bounds3d,
        )? {
            Ok(steps) => steps,
            Err(f) => return Ok(Err(f)),
        };
        // A viewer frame at a reduced (or raised) resolution is the full
        // picture resampled: an extension's cells, radii and offsets in
        // pixels keep their composition size. Only final output keeps
        // Electron's output raster.
        if !frame.final_output {
            for step in &mut steps {
                step.composition_space = step.raster_space;
                step.raster_space = false;
            }
        }
        // Skip steps statically proven to execute an early-return identity
        // (`o = texture(u_tex, v_st); return;`) for their evaluated parameters
        // (e.g. `dot-matrix-resolve` at `resolve == 100%`, `blur` at `amount < 0.25`,
        // `progressive-blur` at `mix <= 0`). When every step on a layer is an
        // identity, returning `None` avoids offscreen layer isolation, `EncodeE`,
        // effect shading, and `DecodeE` entirely with bit-identical pixels.
        // Frame evaluation has resolved expressions and keyframes, but text
        // buckets still need the base steps to apply per-character overrides.
        if !pm_eval::text_anim::has_effect_channels(layer) {
            steps.retain(|step| !self.is_identity_step(step));
        }
        if steps.is_empty() {
            return Ok(Ok(None));
        }
        let sources = steps
            .iter()
            .map(|s| self.source_key(DefinitionKind::Effect, &s.definition))
            .collect();
        // Only programs this engine draws itself (not the fallback
        // runner's) are known to keep an all-`+0` input `+0`.
        let zero_preserving = bounds::chain_preserves_zero(&steps, |id| {
            self.get(DefinitionKind::Effect, id)
                .filter(|_| matches!(self.status(DefinitionKind::Effect, id), Some(Status::Ready)))
        });
        Ok(Ok(Some(crate::composite::PreparedEffects {
            padding: plan::region_padding(&steps),
            backdrop: steps.iter().any(|s| s.backdrop),
            passes: exec::chain_passes(exec::Chain {
                inputs: vec![],
                layer: crate::js::layer_id(layer),
                time: self.chain_time(&steps, frame.time),
                steps,
                sources,
                zero_preserving,
            }),
        })))
    }

    fn transition_known(&self, ty: &pm_model::JsString) -> bool {
        plan::transition_known(self, ty)
    }

    fn needs_composition_density<'d>(
        &self,
        scope: &mut pm_eval::Scope<'_, 'd>,
        layer: &'d pm_model::Node,
        time: f64,
        final_output: bool,
    ) -> pm_eval::JsResult<bool> {
        use pm_eval::node;
        let needs = |kind: DefinitionKind, ty: &str| {
            let Some(def) = self.get(kind, ty) else {
                return false;
            };
            // Electron extensions run on the requested output grid in final
            // output, including physical texels. In a viewer frame one that
            // addresses physical texels cannot follow the frame's density,
            // so its level draws at the composition's (Full) and resamples.
            if kind == DefinitionKind::Effect
                && def.origin != pm_protocol::definitions::DefinitionOrigin::BuiltIn
            {
                return !final_output
                    && self
                        .entries
                        .get(&(kind, DefinitionId::from(ty)))
                        .is_some_and(|e| e.physical);
            }
            // Owner-bound main definitions scale their own kernels.
            let owned = kind == DefinitionKind::Effect
                && self.versioned_builtins
                && def.glsl.as_ref().is_some_and(|g| {
                    g.source.contains("u_layerUV") || g.source.contains("u_temporalOwnerUV")
                });
            if owned {
                return false;
            }
            final_output
                || self
                    .entries
                    .get(&(kind, DefinitionId::from(ty)))
                    .is_some_and(|e| e.physical)
        };
        if scope.has_renderable_effects(layer, time)? {
            for fx in node::array_or_empty(node::member(Some(layer), "fx"))? {
                if node::member(Some(fx), "on").is_some_and(|on| !node::truthy(Some(on))) {
                    continue;
                }
                if let Some(ty) = node::string(node::member(Some(fx), "type"))
                    && needs(DefinitionKind::Effect, &ty.to_string_lossy())
                {
                    return Ok(true);
                }
            }
        }
        for key in ["transitionIn", "transitionOut"] {
            if let Some(ty) = node::string(node::member(node::member(Some(layer), key), "type"))
                && needs(DefinitionKind::Transition, &ty.to_string_lossy())
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn layer_definitions(&self) -> Option<&Effects> {
        Some(self)
    }

    fn prepare_transition<'d>(
        &self,
        scope: &mut pm_eval::Scope<'_, 'd>,
        layer: &'d pm_model::Node,
        frame: crate::composite::effects::EffectFrame,
    ) -> pm_eval::JsResult<Result<Option<crate::composite::PreparedTransition>, crate::Feature>>
    {
        let step = match plan::transition_at(scope, self, layer, frame.time)? {
            Ok(Some(step)) => plan::TransitionStep {
                density: [frame.scale.0.abs(), frame.scale.1.abs()],
                ..step
            },
            Ok(None) => return Ok(Ok(None)),
            Err(f) => return Ok(Err(f)),
        };
        let source = self.source_key(DefinitionKind::Transition, &step.definition);
        Ok(Ok(Some(crate::composite::PreparedTransition {
            passes: exec::transition_passes(exec::Transition {
                layer: crate::js::layer_id(layer),
                step,
                time: frame.time,
                source,
            }),
        })))
    }
}

/// Static routing of a layer's effects (`capability`): every effect not
/// marked missing, enabled or not (the enable is animatable).
pub(crate) fn layer_features(effects: &Effects, layer: &pm_model::Node) -> Vec<crate::Feature> {
    use pm_eval::node;
    let mut out = Vec::new();
    for fx in node::array(node::member(Some(layer), "fx")).unwrap_or(&[]) {
        if matches!(
            node::member(Some(fx), "missing").map(pm_model::Node::kind),
            Some(pm_model::NodeKind::Bool(true))
        ) {
            continue;
        }
        // Switched off for good (not animated): it never draws.
        if versions::switched_off(node::member(Some(fx), "on")) {
            continue;
        }
        let ty = node::to_js_string(node::member(Some(fx), "type")).to_string_lossy();
        // The planner's bypass ([`Effects::bypass_missing`]): no provider, so
        // nothing to route; the layer draws without it.
        if effects.bypass_missing && effects.get(DefinitionKind::Effect, &ty).is_none() {
            continue;
        }
        out.extend(definition_feature(effects, DefinitionKind::Effect, &ty));
    }
    out
}

/// Static routing of a layer's transitions (`capability`).
pub(crate) fn transition_features(
    effects: &Effects,
    layer: &pm_model::Node,
) -> Vec<crate::Feature> {
    use pm_eval::node;
    let mut out = Vec::new();
    for key in ["transitionIn", "transitionOut"] {
        let Some(t) = node::member(Some(layer), key).filter(|t| node::truthy(Some(t))) else {
            continue;
        };
        if node::truthy(node::member(Some(t), "missing")) {
            continue;
        }
        let Some(ty) = node::string(node::member(Some(t), "type")) else {
            continue;
        };
        out.extend(definition_feature(
            effects,
            DefinitionKind::Transition,
            &ty.to_string_lossy(),
        ));
    }
    out
}

fn definition_feature(effects: &Effects, kind: DefinitionKind, id: &str) -> Option<crate::Feature> {
    let what = match kind {
        DefinitionKind::Effect => "effect",
        DefinitionKind::Transition => "transition",
        DefinitionKind::Layer => "layer",
    };
    if effects.get(kind, id).is_none() {
        return (!effects.is_missing(kind, id))
            .then(|| crate::Feature::Definition(format!("{what} {id}")));
    }
    matches!(effects.status(kind, id), Some(Status::NeedsFallback(_)))
        .then(|| crate::Feature::ShaderFallback(id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_the_16_effects_and_4_transitions() {
        let set = builtin_definitions();
        let effects = set
            .definitions
            .iter()
            .filter(|d| d.kind == DefinitionKind::Effect)
            .count();
        let transitions = set
            .definitions
            .iter()
            .filter(|d| d.kind == DefinitionKind::Transition)
            .count();
        assert_eq!((effects, transitions), (16, 4));
        for d in &set.definitions {
            pm_protocol::validate::Validate::validate(d)
                .unwrap_or_else(|e| panic!("{}: {e:?}", d.id.as_str()));
        }
    }

    /// Only a step that can read the clock ties its chain to the time, so the
    /// samples of a blurred frame share a still precomp with a blur inside.
    #[test]
    fn a_chain_is_drawn_with_the_time_only_when_a_shader_reads_it() {
        let mut set = builtin_definitions();
        let mut frame = set
            .definitions
            .iter()
            .find(|d| d.id.as_str() == "blur")
            .unwrap()
            .clone();
        frame.id = DefinitionId::from("acme.frame");
        frame.origin = pm_protocol::definitions::DefinitionOrigin::Local;
        let glsl = frame.glsl.as_mut().unwrap();
        glsl.source = "#version 300 es\nprecision highp float;\nuniform float u_frame;\n\
            out vec4 o;\nvoid main(){ o = vec4(fract(u_frame * .1)); }"
            .into();
        set.definitions.push(frame);
        let mut effects = Effects::new("test");
        effects.set_snapshot(&set).unwrap();
        for def in set.definitions.iter().filter(|d| d.kind == DefinitionKind::Effect) {
            let step = plan::effect_step(def, "x", &[]);
            let clock = ["grain", "displace", "acme.frame"].contains(&def.id.as_str());
            let time = effects.chain_time(&[step], 1.5);
            assert_eq!(time, if clock { 1.5 } else { 0. }, "{}", def.id.as_str());
        }
        let mut step = plan::effect_step(
            effects.get(DefinitionKind::Effect, "blur").unwrap(),
            "x",
            &[],
        );
        step.temporal = true;
        assert_eq!(effects.chain_time(&[step.clone()], 1.5), 1.5);
        step.temporal = false;
        step.definition = "acme.unknown".into();
        assert_eq!(effects.chain_time(&[step], 1.5), 1.5);
    }

    /// A build whose compiler died leaves the definition ready, to be built
    /// by the first frame that draws it; a failure of the source is kept.
    #[test]
    fn a_compiler_that_died_is_never_remembered_for_a_definition() {
        let mut effects = Effects::new("test");
        effects.set_snapshot(&builtin_definitions()).unwrap();
        let def = builtin_definitions()
            .definitions
            .into_iter()
            .find(|d| d.kind == DefinitionKind::Effect)
            .unwrap();
        let key = (def.kind, def.id.clone());
        let source = effects.entries[&key].key;
        let built = |result| prewarm::Built {
            key: key.clone(),
            source,
            result,
            us: 0,
        };
        let died = built(Err(Failure::new(
            pm_glsl::FailureStage::CompilerProcess,
            "compiler exited without a complete response",
        )));
        effects.absorb(vec![died]);
        assert!(matches!(
            effects.status(def.kind, def.id.as_str()),
            Some(Status::Ready)
        ));
        let broken = built(Err(Failure::new(
            pm_glsl::FailureStage::NagaValidate,
            "the source does not validate",
        )));
        effects.absorb(vec![broken]);
        assert!(matches!(
            effects.status(def.kind, def.id.as_str()),
            Some(Status::NeedsFallback(_))
        ));
    }

    /// Draws while the compiler keeps dying build once per backoff window
    /// (100 ms, then 200 ms), not once per draw, and a build that works ends
    /// it.
    #[test]
    fn draws_while_the_compiler_dies_build_once_per_backoff_window() {
        retry::advance(std::time::Duration::ZERO);
        use std::time::Duration;
        let gpu = pm_gpu::Gpu::new("build backoff test").unwrap();
        let format = wgpu::TextureFormat::Rgba16Float;
        let mut effects = Effects::new("test");
        effects.set_snapshot(&builtin_definitions()).unwrap();
        let def = builtin_definitions()
            .definitions
            .into_iter()
            .find(|d| d.kind == DefinitionKind::Effect)
            .unwrap();
        effects.fail_builds = Some(Failure::new(
            pm_glsl::FailureStage::CompilerProcess,
            "compiler exited without a complete response",
        ));
        let draw = |effects: &mut Effects, n: usize| {
            for _ in 0..n {
                assert!(
                    effects
                        .program(&gpu.device, def.kind, def.id.as_str(), format)
                        .is_err()
                );
            }
        };
        draw(&mut effects, 30);
        assert_eq!(effects.builds, 1, "one build in the first window");
        retry::advance(Duration::from_millis(120));
        draw(&mut effects, 30);
        assert_eq!(effects.builds, 2);
        retry::advance(Duration::from_millis(120));
        draw(&mut effects, 30);
        assert_eq!(effects.builds, 2, "the second window is 200 ms");
        retry::advance(Duration::from_millis(100));
        draw(&mut effects, 30);
        assert_eq!(effects.builds, 3);
        assert!(matches!(
            effects.status(def.kind, def.id.as_str()),
            Some(Status::Ready)
        ));
        // The compiler is back: the next build after the window works.
        effects.fail_builds = None;
        retry::advance(Duration::from_millis(420));
        effects
            .program(&gpu.device, def.kind, def.id.as_str(), format)
            .unwrap();
        assert_eq!(effects.builds, 4);
    }

    #[test]
    fn every_builtin_translates() {
        let mut effects = Effects::new("test");
        let failures = effects.set_snapshot(&builtin_definitions()).unwrap();
        assert!(failures.is_empty(), "{failures:#?}");
        for d in builtin_definitions().definitions {
            assert!(
                matches!(effects.status(d.kind, d.id.as_str()), Some(Status::Ready)),
                "{}",
                d.id.as_str()
            );
        }
    }

    #[test]
    fn fill_noise_and_grain_v3_translate_to_wgsl() {
        let cat = pm_fx_defs::catalog::main_catalog();
        let main = pm_fx_defs::catalog::main_effects();
        for id in ["fill", "noise", "grain"] {
            let def = cat.current(id).expect(id);
            let version = pm_fx_defs::catalog::effect_version(def.metadata.get("version")).unwrap();
            let shader = main
                .shaders
                .iter()
                .find(|s| s.id == id && s.version == version)
                .expect(id);
            let prepared = pm_glsl::prepare(&shader.source, 0)
                .unwrap_or_else(|e| panic!("{id} v{version} failed GLSL->naga pipeline: {e:?}"));
            let names: Vec<&str> = prepared
                .fragment
                .reflection
                .block
                .as_ref()
                .expect("uniform block")
                .members
                .iter()
                .map(|u| u.name.as_str())
                .collect();
            for p in &def.params {
                let expected = format!("u_{}", p.k);
                assert!(
                    names.contains(&expected.as_str()),
                    "{id} v{version} missing uniform {expected} (found {names:?})"
                );
            }
        }
    }
}
