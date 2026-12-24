//! Ultra-terse, zero-dependency `.pmm` parametric modeling DSL parser & evaluator.
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use crate::boolean::{self, BoolMode};
use crate::csg::Solid;
use crate::edit;
use crate::generate::{self, Profile};
use crate::glb::{GlbChunks, GlbInstance, GlbMesh, GlbOptions, GlbStream, export_glb};
use crate::material::{Material, parse_hex};
use crate::math::{Aabb, PI, Quat, TAU, Transform, V3, facos, fatan2, fceil, fcos, ffloor, fpow, fround, fsin, fsqrt, ftan};
use crate::mesh::{Mesh, Result};
use crate::preview::{PreviewItem, render_preview_png};
use crate::spatial::Surface;

// Keep small perforations round in close-ups. Limit the extra tessellation
// on dense patterns, retaining at least the original 12 sides. Multiples of
// four put vertices at each axis extremum, keeping nominal hole dimensions.
fn pattern_segments(holes: usize) -> usize {
    (4096 / holes.max(1)).clamp(12, 32) / 4 * 4
}

/// Scripts come from agents and extensions, so a component that calls itself,
/// or loops inside loops, must end in an error, not a full stack or a hang.
const MAX_DEPTH: usize = 48;
const MAX_STEPS: usize = 200_000;
/// Instances one placement, and parts one scene, may ask for.
const MAX_PARTS: usize = 8_192;
/// More holes than this cannot fit one part's triangle budget.
const MAX_HOLES: usize = 16_384;

/// How many metres a named unit is.
fn unit(name: &str) -> Option<f64> {
    Some(match name {
        "mm" => 0.001,
        "cm" => 0.01,
        "m" => 1.0,
        "in" => 0.0254,
        _ => return None,
    })
}

/// Tiny flat map (zero BTreeMap monomorphization bloat, faster for <256 items!).
#[derive(Clone)]
struct SmallMap<K, V>(Vec<(K, V)>);
impl<K, V> SmallMap<K, V> {
    fn new() -> Self { Self(Vec::new()) }
    fn get<Q: PartialEq<K> + ?Sized>(&self, k: &Q) -> Option<&V> {
        self.0.iter().find(|(ek, _)| k == ek).map(|(_, v)| v)
    }
    fn insert(&mut self, k: K, v: V) where K: PartialEq {
        if let Some(e) = self.0.iter_mut().find(|(ek, _)| *ek == k) {
            e.1 = v;
        } else {
            self.0.push((k, v));
        }
    }
    fn remove(&mut self, k: &K) where K: PartialEq {
        if let Some(i) = self.0.iter().position(|(ek, _)| ek == k) {
            self.0.swap_remove(i);
        }
    }
}

/// Fast zero-table decimal f64 parser (eliminates ~50 KB of core::num::dec2flt!).
fn parse_f64_fast(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.is_empty() { return None; }
    let mut i = 0;
    let neg = if b[i] == b'-' { i += 1; true } else if b[i] == b'+' { i += 1; false } else { false };
    let mut val = 0.0f64;
    let mut digits = false;
    while i < b.len() && b[i].is_ascii_digit() {
        val = val * 10.0 + (b[i] - b'0') as f64;
        digits = true;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let mut frac = 0.1f64;
        while i < b.len() && b[i].is_ascii_digit() {
            val += (b[i] - b'0') as f64 * frac;
            frac *= 0.1;
            digits = true;
            i += 1;
        }
    }
    if !digits { return None; }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        let eneg = if i < b.len() && b[i] == b'-' { i += 1; true } else if i < b.len() && b[i] == b'+' { i += 1; false } else { false };
        let mut exp = 0i32;
        let mut ed = false;
        while i < b.len() && b[i].is_ascii_digit() {
            exp = exp.saturating_mul(10).saturating_add((b[i] - b'0') as i32);
            ed = true;
            i += 1;
        }
        if !ed { return None; }
        let e = if eneg { -exp } else { exp };
        val *= fpow(10.0, e as f64);
    }
    if i != b.len() { return None; }
    Some(if neg { -val } else { val })
}

// ============================================================================
// Scene Evaluation Output
// ============================================================================

pub struct PartInfo {
    pub id: String,
    pub mesh_idx: usize,
    pub transform: Transform,
    pub world_aabb: Aabb,
    pub triangles: usize,
    pub volume: f64,
    pub genus: usize,
    /// Bodies that do not touch each other.
    pub pieces: usize,
    pub watertight: bool,
    pub material_idx: usize,
}

pub struct BuiltScene {
    pub unit_scale: f64,
    pub materials: Vec<Material>,
    pub meshes: Vec<GlbMesh>,
    pub parts: Vec<PartInfo>,
    pub total_triangles: usize,
    pub total_holes: usize,
    pub all_watertight: bool,
    /// Different meshes among the parts.
    pub mesh_count: usize,
    /// Likely mistakes that still gave a sound model.
    pub warnings: Vec<Fault>,
}

impl BuiltScene {
    pub fn to_glb(&self, compress: bool) -> Vec<u8> {
        let instances: Vec<GlbInstance> = self
            .parts
            .iter()
            .map(|p| GlbInstance {
                name: p.id.clone(),
                mesh_idx: p.mesh_idx,
                transform: p.transform,
            })
            .collect();
        export_glb(
            &self.meshes,
            &instances,
            &self.materials,
            &GlbOptions {
                compress,
                unit_scale: self.unit_scale,
            },
        )
    }

    pub fn preview_png(&self, view: &str, size: usize) -> Result<Vec<u8>> {
        let items: Vec<PreviewItem<'_>> = self
            .parts
            .iter()
            .map(|p| PreviewItem {
                mesh: &self.meshes[p.mesh_idx].baked,
                transform: p.transform,
                material: &self.materials[p.material_idx],
            })
            .collect();
        render_preview_png(&items, view, size)
    }

    pub fn world_bounds(&self) -> Aabb {
        let mut bb = Aabb::EMPTY;
        for p in &self.parts {
            bb = bb.union(p.world_aabb);
        }
        bb
    }

    pub fn to_report_json(&self) -> String {
        use crate::glb::{push_f64, push_usize};
        let mut s = String::with_capacity(512);
        let bb = self.world_bounds();
        let ext = bb.extent() * self.unit_scale * 1000.0; // mm
        s.push_str("{\"parts\":");
        push_usize(&mut s, self.parts.len());
        s.push_str(",\"uniqueMeshes\":");
        push_usize(&mut s, self.mesh_count);
        s.push_str(",\"materials\":");
        push_usize(&mut s, self.materials.len());
        s.push_str(",\"triangles\":");
        push_usize(&mut s, self.total_triangles);
        s.push_str(",\"holes\":");
        push_usize(&mut s, self.total_holes);
        s.push_str(",\"watertight\":");
        s.push_str(if self.all_watertight { "true" } else { "false" });
        s.push_str(",\"sizeMm\":[");
        push_f64(&mut s, ext.x); s.push(',');
        push_f64(&mut s, ext.y); s.push(',');
        push_f64(&mut s, ext.z);
        s.push_str("],\"boundsM\":{\"min\":[");
        let mn = bb.min * self.unit_scale;
        let mx = bb.max * self.unit_scale;
        push_f64(&mut s, mn.x); s.push(','); push_f64(&mut s, mn.y); s.push(','); push_f64(&mut s, mn.z);
        s.push_str("],\"max\":[");
        push_f64(&mut s, mx.x); s.push(','); push_f64(&mut s, mx.y); s.push(','); push_f64(&mut s, mx.z);
        s.push_str("]}}");
        s
    }

    pub fn unit(&self) -> &'static str {
        match self.unit_scale {
            0.001 => " mm",
            0.01 => " cm",
            0.0254 => " in",
            _ => " m",
        }
    }

    /// One line: what was built and how big it is, in the script's units.
    pub fn summary(&self) -> String {
        let mut s = String::with_capacity(96);
        let n = self.parts.len();
        crate::glb::push_usize(&mut s, n);
        s.push_str(if n == 1 { " part, " } else { " parts, " });
        crate::glb::push_usize(&mut s, self.total_triangles);
        s.push_str(" triangles, ");
        let e = self.world_bounds().extent();
        for (i, v) in [e.x, e.y, e.z].into_iter().enumerate() {
            if i > 0 { s.push_str(" x "); }
            push_short(&mut s, v);
        }
        s.push_str(self.unit());
        s
    }

    /// One line per part: name, reach along each axis, volume and through holes.
    /// Copies of one part (`leg_0`, `leg_1`, ..) share a line with their joint reach.
    pub fn part_lines(&self) -> String {
        let mut s = String::with_capacity(64 * self.parts.len());
        // Where the number at the end of a name begins.
        let number = |id: &str| id.rfind('_').map(|i| i + 1).filter(|&i| i < id.len() && id[i..].bytes().all(|c| c.is_ascii_digit()));
        let mut next = 0;
        while let Some(p) = self.parts.get(next) {
            let stem = number(&p.id);
            let copies = 1 + self.parts[next + 1..]
                .iter()
                .take_while(|q| q.mesh_idx == p.mesh_idx && stem.is_some_and(|i| number(&q.id) == stem && q.id[..i] == p.id[..i]))
                .count();
            let mut b = p.world_aabb;
            for q in &self.parts[next + 1..next + copies] {
                b.include(q.world_aabb.min);
                b.include(q.world_aabb.max);
            }
            next += copies;
            match stem {
                Some(i) if copies > 1 => {
                    s.push_str(&p.id[..i - 1]);
                    s.push_str(" *");
                    crate::glb::push_usize(&mut s, copies);
                }
                _ => s.push_str(&p.id),
            }
            // A rounding error is no place to be.
            let least = b.extent().max_elem() * 1e-9;
            let place = |v: f64| if v.abs() < least { 0.0 } else { v };
            for (axis, lo, hi) in [(" x ", b.min.x, b.max.x), (" y ", b.min.y, b.max.y), (" z ", b.min.z, b.max.z)] {
                s.push_str(axis);
                push_short(&mut s, place(lo));
                s.push_str("..");
                push_short(&mut s, place(hi));
            }
            let k = p.transform.scale;
            s.push_str(" vol ");
            push_short(&mut s, p.volume * (k.x * k.y * k.z).abs());
            if copies > 1 {
                s.push_str(" each");
            }
            if p.genus > 0 {
                s.push_str(" holes ");
                crate::glb::push_usize(&mut s, p.genus);
            }
            if p.pieces > 1 {
                s.push_str(" pieces ");
                crate::glb::push_usize(&mut s, p.pieces);
            }
            s.push('\n');
        }
        s
    }
}

/// Four significant digits are plenty for reading.
fn push_short(s: &mut String, v: f64) {
    // The volume of a small part in metres would otherwise read as 0.
    if v.abs() > 1e-30 && v.abs() < 1e-3 {
        let (mut m, mut e) = (v, 0);
        while m.abs() < 0.9995 {
            m *= 10.0;
            e -= 1;
        }
        crate::glb::push_f64(s, fround(m * 1000.0) / 1000.0);
        s.push('e');
        crate::glb::push_i64(s, e);
        return;
    }
    let mut step = 1.0;
    while v.abs() < 1000.0 * step && step > 1e-6 {
        step /= 10.0;
    }
    crate::glb::push_f64(s, fround(v / step) * step);
}

// ============================================================================
// Lexer
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tok<'a> {
    Ident(&'a str),
    Num(f64),
    Hex(&'a str),
    LParen, RParen, LBrack, RBrack, LBrace, RBrace,
    Comma, Colon, Semi, Pipe, At, Eq, Plus, Minus, Star, Slash, Caret, Percent, DotDot, DotDotEq,
    Amp, Tilde, Newline, Eof,
}

/// Split a script into tokens and the byte each one starts at. An error comes
/// with the byte it was found at.
fn lex<'a>(src: &'a str) -> core::result::Result<(Vec<Tok<'a>>, Vec<u32>), Fault> {
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut out = Vec::with_capacity(src.len() / 2 + 16);
    let mut at: Vec<u32> = Vec::with_capacity(src.len() / 2 + 16);
    // Lines go on inside brackets, and when the next one starts with an operator.
    let mut open = 0usize;

    while i < n {
        let c = b[i];
        let from = i;
        if matches!(c, b'|' | b'+' | b'-' | b'&') && out.last() == Some(&Tok::Newline) {
            out.pop();
            at.pop();
        }
        match c {
            b'(' | b'[' => open += 1,
            b')' | b']' => open = open.saturating_sub(1),
            _ => {}
        }
        let had = out.len();
        match c {
            b' ' | b'\t' | b'\r' => { i += 1; }
            b'\n' => {
                if open == 0 && out.last().is_some_and(|t| !matches!(t, Tok::Newline | Tok::Semi | Tok::LBrace)) {
                    out.push(Tok::Newline);
                }
                i += 1;
            }
            b'/' if i + 1 < n && b[i + 1] == b'/' => {
                i += 2;
                while i < n && b[i] != b'\n' { i += 1; }
            }
            b'#' => {
                let start = i + 1;
                let mut end = start;
                while end < n && b[end].is_ascii_hexdigit() {
                    end += 1;
                }
                let hlen = end - start;
                let boundary = end == n || !(b[end].is_ascii_alphanumeric() || b[end] == b'_');
                if (hlen == 6 || hlen == 3) && boundary {
                    out.push(Tok::Hex(&src[start..end]));
                    i = end;
                } else {
                    while i < n && b[i] != b'\n' { i += 1; }
                }
            }
            b'(' => { out.push(Tok::LParen); i += 1; }
            b')' => { out.push(Tok::RParen); i += 1; }
            b'[' => { out.push(Tok::LBrack); i += 1; }
            b']' => { out.push(Tok::RBrack); i += 1; }
            b'{' => { out.push(Tok::LBrace); i += 1; }
            b'}' => { out.push(Tok::RBrace); i += 1; }
            b',' => { out.push(Tok::Comma); i += 1; }
            b':' => { out.push(Tok::Colon); i += 1; }
            b';' => { out.push(Tok::Semi); i += 1; }
            b'|' => { out.push(Tok::Pipe); i += 1; }
            b'@' => { out.push(Tok::At); i += 1; }
            b'=' => { out.push(Tok::Eq); i += 1; }
            b'+' => { out.push(Tok::Plus); i += 1; }
            b'-' => { out.push(Tok::Minus); i += 1; }
            b'*' => { out.push(Tok::Star); i += 1; }
            b'/' => { out.push(Tok::Slash); i += 1; }
            b'^' => { out.push(Tok::Caret); i += 1; }
            b'%' => { out.push(Tok::Percent); i += 1; }
            b'&' => { out.push(Tok::Amp); i += 1; }
            b'~' => { out.push(Tok::Tilde); i += 1; }
            b'.' if i + 1 < n && b[i + 1] == b'.' => {
                if i + 2 < n && b[i + 2] == b'=' {
                    out.push(Tok::DotDotEq);
                    i += 3;
                } else {
                    out.push(Tok::DotDot);
                    i += 2;
                }
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                while i < n && b[i].is_ascii_digit() { i += 1; }
                if i < n && b[i] == b'.' && !(i + 1 < n && b[i + 1] == b'.') {
                    i += 1;
                    while i < n && b[i].is_ascii_digit() { i += 1; }
                }
                if i < n && (b[i] == b'e' || b[i] == b'E') {
                    let save = i;
                    i += 1;
                    if i < n && (b[i] == b'+' || b[i] == b'-') { i += 1; }
                    if i < n && b[i].is_ascii_digit() {
                        while i < n && b[i].is_ascii_digit() { i += 1; }
                    } else {
                        i = save;
                    }
                }
                let s = &src[start..i];
                let v: f64 = parse_f64_fast(s).ok_or(Fault { msg: "invalid number", at: start })?;
                out.push(Tok::Num(v));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                out.push(Tok::Ident(&src[start..i]));
            }
            _ => return Err(Fault { msg: "unexpected character", at: i }),
        }
        if out.len() > had {
            at.push(from as u32);
        }
    }
    out.push(Tok::Eof);
    at.push(n as u32);
    Ok((out, at))
}

/// What went wrong in a script, and the byte where it did.
pub struct Fault {
    pub msg: &'static str,
    pub at: usize,
}

impl Fault {
    /// `line:column: message near `text`, with a hint when there is one.
    pub fn describe(&self, src: &str) -> String {
        let at = self.at.min(src.len());
        let head = &src.as_bytes()[..at];
        let line = head.iter().filter(|&&b| b == b'\n').count() + 1;
        let start = head.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let mut s = String::new();
        crate::glb::push_usize(&mut s, line);
        s.push(':');
        crate::glb::push_usize(&mut s, at - start + 1);
        s.push_str(": ");
        s.push_str(self.msg);
        let rest: String = src.get(at..).unwrap_or("").chars().take_while(|&c| c != '\n').take(24).collect();
        s.push_str(if rest.is_empty() { " at the end of the line" } else { " near `" });
        if !rest.is_empty() {
            s.push_str(&rest);
            s.push('`');
        }
        s
    }
}

// ============================================================================
// AST / Runtime Evaluation
// ============================================================================

#[derive(Clone)]
struct DefDecl<'a> {
    params: Vec<(&'a str, Option<f64>)>,
    body_start: usize,
    body_end: usize,
    is_block: bool,
    /// The body is an outline: a list of points or one of the outline shapes.
    outline: bool,
    /// The body is a number, not a solid.
    number: bool,
    /// A named solid, already built.
    solid: Option<Shape>,
}

/// One solid while a statement is being worked out.
#[derive(Clone)]
struct Shape {
    mesh: Mesh,
    smooth: f64,
    holes: usize,
    mat: Option<usize>,
}

/// A solid in the middle of a run of modifiers. Cuts in a row share one `Solid`.
enum Body {
    Mesh(Mesh),
    Solid(Solid),
}

impl Body {
    fn mesh(self) -> Result<Mesh> {
        match self {
            Body::Mesh(m) => Ok(m),
            Body::Solid(s) => s.finish(),
        }
    }
    fn solid(self) -> Solid {
        match self {
            Body::Mesh(m) => Solid::new(m),
            Body::Solid(s) => s,
        }
    }
    fn bounds(&self) -> Aabb {
        match self {
            Body::Mesh(m) => m.bounds(),
            Body::Solid(s) => s.mesh.bounds(),
        }
    }
}

#[derive(Clone)]
struct CachedMesh {
    mesh_idx: usize,
    local_aabb: Aabb,
    triangles: usize,
    volume: f64,
    genus: usize,
    pieces: usize,
}

struct Eval<'a> {
    toks: &'a [Tok<'a>],
    pos: usize,
    vars: SmallMap<&'a str, f64>,
    defs: SmallMap<&'a str, DefDecl<'a>>,
    materials: Vec<Material>,
    mat_map: SmallMap<&'a str, usize>,
    meshes: Vec<GlbMesh>,
    glb_stream: Option<GlbStream>,
    keep_meshes: bool,
    mesh_count: usize,
    mesh_cache: SmallMap<u64, CachedMesh>,
    parts: Vec<PartInfo>,
    part_bounds: SmallMap<String, Aabb>,
    unit_scale: f64,
    total_triangles: usize,
    total_holes: usize,
    auto_id: usize,
    full_self_check: bool,
    col_cursor: Option<f64>,
    depth: usize,
    steps: usize,
    /// Sides of round shapes, when the script sets it.
    seg: Option<usize>,
    /// Length that passes right through the solid being cut, or 0.
    through: f64,
    /// Axes the surrounding placement mirrors, as bits x, y, z.
    flip: u8,
    /// Set while a component is used as one solid instead of as parts.
    collect: Option<Vec<Shape>>,
    /// Start of the operation that failed.
    blame: Option<usize>,
    /// Places in the script with a likely mistake.
    warnings: Vec<(usize, &'static str)>,
}

impl<'a> Eval<'a> {
    fn new(toks: &'a [Tok<'a>], full_self_check: bool) -> Self {
        let mut mat_map = SmallMap::new();
        let default_mat = Material::preset("default");
        mat_map.insert("default", 0);
        Self {
            toks,
            pos: 0,
            vars: SmallMap::new(),
            defs: SmallMap::new(),
            materials: vec![default_mat],
            mat_map,
            meshes: Vec::new(),
            glb_stream: None,
            keep_meshes: true,
            mesh_count: 0,
            mesh_cache: SmallMap::new(),
            parts: Vec::new(),
            part_bounds: SmallMap::new(),
            unit_scale: 1.0,
            total_triangles: 0,
            total_holes: 0,
            auto_id: 0,
            full_self_check,
            col_cursor: None,
            depth: 0,
            steps: 0,
            seg: None,
            through: 0.0,
            flip: 0,
            collect: None,
            blame: None,
            warnings: Vec::new(),
        }
    }

    /// Run one nested construct, bounded so nesting cannot exhaust the stack.
    #[inline(always)]
    fn nested<T>(&mut self, run: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth == MAX_DEPTH {
            return Err("script nests too deeply (does a def call itself?)");
        }
        self.depth += 1;
        let out = run(self);
        self.depth -= 1;
        out
    }

    fn step(&mut self) -> Result<()> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err("script runs too many statements");
        }
        Ok(())
    }

    #[inline(always)]
    fn peek(&self) -> Tok<'a> {
        self.toks[self.pos]
    }
    #[inline(always)]
    fn peek_at(&self, delta: usize) -> Tok<'a> {
        self.toks.get(self.pos + delta).copied().unwrap_or(Tok::Eof)
    }
    #[inline(always)]
    fn bump(&mut self) -> Tok<'a> {
        let t = self.toks[self.pos];
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn skip_seps(&mut self) {
        while matches!(self.peek(), Tok::Newline | Tok::Semi) {
            self.bump();
        }
    }
    #[inline(never)]
    fn expect(&mut self, expected: Tok<'a>) -> Result<()> {
        if self.peek() == expected {
            self.bump();
            Ok(())
        } else {
            Err(match expected {
                Tok::RParen => "expected ) or ,",
                Tok::LParen => "expected (",
                Tok::Comma => "expected ,",
                _ => "unexpected token",
            })
        }
    }
    #[inline(never)]
    fn expect_ident(&mut self) -> Result<&'a str> {
        match self.bump() {
            Tok::Ident(s) => Ok(s),
            _ => Err("expected identifier"),
        }
    }
    /// Parse 1..=8 comma-separated numbers up to `)` and consume `)`. Massive code-size win!
    #[inline(never)]
    fn parse_nums_rparen(&mut self, out: &mut [f64; 8]) -> Result<usize> {
        let mut n = 0usize;
        while self.peek() != Tok::RParen && self.peek() != Tok::Eof {
            if n < 8 {
                out[n] = self.parse_num_expr()?;
                n += 1;
            } else {
                let _ = self.parse_num_expr()?;
            }
            if self.peek() == Tok::Comma { self.bump(); }
        }
        // Nothing of an earlier list may show through.
        out[n..].fill(0.0);
        self.expect(Tok::RParen)?;
        Ok(n)
    }

    fn get_or_add_material(&mut self, name: &'a str) -> usize {
        if let Some(&idx) = self.mat_map.get(&name) {
            return idx;
        }
        let idx = self.materials.len();
        if Material::known(name).is_none() {
            self.warn(self.pos - 1, "no material of this name, so it stays plain");
        }
        self.materials.push(Material::preset(name));
        self.mat_map.insert(name, idx);
        idx
    }

    fn run_block(&mut self, end_pos: usize, parent_tf: Transform, parent_mat: Option<usize>, prefix: &str) -> Result<()> {
        while self.pos < end_pos {
            self.skip_seps();
            if self.pos >= end_pos || matches!(self.peek(), Tok::Eof | Tok::RBrace) {
                break;
            }
            self.step()?;
            self.nested(|ev| ev.exec_stmt(parent_tf, parent_mat, prefix))?;
            while matches!(self.peek(), Tok::Newline | Tok::Semi) && self.pos < end_pos {
                self.bump();
            }
        }
        Ok(())
    }

    fn is_unit_line(&self, name: &str) -> bool {
        let end = |t| matches!(t, Tok::Newline | Tok::Semi | Tok::Eof);
        let next = self.peek_at(1);
        (end(next) || (matches!(next, Tok::Num(_)) && end(self.peek_at(2))))
            && self.defs.get(&name).is_none() && self.vars.get(&name).is_none()
    }

    fn exec_stmt(&mut self, parent_tf: Transform, parent_mat: Option<usize>, prefix: &str) -> Result<()> {
        // 1. Keywords: units, mat/M, def, for, col/stack
        if let Tok::Ident(kw) = self.peek() {
            match kw {
                "units" | "u" => {
                    self.bump();
                    let u = self.expect_ident()?;
                    self.unit_scale = unit(u).ok_or("unknown units (use mm, cm, m, in)")?;
                    return Ok(());
                }
                // `cm` or `cm 48` on a line of its own: units and roundness.
                "mm" | "cm" | "m" | "in" if self.is_unit_line(kw) => {
                    self.bump();
                    self.unit_scale = unit(kw).unwrap_or(1.0);
                    if let Tok::Num(n) = self.peek() {
                        self.bump();
                        self.seg = Some((fround(n) as usize).clamp(3, 512));
                    }
                    return Ok(());
                }
                "seg" if self.peek_at(1) != Tok::Eq => {
                    self.bump();
                    self.seg = Some((fround(self.parse_num_expr()?) as usize).clamp(3, 512));
                    return Ok(());
                }
                "mat" | "M" => {
                    self.bump();
                    if self.peek() == Tok::LBrace {
                        self.bump();
                        loop {
                            self.skip_seps();
                            if matches!(self.peek(), Tok::RBrace | Tok::Eof) { break; }
                            self.parse_mat()?;
                            self.skip_seps();
                        }
                        self.expect(Tok::RBrace)?;
                    } else {
                        self.parse_mat()?;
                    }
                    return Ok(());
                }
                "def" | "D" => {
                    self.bump();
                    self.parse_def()?;
                    return Ok(());
                }
                "for" => {
                    self.bump();
                    self.exec_for(parent_tf, parent_mat, prefix)?;
                    return Ok(());
                }
                "col" | "stack" | "grp" => {
                    let is_col = kw != "grp";
                    self.bump();
                    let mods = self.parse_placement_suffixes()?;
                    self.expect(Tok::LBrace)?;
                    let body_start = self.pos;
                    let mut depth = 1usize;
                    while depth > 0 && self.peek() != Tok::Eof {
                        match self.bump() {
                            Tok::LBrace => depth += 1,
                            Tok::RBrace => depth -= 1,
                            _ => {}
                        }
                    }
                    let body_end = self.pos - 1;
                    let after = self.pos;
                    let inst_tfs = self.expand_instance_transforms(&mods, Aabb::EMPTY)?;
                    let saved_cursor = self.col_cursor;
                    let flip = self.flip;
                    for (ii, &(ltf, own)) in inst_tfs.iter().enumerate() {
                        let ctf = parent_tf.compose(mirrored(ltf, flip));
                        self.flip = flip ^ own;
                        self.col_cursor = if is_col { Some(0.0) } else { None };
                        self.pos = body_start;
                        let pfx = if inst_tfs.len() == 1 {
                            String::from(prefix)
                        } else {
                            let mut s = String::from(prefix);
                            if !s.is_empty() { s.push('_'); }
                            crate::glb::push_usize(&mut s, ii);
                            s
                        };
                        self.run_block(body_end, ctf, mods.mat_idx.or(parent_mat), &pfx)?;
                    }
                    self.flip = flip;
                    self.col_cursor = saved_cursor;
                    self.pos = after;
                    return Ok(());
                }
                _ => {}
            }
            // 2. Variable assignment: `ident = expr`
            if self.peek_at(1) == Tok::Eq {
                let name = self.expect_ident()?;
                self.bump(); // '='
                if self.solid_at(self.pos) {
                    return self.name_solid(name);
                }
                if self.peek() == Tok::LBrack || matches!(self.peek(), Tok::Ident(f) if is_outline(f) || self.is_outline_def(f)) {
                    self.pos -= 1;
                    return self.finish_def(name, Vec::new());
                }
                let val = self.parse_num_expr()?;
                self.vars.insert(name, val);
                return Ok(());
            }
        }

        // 3. Optional part ID prefix: `id: ...`
        let explicit_id = if matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == Tok::Colon {
            let id = self.expect_ident()?;
            self.bump(); // ':'
            Some(id)
        } else {
            None
        };

        // 4. Component (`def`) invocation?
        if let Tok::Ident(name) = self.peek() {
            if let Some(decl) = self.defs.get(&name).filter(|d| d.solid.is_none()).cloned().filter(|_| !self.used_as_solid()) {
                self.bump();
                let args = if self.peek() == Tok::LParen {
                    self.parse_call_num_args()?
                } else {
                    Vec::new()
                };
                let mods = self.parse_placement_suffixes()?;
                let base_id = match explicit_id {
                    Some(s) => String::from(s),
                    None => {
                        self.auto_id += 1;
                        let mut s = String::from(name);
                        s.push('_');
                        crate::glb::push_usize(&mut s, self.auto_id);
                        s
                    }
                };
                let full_prefix = if prefix.is_empty() { base_id } else {
                    let mut s = String::from(prefix);
                    s.push('_');
                    s.push_str(&base_id);
                    s
                };
                let inst_tfs = self.expand_instance_transforms(&mods, Aabb::EMPTY)?;
                let saved_vars = self.vars.clone();
                let saved_pos = self.pos;
                let flip = self.flip;
                for (ii, &(local_tf, own)) in inst_tfs.iter().enumerate() {
                    let comp_tf = parent_tf.compose(mirrored(local_tf, flip));
                    self.flip = flip ^ own;
                    let pfx = if inst_tfs.len() == 1 {
                        full_prefix.clone()
                    } else {
                        let mut s = full_prefix.clone();
                        s.push('_');
                        crate::glb::push_usize(&mut s, ii);
                        s
                    };
                    self.vars = saved_vars.clone();
                    for (pi, &(pname, pdef)) in decl.params.iter().enumerate() {
                        let v = args
                            .get(pi)
                            .copied()
                            .or(pdef)
                            .ok_or("missing def argument")?;
                        self.vars.insert(pname, v);
                    }
                    self.pos = decl.body_start;
                    let eff_mat = mods.mat_idx.or(parent_mat);
                    if decl.is_block {
                        self.run_block(decl.body_end, comp_tf, eff_mat, &pfx)?;
                    } else {
                        self.step()?;
                        self.exec_solid_stmt(Some(pfx), comp_tf, eff_mat)?;
                    }
                }
                self.flip = flip;
                self.vars = saved_vars;
                self.pos = saved_pos;
                return Ok(());
            }
        }

        // 5. Solid shape expression statement
        let id = explicit_id.map(|s| {
            if prefix.is_empty() { String::from(s) } else {
                let mut out = String::from(prefix);
                out.push('_');
                out.push_str(s);
                out
            }
        });
        self.exec_solid_stmt(id, parent_tf, parent_mat)
    }

    fn parse_mat(&mut self) -> Result<()> {
        let name = self.expect_ident()?;
        let mut m = Material::preset(name);
        m.name = String::from(name);
        let mut pos_arg = 0usize;
        while !matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Eof | Tok::RBrace) {
            match self.peek() {
                Tok::Hex(h) => {
                    self.bump();
                    if let Some(rgb) = parse_hex(h) {
                        m.preview_rgb = rgb;
                        m.base_color = [
                            crate::material::srgb_to_linear(rgb[0]),
                            crate::material::srgb_to_linear(rgb[1]),
                            crate::material::srgb_to_linear(rgb[2]),
                            1.0,
                        ];
                    }
                }
                Tok::Num(_) | Tok::Minus => {
                    let val = self.parse_num_expr()?;
                    match pos_arg {
                        0 => m.metallic = val as f32,
                        1 => m.roughness = val as f32,
                        2 => m.clearcoat = val as f32,
                        3 => m.transmission = val as f32,
                        4 => m.ior = val as f32,
                        _ => {}
                    }
                    pos_arg += 1;
                }
                Tok::Ident(k) => {
                    self.bump();
                    // `M red paint` starts from another material.
                    if let Some(p) = Material::known(k).filter(|_| self.peek() != Tok::Eq) {
                        m = Material { name: m.name, ..p };
                        continue;
                    }
                    if k == "em" {
                        if let Tok::Hex(h) = self.peek() {
                            self.bump();
                            if let Some(rgb) = parse_hex(h) {
                                m.emissive = [
                                    crate::material::srgb_to_linear(rgb[0]),
                                    crate::material::srgb_to_linear(rgb[1]),
                                    crate::material::srgb_to_linear(rgb[2]),
                                ];
                            }
                        }
                        continue;
                    }
                    let (key, val) = if self.peek() == Tok::Eq {
                        self.bump();
                        (k, self.parse_num_expr()?)
                    } else if let Some((kp, vp)) = split_inline_mat_kv(k) {
                        (kp, vp)
                    } else {
                        (k, self.parse_num_expr()?)
                    };
                    match key {
                        "m" | "met" | "metallic" => m.metallic = val as f32,
                        "r" | "rough" | "roughness" => m.roughness = val as f32,
                        "cc" | "coat" | "clearcoat" => m.clearcoat = val as f32,
                        "ccr" | "coat_rough" => m.clearcoat_roughness = val as f32,
                        "tr" | "trans" | "transmission" => m.transmission = val as f32,
                        "ior" => m.ior = val as f32,
                        "a" | "alpha" => m.base_color[3] = val as f32,
                        _ => return Err("unknown material attribute"),
                    }
                }
                _ => return Err("unexpected token in mat"),
            }
        }
        if let Some(&idx) = self.mat_map.get(&name) {
            self.materials[idx] = m;
        } else {
            let idx = self.materials.len();
            self.materials.push(m);
            self.mat_map.insert(name, idx);
        }
        Ok(())
    }

    fn parse_def(&mut self) -> Result<()> {
        let name = self.expect_ident()?;
        let mut params = Vec::new();
        if self.peek() == Tok::LParen {
            self.bump();
            while self.peek() != Tok::RParen && self.peek() != Tok::Eof {
                let pn = self.expect_ident()?;
                let default = if self.peek() == Tok::Eq {
                    self.bump();
                    Some(self.parse_num_expr()?)
                } else {
                    None
                };
                params.push((pn, default));
                if self.peek() == Tok::Comma { self.bump(); }
            }
            self.expect(Tok::RParen)?;
        }
        self.finish_def(name, params)
    }

    fn finish_def(&mut self, name: &'a str, params: Vec<(&'a str, Option<f64>)>) -> Result<()> {
        if self.peek() == Tok::LBrace {
            self.bump();
            let body_start = self.pos;
            let mut depth = 1usize;
            while depth > 0 && self.peek() != Tok::Eof {
                match self.bump() {
                    Tok::LBrace => depth += 1,
                    Tok::RBrace => depth -= 1,
                    _ => {}
                }
            }
            let body_end = self.pos - 1;
            self.defs.insert(name, DefDecl { params, body_start, body_end, is_block: true, outline: false, number: false, solid: None });
            Ok(())
        } else if self.peek() == Tok::Eq {
            self.bump();
            let body_start = self.pos;
            while !matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Eof | Tok::RBrace) {
                self.bump();
            }
            let body_end = self.pos;
            let outline = match self.toks.get(body_start) {
                Some(Tok::LBrack) => true,
                Some(Tok::Ident(f)) => is_outline(f) || self.is_outline_def(f),
                _ => false,
            };
            let number = !outline && !self.solid_at(body_start) && self.toks.get(body_start) != Some(&Tok::Ident(name));
            self.defs.insert(name, DefDecl { params, body_start, body_end, is_block: false, outline, number, solid: None });
            Ok(())
        } else {
            Err("expected '{' or '=' after def signature")
        }
    }

    fn exec_for(&mut self, parent_tf: Transform, parent_mat: Option<usize>, prefix: &str) -> Result<()> {
        let var = self.expect_ident()?;
        let (start, step, count) = self.parse_range()?;
        self.expect(Tok::LBrace)?;
        let body_start = self.pos;
        let mut depth = 1usize;
        while depth > 0 && self.peek() != Tok::Eof {
            match self.bump() {
                Tok::LBrace => depth += 1,
                Tok::RBrace => depth -= 1,
                _ => {}
            }
        }
        let body_end = self.pos - 1;
        let after_loop = self.pos;

        let prev_val = self.vars.get(&var).copied();
        for k in 0..count {
            self.step()?;
            self.vars.insert(var, start + step * k as f64);
            self.pos = body_start;
            let mut pfx = String::from(prefix);
            if !pfx.is_empty() { pfx.push('_'); }
            pfx.push_str(var);
            crate::glb::push_i64(&mut pfx, if step == 1.0 { start as i64 } else { 0 } + k as i64);
            self.run_block(body_end, parent_tf, parent_mat, &pfx)?;
        }
        if let Some(v) = prev_val {
            self.vars.insert(var, v);
        } else {
            self.vars.remove(&var);
        }
        self.pos = after_loop;
        Ok(())
    }

    /// Whether a solid (rather than a number) starts at token `i`.
    fn solid_at(&self, mut i: usize) -> bool {
        while self.toks.get(i) == Some(&Tok::LParen) {
            i += 1;
        }
        let Some(&Tok::Ident(name)) = self.toks.get(i) else { return false };
        let call = self.toks.get(i + 1) == Some(&Tok::LParen);
        (call && is_shape(name)) || (self.defs.get(&name).is_some_and(|d| !d.number && !d.outline) && (call || self.vars.get(&name).is_none()))
    }

    /// Whether a number comes next, rather than a placement or an operator.
    fn at_number(&self) -> bool {
        match self.peek() {
            Tok::Num(_) => true,
            Tok::LParen => !self.solid_at(self.pos),
            Tok::Minus | Tok::Plus => !self.solid_at(self.pos + 1),
            Tok::Ident(name) if self.peek_at(1) == Tok::LParen => {
                matches!(name, "sin" | "cos" | "tan" | "sinr" | "cosr" | "sqrt" | "abs" | "min" | "max" | "floor" | "ceil" | "round" | "atan2" | "acos" | "spow")
                    || self.defs.get(&name).is_some_and(|d| d.number)
            }
            Tok::Ident(name) => matches!(name, "pi" | "PI" | "tau" | "TAU") || self.vars.get(&name).is_some(),
            _ => false,
        }
    }

    /// Whether the next token joins or cuts another solid.
    fn at_operator(&self) -> bool {
        matches!(self.peek(), Tok::Plus | Tok::Minus | Tok::Amp) && self.solid_at(self.pos + 1)
    }

    /// Whether the component named next is combined with another solid or
    /// modified, instead of being placed as it is.
    fn used_as_solid(&self) -> bool {
        let mut depth = 0usize;
        let mut i = self.pos + 1;
        while let Some(&t) = self.toks.get(i) {
            match t {
                Tok::LParen | Tok::LBrack => depth += 1,
                Tok::RParen | Tok::RBrack if depth == 0 => return false,
                Tok::RParen | Tok::RBrack => depth -= 1,
                Tok::Newline | Tok::Semi | Tok::RBrace | Tok::Eof => return false,
                Tok::Pipe if depth == 0 => return true,
                Tok::Plus | Tok::Minus | Tok::Amp if depth == 0 && self.solid_at(i + 1) => return true,
                Tok::Ident(op) if depth == 0 && is_modifier(op) => return true,
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// `name = solid`: build it once and keep it for later statements.
    fn name_solid(&mut self, name: &'a str) -> Result<()> {
        let from = self.pos;
        let solid = match self.nested(Self::solid_expr) {
            Ok(s) => Some(s),
            // A cutter without a length gets one where it is used.
            Err(NO_LENGTH) => None,
            Err(e) => return Err(e),
        };
        if solid.is_none() {
            self.pos = from;
            while !matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::RBrace | Tok::Eof) {
                self.bump();
            }
        }
        self.vars.remove(&name);
        self.defs.insert(name, DefDecl { params: Vec::new(), body_start: from, body_end: self.pos, is_block: false, outline: false, number: false, solid });
        Ok(())
    }

    fn is_outline_def(&self, name: &str) -> bool {
        self.defs.get(&name).is_some_and(|d| d.outline)
    }

    /// `def f(x) = number` used in an expression.
    fn call_number(&mut self, name: &'a str) -> Result<f64> {
        self.call_inline(name, &mut |ev| ev.parse_num_expr())
    }

    /// Read the body of a one-line def with its arguments filled in.
    fn call_inline<T>(&mut self, name: &'a str, read: &mut dyn FnMut(&mut Self) -> Result<T>) -> Result<T> {
        self.step()?;
        let args = if self.peek() == Tok::LParen { self.parse_call_num_args()? } else { Vec::new() };
        let decl = self.defs.get(&name).cloned().ok_or("unknown function")?;
        let (after, vars) = (self.pos, self.vars.clone());
        for (i, &(name, default)) in decl.params.iter().enumerate() {
            let v = args.get(i).copied().or(default).ok_or("missing def argument")?;
            self.vars.insert(name, v);
        }
        self.pos = decl.body_start;
        let v = read(self)?;
        self.vars = vars;
        self.pos = after;
        Ok(v)
    }

    /// A component used as one solid.
    fn def_shape(&mut self, name: &'a str) -> Result<Shape> {
        let decl = self.defs.get(&name).cloned().ok_or("unknown shape")?;
        self.bump();
        let args = if self.peek() == Tok::LParen { self.parse_call_num_args()? } else { Vec::new() };
        if let Some(s) = decl.solid {
            return Ok(s);
        }
        let after = self.pos;
        let vars = self.vars.clone();
        for (i, &(name, default)) in decl.params.iter().enumerate() {
            let v = args.get(i).copied().or(default).ok_or("missing def argument")?;
            self.vars.insert(name, v);
        }
        self.pos = decl.body_start;
        self.step()?;
        let shape = if decl.is_block {
            let (outer, flip, cursor) = (self.collect.replace(Vec::new()), self.flip, self.col_cursor.take());
            self.flip = 0;
            self.nested(|ev| ev.run_block(decl.body_end, Transform::default(), None, ""))?;
            self.flip = flip;
            self.col_cursor = cursor;
            let parts = core::mem::replace(&mut self.collect, outer).unwrap_or_default();
            let mut parts = parts.into_iter();
            let mut first = parts.next().ok_or("the component makes no solid")?;
            let mut body = Solid::new(first.mesh);
            for p in parts {
                body.apply(&p.mesh, BoolMode::Union)?;
                first.holes += p.holes;
                first.mat = first.mat.or(p.mat);
            }
            first.mesh = body.finish()?;
            first
        } else {
            self.nested(Self::solid_expr)?
        };
        self.vars = vars;
        self.pos = after;
        Ok(shape)
    }

    /// One shape with its modifiers; placements are added to `m`.
    fn term(&mut self, m: &mut PlacementMods) -> Result<Shape> {
        let mut shape = match self.peek() {
            Tok::LParen => {
                self.bump();
                let s = self.nested(Self::solid_expr)?;
                self.expect(Tok::RParen)?;
                s
            }
            Tok::Ident(name) if self.defs.get(&name).is_some() => self.def_shape(name)?,
            _ => {
                let from = self.pos;
                let (mesh, smooth, holes) = self.parse_shape_expr().map_err(|e| self.blame(from, e))?;
                Shape { mesh, smooth, holes, mat: None }
            }
        };
        let mut body = Body::Mesh(core::mem::take(&mut shape.mesh));
        loop {
            let from = self.pos;
            let piped = self.peek() == Tok::Pipe;
            if piped {
                self.bump();
            }
            match self.peek() {
                Tok::Ident(op) if piped || is_modifier(op) => {
                    self.bump();
                    body = self.modify(op, body, &mut shape.smooth).map_err(|e| self.blame(from, e))?;
                }
                _ if piped => return Err("expected a modifier after '|'"),
                _ => {
                    self.parse_placements(m)?;
                    if self.pos == from {
                        break;
                    }
                }
            }
        }
        shape.mesh = body.mesh()?;
        Ok(shape)
    }

    /// Solids joined with `+`, cut with `-` or intersected with `&`, as one.
    fn solid_expr(&mut self) -> Result<Shape> {
        let mut m = PlacementMods::default();
        let first = self.term(&mut m)?;
        self.combine_rest(first, m)
    }

    fn combine_rest(&mut self, mut first: Shape, m: PlacementMods) -> Result<Shape> {
        first.mat = m.mat_idx.or(first.mat);
        first.smooth = m.smooth_deg.unwrap_or(first.smooth);
        let mut copies = self.copies(core::mem::take(&mut first.mesh), &m)?.into_iter();
        let mut chain = Chain::new(copies.next().ok_or("nothing to place")?);
        for c in copies {
            chain.add(c, BoolMode::Union, self.pos).map_err(|(_, e)| e)?;
        }
        while self.at_operator() {
            let mode = match self.bump() {
                Tok::Plus => BoolMode::Union,
                Tok::Minus => BoolMode::Cut,
                _ => BoolMode::Intersect,
            };
            let from = self.pos - 1;
            let outer = self.through;
            if mode != BoolMode::Union {
                self.through = through(chain.bounds());
            }
            let mut tm = PlacementMods::default();
            let tool = self.term(&mut tm)?;
            self.through = outer;
            first.mat = tm.mat_idx.or(first.mat).or(tool.mat);
            first.holes += tool.holes;
            let copies = self.copies(tool.mesh, &tm)?;
            let done = if mode == BoolMode::Intersect {
                chain.flush().and_then(|()| apply_all(chain.solid(), copies, mode).map(|_| ()).map_err(|e| (from, e)))
            } else {
                copies.into_iter().try_for_each(|c| chain.add(c, mode, from))
            };
            done.map_err(|(from, e)| self.blame(from, e))?;
        }
        chain.flush().map_err(|(from, e)| self.blame(from, e))?;
        for &from in &chain.missed {
            self.warn(from, MISSED);
        }
        first.mesh = chain.body.mesh()?;
        Ok(first)
    }

    fn warn(&mut self, at: usize, what: &'static str) {
        if self.warnings.len() < 8 && !self.warnings.contains(&(at, what)) {
            self.warnings.push((at, what));
        }
    }

    /// Point an error at the operation that starts at `from` when its arguments
    /// were read without trouble.
    fn blame(&mut self, from: usize, e: &'static str) -> &'static str {
        if self.blame.is_none() && (e != NO_LENGTH || self.through > 0.0) {
            let read = self.pos > 0 && self.toks[self.pos - 1] == Tok::RParen;
            self.blame = Some(if read { from } else { self.pos });
        }
        e
    }

    /// Every placed copy of a mesh.
    fn copies(&self, mesh: Mesh, m: &PlacementMods) -> Result<Vec<Mesh>> {
        let tfs = self.expand_instance_transforms(m, mesh.bounds())?;
        if tfs.len() * mesh.tri_count_estimate() > crate::mesh::MAX_PART_TRIS {
            return Err("too many copies for one solid");
        }
        if let [(tf, 0)] = tfs[..] {
            let mut mesh = mesh;
            mesh.transform(tf);
            return Ok(vec![mesh]);
        }
        Ok(tfs.iter().map(|&(tf, flip)| {
            let mut c = flipped(&mesh, flip);
            c.transform(tf);
            c
        }).collect())
    }

    /// Apply the modifier `op`, whose name has just been read.
    fn modify(&mut self, op: &str, body: Body, smooth_deg: &mut f64) -> Result<Body> {
        let mut a = [0.0f64; 8];
        if let "cut" | "union" | "inter" | "intersect" = op {
            let mode = match op {
                "cut" => BoolMode::Cut,
                "union" => BoolMode::Union,
                _ => BoolMode::Intersect,
            };
            self.expect(Tok::LParen)?;
            let outer = self.through;
            self.through = if mode == BoolMode::Union { 0.0 } else { through(body.bounds()) };
            let mut m = PlacementMods::default();
            let mut tool = self.nested(|ev| ev.term(&mut m))?;
            if self.at_operator() {
                tool = self.combine_rest(tool, core::mem::take(&mut m))?;
            }
            self.through = outer;
            if self.peek() == Tok::Comma {
                self.bump();
                let n = self.parse_nums_rparen(&mut a)?;
                m.pos = V3::new(a[0], a[1], a[2]);
                if n >= 6 {
                    m.rot = Quat::from_euler_deg([a[3], a[4], a[5]]);
                }
            } else {
                self.expect(Tok::RParen)?;
            }
            let copies = self.copies(tool.mesh, &m)?;
            let mut s = body.solid();
            if apply_all(&mut s, copies, mode)? {
                self.warn(self.pos - 1, MISSED);
            }
            return Ok(Body::Solid(s));
        }
        let mut mesh = body.mesh()?;
        match op {
            "smooth" => {
                self.expect(Tok::LParen)?;
                self.parse_nums_rparen(&mut a)?;
                *smooth_deg = a[0];
            }
            "bev" | "bevel" => {
                self.expect(Tok::LParen)?;
                let edges = self.expect_ident()?;
                self.expect(Tok::Comma)?;
                let n = self.parse_nums_rparen(&mut a)?;
                let seg = if n > 1 { fround(a[1]) as usize } else { 3 };
                mesh = boolean::bevel(&mesh, edges, a[0], seg.clamp(1, 8))?;
            }
            "shell" => {
                self.expect(Tok::LParen)?;
                let t = self.parse_num_expr()?;
                let open = if self.peek() == Tok::Comma {
                    self.bump();
                    if self.peek() == Tok::Ident("open") {
                        self.bump();
                        if self.peek() == Tok::Eq { self.bump(); }
                    }
                    self.parse_num_expr()? != 0.0
                } else { false };
                self.expect(Tok::RParen)?;
                mesh = edit::shell(&mesh, t, open)?;
            }
            "inset" | "extrude" => {
                self.expect(Tok::LParen)?;
                let faces = self.expect_ident()?;
                self.expect(Tok::Comma)?;
                let n = self.parse_nums_rparen(&mut a)?;
                let (amt, depth) = if op == "extrude" { (0.0, a[0]) } else { (a[0], if n > 1 { a[1] } else { 0.0 }) };
                mesh = edit::relief(&mesh, faces, amt, depth)?;
            }
            "sub" | "subdivide" => {
                let mut times = 1;
                if self.peek() == Tok::LParen {
                    self.bump();
                    if self.parse_nums_rparen(&mut a)? > 0 {
                        times = (fround(a[0]) as usize).clamp(1, 4);
                    }
                }
                for _ in 0..times {
                    mesh = edit::subdivide(&mesh)?;
                }
            }
            "simp" | "simplify" => {
                self.expect(Tok::LParen)?;
                self.parse_nums_rparen(&mut a)?;
                mesh = edit::simplify(&mesh, a[0])?;
            }
            "array" | "radial_op" => {
                self.expect(Tok::LParen)?;
                self.parse_nums_rparen(&mut a)?;
                let is_rad = op == "radial_op";
                let step = if is_rad { V3::new(a[1], 0.0, 0.0) } else { V3::new(a[1], a[2], a[3]) };
                mesh = edit::pattern(&mesh, fround(a[0]) as usize, step, is_rad)?;
            }
            "rot" | "rx" | "ry" | "rz" => {
                self.expect(Tok::LParen)?;
                self.parse_nums_rparen(&mut a)?;
                let e = match op {
                    "rx" => [a[0], 0.0, 0.0],
                    "ry" => [0.0, a[0], 0.0],
                    "rz" => [0.0, 0.0, a[0]],
                    _ => [a[0], a[1], a[2]],
                };
                mesh.transform(Transform { pos: V3::ZERO, rot: Quat::from_euler_deg(e), scale: V3::ONE });
            }
            "move" => {
                self.expect(Tok::LParen)?;
                self.parse_nums_rparen(&mut a)?;
                mesh.translate(V3::new(a[0], a[1], a[2]));
            }
            "scale" => {
                self.expect(Tok::LParen)?;
                let n = self.parse_nums_rparen(&mut a)?;
                let s = if n >= 3 { V3::new(a[0], a[1], a[2]) } else { V3::splat(a[0]) };
                mesh.transform(Transform { pos: V3::ZERO, rot: Quat::IDENTITY, scale: s });
            }
            _ => return Err("unknown modifier (bev shell inset extrude sub simp cut union inter array rot move scale smooth)"),
        }
        Ok(Body::Mesh(mesh))
    }

    /// Whether the statement is a bare plate, which has a shorter way through.
    fn is_bare_plate(&self) -> bool {
        if self.full_self_check || self.collect.is_some() || self.flip != 0
            || !matches!(self.peek(), Tok::Ident("plate" | "extrude2d" | "P"))
            || self.peek_at(1) != Tok::LParen
        {
            return false;
        }
        let mut depth = 0usize;
        for (i, &t) in self.toks[self.pos..].iter().enumerate() {
            match t {
                Tok::LParen | Tok::LBrack => depth += 1,
                Tok::RParen | Tok::RBrack => depth = depth.saturating_sub(1),
                Tok::Newline | Tok::Semi | Tok::RBrace | Tok::Eof => break,
                Tok::Pipe => return false,
                Tok::Plus | Tok::Minus | Tok::Amp if depth == 0 && self.solid_at(self.pos + i + 1) => return false,
                Tok::Ident(k) if depth == 0 && (is_modifier(k) || k == "mir" || k == "mirror") => return false,
                _ => {}
            }
        }
        true
    }

    fn exec_solid_stmt(
        &mut self,
        explicit_id: Option<String>,
        parent_tf: Transform,
        parent_mat: Option<usize>,
    ) -> Result<()> {
        if self.is_bare_plate() {
            let start = self.pos;
            self.bump();
            self.expect(Tok::LParen)?;
            let (outer, h, holes) = self.parse_plate_args()?;
            if generate::holes_apart(&outer, &holes) {
                self.total_holes += holes.len();
                let mut mods = PlacementMods::default();
                self.parse_placements(&mut mods)?;
                let mat_idx = mods.mat_idx.or(parent_mat).unwrap_or(0);
                let smooth_deg = mods.smooth_deg.unwrap_or(40.0);
                let (baked, triangles, volume, genus) =
                    generate::extrude_plate_baked(&outer, &holes, h, smooth_deg)?;
                drop(holes);
                drop(outer);
                let cached = self.store(baked, mat_idx, triangles, volume, genus, 1);
                let tfs = self.place(&mut mods, cached.local_aabb)?;
                let id = self.part_id(explicit_id);
                return self.emit(id, parent_tf, mat_idx, &tfs, &[(0, cached)]);
            }
            // The holes need cutting, which takes the ordinary way.
            self.pos = start;
        }

        let mut mods = PlacementMods::default();
        let mut shape = self.term(&mut mods)?;
        if self.at_operator() {
            shape = self.combine_rest(shape, core::mem::take(&mut mods))?;
            self.parse_placements(&mut mods)?;
        }
        if !matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::RBrace | Tok::RParen | Tok::Eof) && !self.starts_statement() {
            if matches!(self.peek(), Tok::Plus | Tok::Minus | Tok::Amp) && matches!(self.peek_at(1), Tok::Ident(_)) {
                self.bump();
                return Err(UNKNOWN_SHAPE);
            }
            return Err("expected a placement, a modifier or the end of the statement");
        }
        self.total_holes += shape.holes;
        let mat_idx = mods.mat_idx.or(shape.mat).or(parent_mat).unwrap_or(0);
        let smooth_deg = mods.smooth_deg.unwrap_or(shape.smooth);
        let tfs = self.place(&mut mods, shape.mesh.bounds())?;

        if self.collect.is_some() {
            for &(tf, own) in &tfs {
                let mut mesh = flipped(&shape.mesh, own ^ self.flip);
                mesh.transform(parent_tf.compose(mirrored(tf, self.flip)));
                let part = Shape { mesh, smooth: smooth_deg, holes: 0, mat: mods.mat_idx.or(shape.mat).or(parent_mat) };
                if let Some(list) = &mut self.collect {
                    list.push(part);
                }
            }
            return Ok(());
        }

        // Mirrored copies need a mirrored mesh, unless the shape is its own.
        let mut used = 0u8;
        for t in &tfs {
            used |= t.1 ^ self.flip;
        }
        let own = (0..3).filter(|&k| used >> k & 1 == 1 && is_symmetric(&shape.mesh, k)).fold(0u8, |m, k| m | 1 << k);
        let mut kinds: Vec<u8> = tfs.iter().map(|t| (t.1 ^ self.flip) & !own).collect();
        crate::math::sort_by(&mut kinds, |a, b| a < b);
        kinds.dedup();
        let mut stored = Vec::with_capacity(kinds.len());
        for (i, &k) in kinds.iter().enumerate() {
            let mesh = if i + 1 == kinds.len() && k == 0 { core::mem::take(&mut shape.mesh) } else { flipped(&shape.mesh, k) };
            stored.push((k, self.intern(mesh, smooth_deg, mat_idx)?));
        }
        let tfs: Vec<_> = tfs.into_iter().map(|(tf, f)| (tf, ((f ^ self.flip) & !own) ^ self.flip)).collect();
        let id = self.part_id(explicit_id);
        self.emit(id, parent_tf, mat_idx, &tfs, &stored)
    }

    /// Statements may share a line: `C(1,2) B(1,1,1)`.
    fn starts_statement(&self) -> bool {
        matches!(self.peek(), Tok::Ident(_))
    }

    fn part_id(&mut self, explicit: Option<String>) -> String {
        explicit.unwrap_or_else(|| {
            self.auto_id += 1;
            let mut s = String::from("p");
            crate::glb::push_usize(&mut s, self.auto_id);
            s
        })
    }

    /// Check, bake and store a mesh, reusing an identical one.
    fn intern(&mut self, mesh: Mesh, smooth_deg: f64, mat_idx: usize) -> Result<CachedMesh> {
        let sig = hash_mesh_sig(&mesh, smooth_deg, mat_idx);
        if let Some(c) = self.mesh_cache.get(&sig) {
            return Ok(c.clone());
        }
        mesh.budget()?;
        let known = mesh.analytic_clean && mesh.known_genus != Mesh::GENUS_UNKNOWN;
        let (baked, triangles, volume, genus, pieces) = match mesh.fast_tri_count_and_volume() {
            Some((n_tris, vol)) if !self.full_self_check && mesh.analytic_clean => {
                if !vol.is_finite() || vol <= 0.0 {
                    return Err("expected a closed solid with positive volume");
                }
                let (g, pieces) = if known {
                    mesh.verify_watertight_fast()?;
                    (mesh.known_genus as usize, 1)
                } else {
                    let (_, g, pieces) = mesh.verify_manifold()?;
                    (g, pieces)
                };
                (mesh.bake_compact_no_uv(None, smooth_deg), n_tris, vol, g, pieces)
            }
            _ => {
                let surf = Surface::new(mesh, self.full_self_check)?;
                let b = surf.mesh.bake_compact_no_uv(Some(&surf.tris), smooth_deg);
                (b, surf.tris.len(), surf.volume, surf.genus, surf.components)
            }
        };
        let c = self.store(baked, mat_idx, triangles, volume, genus, pieces);
        self.mesh_cache.insert(sig, c.clone());
        Ok(c)
    }

    fn store(&mut self, baked: crate::mesh::BakedMesh, mat_idx: usize, triangles: usize, volume: f64, genus: usize, pieces: usize) -> CachedMesh {
        let local_aabb = baked.aabb;
        let id = self.glb_stream.as_mut().map(|s| s.push_mesh(&baked, mat_idx));
        let mesh_idx = id.unwrap_or(self.mesh_count);
        self.mesh_count += 1;
        if self.keep_meshes {
            self.meshes.push(GlbMesh { baked, material_idx: mat_idx });
        }
        CachedMesh { mesh_idx, local_aabb, triangles, volume, genus, pieces }
    }

    /// Where the copies of a part go, stacking it when inside `col`.
    fn place(&mut self, mods: &mut PlacementMods, local: Aabb) -> Result<Vec<(Transform, u8)>> {
        if let Some(y) = self.col_cursor {
            if !mods.floor && mods.on.is_none() {
                let bb = local.transformed(Transform { pos: V3::ZERO, rot: mods.rot, scale: mods.scale });
                mods.pos.y += y - bb.min.y;
                self.col_cursor = Some(mods.pos.y + bb.max.y);
            }
        }
        self.expand_instance_transforms(mods, local)
    }

    /// Add one part per placement. `kinds` holds the mesh for each mirroring.
    fn emit(
        &mut self,
        base_id: String,
        parent_tf: Transform,
        mat_idx: usize,
        tfs: &[(Transform, u8)],
        kinds: &[(u8, CachedMesh)],
    ) -> Result<()> {
        if self.parts.len() + tfs.len() > MAX_PARTS {
            return Err("scene has more than 8192 parts");
        }
        for (ii, &(local_tf, own)) in tfs.iter().enumerate() {
            let kind = own ^ self.flip;
            let cached = &kinds.iter().find(|k| k.0 == kind).unwrap_or(&kinds[0]).1;
            let world_tf = parent_tf.compose(mirrored(local_tf, self.flip));
            let world_aabb = cached.local_aabb.transformed(world_tf);
            let mut pid = base_id.clone();
            if tfs.len() > 1 {
                pid.push('_');
                crate::glb::push_usize(&mut pid, ii);
            }
            self.part_bounds.insert(pid.clone(), world_aabb);
            self.total_triangles += cached.triangles;
            self.parts.push(PartInfo {
                id: pid,
                mesh_idx: cached.mesh_idx,
                transform: world_tf,
                world_aabb,
                triangles: cached.triangles,
                volume: cached.volume,
                genus: cached.genus,
                pieces: cached.pieces,
                watertight: true,
                material_idx: mat_idx,
            });
        }
        Ok(())
    }

    fn parse_placement_suffixes(&mut self) -> Result<PlacementMods> {
        let mut m = PlacementMods::default();
        self.parse_placements(&mut m)?;
        Ok(m)
    }

    fn parse_placements(&mut self, m: &mut PlacementMods) -> Result<()> {
        let mut a = [0.0f64; 8];
        loop {
            match self.peek() {
                Tok::At => {
                    self.bump();
                    m.pos += self.parse_at()?;
                }
                Tok::Tilde => {
                    // `~` stands the shape on the ground, `~h` at height h.
                    self.bump();
                    m.floor = true;
                    if self.at_number() {
                        m.pos.y += self.parse_num_expr()?;
                    }
                }
                Tok::Colon => {
                    self.bump();
                    let name = self.expect_ident()?;
                    m.mat_idx = Some(self.get_or_add_material(name));
                }
                Tok::Ident(kw) => match kw {
                    "at" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        self.parse_nums_rparen(&mut a)?;
                        m.pos += V3::new(a[0], a[1], a[2]);
                    }
                    "rot" | "rx" | "ry" | "rz" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        self.parse_nums_rparen(&mut a)?;
                        let q = match kw {
                            "rx" => Quat::from_rotation_x(a[0].to_radians()),
                            "ry" => Quat::from_rotation_y(a[0].to_radians()),
                            "rz" => Quat::from_rotation_z(a[0].to_radians()),
                            _ => Quat::from_euler_deg([a[0], a[1], a[2]]),
                        };
                        m.rot = q.mul(m.rot);
                    }
                    "scale" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        let n = self.parse_nums_rparen(&mut a)?;
                        let s = if n >= 3 { V3::new(a[0], a[1], a[2]) } else { V3::splat(a[0]) };
                        m.scale = m.scale.mul_vec(s);
                    }
                    "floor" => {
                        self.bump();
                        m.floor = true;
                    }
                    "on" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        m.on = Some(String::from(self.expect_ident()?));
                        self.expect(Tok::RParen)?;
                    }
                    "smooth" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        self.parse_nums_rparen(&mut a)?;
                        m.smooth_deg = Some(a[0]);
                    }
                    "mirror" | "mir" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        let axes = self.expect_ident()?;
                        for ax in axes.bytes() {
                            match ax {
                                b'x' => m.mirror_x = true,
                                b'y' => m.mirror_y = true,
                                b'z' => m.mirror_z = true,
                                _ => return Err("mirror expects axes, such as x or xz"),
                            }
                        }
                        self.expect(Tok::RParen)?;
                    }
                    "repeat" | "rep" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        self.parse_nums_rparen(&mut a)?;
                        m.repeat = Some(((fround(a[0]) as usize).clamp(1, 512), V3::new(a[1], a[2], a[3])));
                    }
                    "radial" | "rad" | "radial_inst" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        let n = fround(self.parse_num_expr()?) as usize;
                        let mut r = 0.0;
                        if self.peek() == Tok::Comma && !matches!(self.peek_at(1), Tok::Ident("x" | "y" | "z")) {
                            self.bump();
                            r = self.parse_num_expr()?;
                        }
                        let mut a0 = 0.0;
                        let mut a1 = 360.0;
                        let mut axis = b'y';
                        let mut face_out = true;
                        while self.peek() == Tok::Comma {
                            self.bump();
                            if matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == Tok::Eq {
                                let k = self.expect_ident()?;
                                self.bump();
                                match k {
                                    "a0" => a0 = self.parse_num_expr()?,
                                    "a1" => a1 = self.parse_num_expr()?,
                                    "ax" | "axis" => {
                                        let a = self.expect_ident()?;
                                        axis = a.as_bytes().first().copied().unwrap_or(b'y');
                                    }
                                    "face" => face_out = self.parse_num_expr()? != 0.0,
                                    _ => { let _ = self.parse_num_expr()?; }
                                }
                            } else if matches!(self.peek(), Tok::Ident("x" | "y" | "z")) {
                                axis = self.expect_ident()?.as_bytes()[0];
                            } else if a0 == 0.0 && a1 == 360.0 {
                                a0 = self.parse_num_expr()?;
                                if self.peek() == Tok::Comma {
                                    self.bump();
                                    a1 = self.parse_num_expr()?;
                                }
                            } else {
                                break;
                            }
                        }
                        self.expect(Tok::RParen)?;
                        m.radial = Some((n.clamp(1, 512), r, a0, a1, axis, face_out));
                    }
                    "grid" | "grd" | "grid_inst" => {
                        self.bump();
                        self.expect(Tok::LParen)?;
                        self.parse_nums_rparen(&mut a)?;
                        m.grid = Some(((fround(a[0]) as usize).clamp(1, 512), (fround(a[1]) as usize).clamp(1, 512), a[2], a[3]));
                    }
                    _ => break,
                },
                _ => break,
            }
        }
        Ok(())
    }

    fn expand_instance_transforms(&self, m: &PlacementMods, local_aabb: Aabb) -> Result<Vec<(Transform, u8)>> {
        // Each modifier is clamped on its own; together they still multiply.
        let count = m.repeat.map_or(1, |r| r.0)
            * m.grid.map_or(1, |g| g.0 * g.1)
            * m.radial.map_or(1, |r| r.0)
            * [m.mirror_x, m.mirror_y, m.mirror_z].iter().map(|&on| 1 + on as usize).product::<usize>();
        if count > MAX_PARTS {
            return Err("placement makes more than 8192 instances");
        }
        let mut base = Transform { pos: m.pos, rot: m.rot, scale: m.scale };
        if local_aabb.min.x.is_finite() {
            let rot_bb = local_aabb.transformed(Transform { pos: V3::ZERO, rot: m.rot, scale: m.scale });
            if let Some(ref sup) = m.on {
                let sbb = self
                    .part_bounds
                    .get(sup)
                    .ok_or("unknown support part in on(...)")?;
                let d = (sbb.min + sbb.max - rot_bb.min - rot_bb.max) * 0.5;
                base.pos += V3::new(d.x, sbb.max.y - rot_bb.min.y, d.z);
            } else if m.floor {
                base.pos.y -= rot_bb.min.y;
            }
        }
        let mut list = vec![base];
        if let Some((n, step)) = m.repeat {
            let mut next = Vec::with_capacity(list.len() * n);
            for tf in list {
                for i in 0..n {
                    next.push(Transform { pos: tf.pos + step * (i as f64), rot: tf.rot, scale: tf.scale });
                }
            }
            list = next;
        }
        if let Some((nx, nz, dx, dz)) = m.grid {
            let mut next = Vec::with_capacity(list.len() * nx * nz);
            let ox = -((nx as f64 - 1.0) * dx) * 0.5;
            let oz = -((nz as f64 - 1.0) * dz) * 0.5;
            for tf in list {
                for ix in 0..nx {
                    for iz in 0..nz {
                        next.push(Transform {
                            pos: tf.pos + V3::new(ox + ix as f64 * dx, 0.0, oz + iz as f64 * dz),
                            rot: tf.rot,
                            scale: tf.scale,
                        });
                    }
                }
            }
            list = next;
        }
        if let Some((n, r, a0, a1, axis, face_out)) = m.radial {
            let full = (a1 - a0).abs() >= 359.999;
            let denom = if full || n <= 1 { n.max(1) as f64 } else { (n - 1) as f64 };
            let mut next = Vec::with_capacity(list.len() * n);
            for tf in list {
                for i in 0..n {
                    let deg = a0 + (a1 - a0) * (i as f64) / denom;
                    let rad = deg.to_radians();
                    let (offset, q_ring) = match axis {
                        b'z' => (
                            V3::new(r * fcos(rad), r * fsin(rad), 0.0),
                            if face_out { Quat::from_rotation_z(rad) } else { Quat::IDENTITY },
                        ),
                        b'x' => (
                            V3::new(0.0, r * fcos(rad), r * fsin(rad)),
                            if face_out { Quat::from_rotation_x(rad) } else { Quat::IDENTITY },
                        ),
                        _ => (
                            V3::new(r * fcos(rad), 0.0, -r * fsin(rad)),
                            if face_out { Quat::from_rotation_y(rad) } else { Quat::IDENTITY },
                        ),
                    };
                    next.push(Transform {
                        pos: tf.pos + offset,
                        rot: q_ring.mul(tf.rot),
                        scale: tf.scale,
                    });
                }
            }
            list = next;
        }
        let mut list: Vec<(Transform, u8)> = list.into_iter().map(|tf| (tf, 0)).collect();
        for (on, axis) in [(m.mirror_x, 0), (m.mirror_y, 1), (m.mirror_z, 2)] {
            if on {
                for i in 0..list.len() {
                    let (tf, flip) = list[i];
                    list.push((mirrored(tf, 1 << axis), flip ^ 1 << axis));
                }
            }
        }
        Ok(list)
    }

    /// A position after `@`: `x,y,z`, where a part left out is 0, or only `y`.
    fn parse_at(&mut self) -> Result<V3> {
        let from = self.pos;
        let mut v = [0.0; 3];
        let mut n = 0;
        loop {
            if self.at_number() {
                v[n] = self.parse_num_expr()?;
            }
            n += 1;
            if n == 3 || self.peek() != Tok::Comma {
                break;
            }
            self.bump();
        }
        match n {
            _ if self.pos == from + n - 1 => Err("expected a position: @x,y,z or @height"),
            1 => Ok(V3::new(0.0, v[0], 0.0)),
            3 => Ok(V3::new(v[0], v[1], v[2])),
            _ => Err("expected a position: @x,y,z or @height"),
        }
    }

    fn parse_call_num_args(&mut self) -> Result<Vec<f64>> {
        self.expect(Tok::LParen)?;
        let mut out = Vec::new();
        while self.peek() != Tok::RParen && self.peek() != Tok::Eof {
            out.push(self.parse_num_expr()?);
            if self.peek() == Tok::Comma { self.bump(); }
        }
        self.expect(Tok::RParen)?;
        Ok(out)
    }

    fn parse_shape_expr(&mut self) -> Result<(Mesh, f64, usize)> {
        let Tok::Ident(full) = self.peek() else { return Err("expected a shape") };
        let (name, axis) = split_axis(full);
        if !is_shape(name) {
            return Err(UNKNOWN_SHAPE);
        }
        self.bump();
        self.expect(Tok::LParen)?;
        let round = self.seg.unwrap_or(32);
        let mut smooth_deg = 40.0;
        let mut hole_count = 0usize;
        let mut a = [0.0f64; 8];
        let mut mesh = match name {
            "box" | "B" => {
                match self.parse_nums_rparen(&mut a)? {
                    1 => (a[1], a[2]) = (a[0], a[0]),
                    2 => a[2] = a[0],
                    _ => {}
                }
                generate::sharp_box(V3::new(self.length(a[0])?, self.length(a[1])?, self.length(a[2])?))?
            }
            "rbox" | "RB" => {
                let w = self.parse_num_expr()?;
                self.expect(Tok::Comma)?;
                let h = self.parse_num_expr()?;
                self.expect(Tok::Comma)?;
                let d = self.parse_num_expr()?;
                self.expect(Tok::Comma)?;
                let r = self.parse_num_expr()?;
                let mut seg = 3usize;
                let mut edges = "all";
                while self.peek() == Tok::Comma {
                    self.bump();
                    if matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == Tok::Eq {
                        let k = self.expect_ident()?;
                        self.bump();
                        match k {
                            "seg" | "segments" => seg = fround(self.parse_num_expr()?) as usize,
                            "edges" => edges = self.expect_ident()?,
                            _ => { let _ = self.parse_num_expr()?; }
                        }
                    } else if matches!(self.peek(), Tok::Ident(_)) {
                        edges = self.expect_ident()?;
                    } else {
                        seg = fround(self.parse_num_expr()?) as usize;
                    }
                }
                self.expect(Tok::RParen)?;
                generate::cuboid(V3::new(w, h, d), edges, r, seg.clamp(1, 16))?
            }
            "cyl" | "cylinder" | "C" => {
                let n = self.parse_nums_rparen(&mut a)?;
                generate::frustum(a[0], a[0], self.length(a[1])?, if n > 2 { fround(a[2]) as usize } else { round })?
            }
            "cone" | "frustum" | "K" => {
                let n = self.parse_nums_rparen(&mut a)?;
                generate::frustum(a[0], a[1], self.length(a[2])?, if n > 3 { fround(a[3]) as usize } else { round })?
            }
            "sphere" | "S" => {
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 65.0;
                let seg = if n > 1 { fround(a[1]) as usize } else { round };
                if n > 2 { generate::sphere_rings(a[0], seg, fround(a[2]) as usize)? } else { generate::sphere(a[0], seg)? }
            }
            "capsule" | "CAP" => {
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 65.0;
                generate::capsule(a[0], a[1], if n > 2 { fround(a[2]) as usize } else { self.seg.unwrap_or(24) })?
            }
            "torus" | "T" => {
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 65.0;
                generate::torus(
                    a[0],
                    a[1],
                    if n > 2 { fround(a[2]) as usize } else { round },
                    if n > 3 { fround(a[3]) as usize } else { round / 2 },
                )?
            }
            "ring" | "R" => {
                let n = self.parse_nums_rparen(&mut a)?;
                generate::ring(
                    a[0],
                    a[1],
                    self.length(a[2])?,
                    if n > 3 { fround(a[3]) as usize } else { round },
                    if n > 4 { a[4] } else { 0.0 },
                )?
            }
            "rev" | "revolve" | "lathe" | "L" => {
                let prof = self.parse_profile_expr(false)?;
                let seg = if self.peek() == Tok::Comma {
                    self.bump();
                    fround(self.parse_num_expr()?) as usize
                } else { self.seg.unwrap_or(36) };
                self.expect(Tok::RParen)?;
                generate::revolve(&prof, seg)?
            }
            "loft" | "LO" => {
                self.expect(Tok::LBrack)?;
                let mut sections = Vec::new();
                self.list(&mut |ev| {
                    let bracketed = ev.peek() == Tok::LBrack;
                    if bracketed { ev.bump(); }
                    let y = ev.parse_num_expr()?;
                    ev.expect(Tok::Comma)?;
                    let prof = ev.parse_profile_expr(true)?;
                    if bracketed { ev.expect(Tok::RBrack)?; }
                    sections.push((y, prof));
                    Ok(())
                })?;
                self.expect(Tok::RParen)?;
                generate::loft(&sections)?
            }
            "sweep" | "SW" => {
                let prof = self.parse_profile_expr(true)?;
                self.expect(Tok::Comma)?;
                let path = self.parse_path3_expr()?;
                if self.peek() == Tok::Comma { self.bump(); }
                let mut scale = Vec::new();
                if self.peek() == Tok::LBrack {
                    self.bump();
                    self.list(&mut |ev| {
                        scale.push(ev.parse_num_expr()?);
                        Ok(())
                    })?;
                    if self.peek() == Tok::Comma { self.bump(); }
                    // SW(outline, path, [scales], twist, closed)
                    self.parse_nums_rparen(&mut a)?;
                } else {
                    // SW(outline, path, closed, twist)
                    self.parse_nums_rparen(&mut a)?;
                    a.swap(0, 1);
                }
                generate::sweep_shaped(&prof, &path, &scale, a[0], a[1] != 0.0)?
            }
            "tube" | "W" => {
                let path = self.parse_path3_expr()?;
                self.expect(Tok::Comma)?;
                let mut radii = Vec::new();
                if self.peek() == Tok::LBrack {
                    self.bump();
                    self.list(&mut |ev| {
                        radii.push(ev.parse_num_expr()?);
                        Ok(())
                    })?;
                } else {
                    radii.push(self.parse_num_expr()?);
                }
                if self.peek() == Tok::Comma { self.bump(); }
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 60.0;
                generate::tapered_tube(
                    &path,
                    &radii,
                    if n > 0 { fround(a[0]) as usize } else { self.seg.map_or(18, |s| s / 2) },
                    n > 1 && a[1] != 0.0,
                )?
            }
            "plate" | "extrude2d" | "P" => {
                let (outer, h, holes) = self.parse_plate_args()?;
                hole_count = holes.len();
                generate::extrude_plate(&outer, &holes, h)?
            }
            "gear" | "G" => {
                let n = self.parse_nums_rparen(&mut a)?;
                let teeth = fround(a[0]).clamp(0.0, 512.0) as usize;
                let outline = generate::gear_2d(teeth, a[1], if n > 4 { a[4] } else { 20.0 })?;
                let bore = if n > 3 && a[3] > 0.0 { vec![generate::circle_2d(a[3], round)] } else { Vec::new() };
                hole_count = bore.len();
                smooth_deg = 30.0;
                generate::extrude_plate(&outline, &bore, a[2])?
            }
            "thread" | "TH" => {
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 30.0;
                generate::thread(a[0], a[1], a[2], if n > 3 { a[3] } else { 0.0 }, if n > 4 { fround(a[4]) as usize } else { round })?
            }
            _ => return Err("unknown shape"),
        };
        // `Cx` is `C` lying along x. Outlines keep their upward direction.
        if let Some(axis) = axis {
            let outline = matches!(name, "P" | "G" | "LO" | "plate");
            for p in &mut mesh.p {
                *p = match axis {
                    b'z' => V3::new(p.x, -p.z, p.y),
                    _ if outline => V3::new(p.y, -p.z, -p.x),
                    _ => V3::new(p.y, -p.x, p.z),
                };
            }
        }
        Ok((mesh, smooth_deg, hole_count))
    }

    /// Arguments of a plate after its opening bracket: outline, height, holes.
    fn parse_plate_args(&mut self) -> Result<(Profile, f64, Vec<Profile>)> {
        let outer = self.parse_profile_expr(true)?;
        let mut h = 0.0;
        let mut holes = Vec::new();
        if self.peek() == Tok::Comma {
            self.bump();
            h = self.parse_num_expr()?;
            if self.peek() == Tok::Comma {
                self.bump();
                if self.peek() == Tok::Ident("holes") && self.peek_at(1) == Tok::Eq {
                    self.bump();
                    self.bump();
                }
                self.parse_holes_expr(&mut holes)?;
            }
        }
        self.expect(Tok::RParen)?;
        Ok((outer, self.length(h)?, holes))
    }

    /// A length that a cutter may leave out, or give as 0, to go right through.
    fn length(&self, v: f64) -> Result<f64> {
        if v == 0.0 {
            return if self.through > 0.0 { Ok(self.through) } else { Err(NO_LENGTH) };
        }
        Ok(v)
    }

    /// Items up to the closing bracket, which is consumed. A stretch between
    /// semicolons may end in `for i in a..b` to repeat it.
    fn list(&mut self, item: &mut dyn FnMut(&mut Self) -> Result<()>) -> Result<()> {
        // Where the current stretch ends, and its `for` when it has one.
        let mut end = self.pos;
        while !matches!(self.peek(), Tok::RBrack | Tok::Eof) {
            if self.pos >= end {
                let (mut i, mut depth, mut repeat) = (self.pos, 0usize, None);
                loop {
                    match self.toks[i] {
                        Tok::LParen | Tok::LBrack => depth += 1,
                        Tok::RParen | Tok::RBrack if depth > 0 => depth -= 1,
                        Tok::RBrack | Tok::Semi if depth == 0 => break,
                        Tok::Eof => break,
                        Tok::Ident("for") if depth == 0 && repeat.is_none() => repeat = Some(i),
                        _ => {}
                    }
                    i += 1;
                }
                end = i;
                if let Some(at) = repeat {
                    let from = self.pos;
                    self.pos = at;
                    self.nested(|ev| ev.repeat(from, at, item))?;
                    self.pos = end;
                    if self.peek() == Tok::Semi { self.bump(); }
                    continue;
                }
            }
            item(self)?;
            if matches!(self.peek(), Tok::Comma | Tok::Semi) { self.bump(); }
        }
        self.expect(Tok::RBrack)
    }

    /// Run the items from `from` to `at` once per step of the loops at `pos`.
    fn repeat(&mut self, from: usize, at: usize, item: &mut dyn FnMut(&mut Self) -> Result<()>) -> Result<()> {
        self.bump();
        let var = self.expect_ident()?;
        let (start, step, count) = self.parse_range()?;
        let after = self.pos;
        let before = self.vars.get(&var).copied();
        for k in 0..count {
            self.step()?;
            self.vars.insert(var, start + step * k as f64);
            if self.toks[after] == Tok::Ident("for") {
                self.pos = after;
                self.nested(|ev| ev.repeat(from, at, item))?;
                continue;
            }
            self.pos = from;
            while self.pos < at {
                item(self)?;
                if self.peek() == Tok::Comma { self.bump(); }
            }
        }
        match before {
            Some(v) => self.vars.insert(var, v),
            None => self.vars.remove(&var),
        }
        Ok(())
    }

    /// `in a..b` or `in a..=b`, then perhaps `by step`: start, step and count.
    fn parse_range(&mut self) -> Result<(f64, f64, usize)> {
        if self.expect_ident()? != "in" {
            return Err("expected 'in' in for loop");
        }
        let start = self.parse_num_expr()?;
        let inclusive = match self.bump() {
            Tok::DotDot => false,
            Tok::DotDotEq => true,
            _ => return Err("expected '..' or '..=' in for loop"),
        };
        let end = self.parse_num_expr()?;
        if self.peek() != Tok::Ident("by") {
            let (start, end) = (fround(start), fround(end) + inclusive as u8 as f64);
            if !(end - start <= 1024.0) {
                return Err("for loop exceeds 1024 iterations");
            }
            return Ok((start, 1.0, (end - start).max(0.0) as usize));
        }
        self.bump();
        let step = self.parse_num_expr()?;
        let count = (end - start) / step;
        if !(count <= 1024.0) {
            return Err("for loop exceeds 1024 iterations");
        }
        let count = if inclusive { ffloor(count + 1e-9) + 1.0 } else { fceil(count - 1e-9) };
        Ok((start, step, count.max(0.0) as usize))
    }

    fn parse_profile_expr(&mut self, closed_default: bool) -> Result<Profile> {
        let mut a = [0.0f64; 8];
        match self.peek() {
            Tok::LBrack => {
                self.bump();
                let mut pts = Vec::new();
                self.list(&mut |ev| {
                    if matches!(ev.peek(), Tok::Ident(f) if ev.is_outline_def(f) || (is_outline(f) && ev.peek_at(1) == Tok::LParen)) {
                        pts.extend(ev.nested(|ev| ev.parse_profile_expr(closed_default))?);
                        return Ok(());
                    }
                    let bracketed = ev.peek() == Tok::LBrack;
                    if bracketed { ev.bump(); }
                    let x = ev.parse_num_expr()?;
                    ev.expect(Tok::Comma)?;
                    let y = ev.parse_num_expr()?;
                    if bracketed { ev.expect(Tok::RBrack)?; }
                    pts.push((x, y));
                    Ok(())
                })?;
                Ok(pts)
            }
            Tok::Ident(name) if self.is_outline_def(name) => {
                self.bump();
                self.nested(|ev| ev.call_inline(name, &mut |ev| ev.parse_profile_expr(closed_default)))
            }
            Tok::Ident(fn_name) => {
                self.bump();
                self.expect(Tok::LParen)?;
                let prof = match fn_name {
                    "circle" | "circ" | "CI" => {
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::circle_2d(a[0], (if n > 1 { fround(a[1]) as usize } else { self.seg.unwrap_or(32) }).clamp(3, 512))
                    }
                    "rect" => {
                        self.parse_nums_rparen(&mut a)?;
                        generate::rrect_2d(a[0], a[1], 0.0, 0)?
                    }
                    "rrect" | "RR" => {
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::rrect_2d(a[0], a[1], a[2], if n > 3 { fround(a[3]) as usize } else { 5 })?
                    }
                    "superellipse" | "SE" => {
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::superellipse_2d(a[0], a[1], if n > 2 { a[2] } else { 0.3 }, if n > 3 { fround(a[3]) as usize } else { 48 })?
                    }
                    "slot" => {
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::slot_2d(a[0], a[1], if n > 2 { fround(a[2]) as usize } else { 8 })?
                    }
                    "polar" | "PO" => {
                        // Radius and angle instead of x and y.
                        let pts = self.nested(|ev| ev.parse_profile_expr(closed_default))?;
                        self.expect(Tok::RParen)?;
                        pts.iter().map(|&(r, a)| (r * fcos(a.to_radians()), r * fsin(a.to_radians()))).collect()
                    }
                    "spline" | "SP" => {
                        let pts = self.nested(|ev| ev.parse_profile_expr(closed_default))?;
                        let pts: Vec<V3> = pts.iter().map(|&(x, y)| V3::new(x, y, 0.0)).collect();
                        self.spline(&pts)?.iter().map(|p| (p.x, p.y)).collect()
                    }
                    "fillet" | "F" => {
                        let pts = self.nested(|ev| ev.parse_profile_expr(closed_default))?;
                        self.expect(Tok::Comma)?;
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::fillet_profile(&pts, a[0], if n > 1 { fround(a[1]) as usize } else { 4 }, closed_default)
                    }
                    _ => return Err("unknown outline (circ rect RR SE slot F SP PO or a list of points)"),
                };
                Ok(prof)
            }
            _ => Err("expected 2D profile"),
        }
    }

    /// The rest of `SP(points, steps, closed)` after the points.
    fn spline(&mut self, pts: &[V3]) -> Result<Vec<V3>> {
        let mut a = [0.0f64; 8];
        if self.peek() == Tok::Comma { self.bump(); }
        let n = self.parse_nums_rparen(&mut a)?;
        let seg = if n > 0 { (fround(a[0]) as usize).clamp(2, 32) } else { 6 };
        if n < 2 || a[1] == 0.0 || pts.len() < 3 {
            return Ok(generate::spline_3d(pts, seg));
        }
        // A loop: run on past both ends, then drop the overlap.
        let k = pts.len();
        let round: Vec<V3> = (0..k + 3).map(|i| pts[(i + k - 1) % k]).collect();
        let all = generate::spline_3d(&round, seg);
        Ok(all[seg..seg + k * seg].to_vec())
    }

    fn parse_path3_expr(&mut self) -> Result<Vec<V3>> {
        if matches!(self.peek(), Tok::Ident("spline" | "SP")) {
            self.bump();
            self.expect(Tok::LParen)?;
            let pts = self.nested(Self::parse_path3_expr)?;
            return self.spline(&pts);
        }
        self.expect(Tok::LBrack)?;
        let mut pts = Vec::new();
        self.list(&mut |ev| {
            if matches!(ev.peek(), Tok::Ident("spline" | "SP")) {
                pts.extend(ev.nested(Self::parse_path3_expr)?);
                return Ok(());
            }
            let bracketed = ev.peek() == Tok::LBrack;
            if bracketed { ev.bump(); }
            let x = ev.parse_num_expr()?;
            ev.expect(Tok::Comma)?;
            let y = ev.parse_num_expr()?;
            // `x,y; x,y` stays in the plane z = 0.
            let mut z = 0.0;
            if ev.peek() == Tok::Comma {
                ev.bump();
                z = ev.parse_num_expr()?;
            }
            if bracketed { ev.expect(Tok::RBrack)?; }
            pts.push(V3::new(x, y, z));
            Ok(())
        })?;
        Ok(pts)
    }

    fn parse_holes_expr(&mut self, out: &mut Vec<Profile>) -> Result<()> {
        loop {
            if self.peek() == Tok::LBrack {
                self.bump();
                while self.peek() != Tok::RBrack && self.peek() != Tok::Eof {
                    self.parse_single_hole_spec(out)?;
                    if matches!(self.peek(), Tok::Comma | Tok::Plus) { self.bump(); }
                }
                self.expect(Tok::RBrack)?;
            } else {
                self.parse_single_hole_spec(out)?;
            }
            if self.peek() == Tok::Plus {
                self.bump();
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_single_hole_spec(&mut self, out: &mut Vec<Profile>) -> Result<()> {
        let name = self.expect_ident()?;
        self.expect(Tok::LParen)?;
        let mut a = [0.0f64; 8];
        match name {
            "hgrid" | "grid" | "HG" | "hhex" | "hex" | "HH" => {
                let is_hex = matches!(name, "hhex" | "hex" | "HH");
                let nx = fround(self.parse_num_expr()?) as usize;
                self.expect(Tok::Comma)?;
                let ny = fround(self.parse_num_expr()?) as usize;
                self.expect(Tok::Comma)?;
                let dx = self.parse_num_expr()?;
                self.expect(Tok::Comma)?;
                let dy = self.parse_num_expr()?;
                self.expect(Tok::Comma)?;
                let r = if self.peek() == Tok::Ident("r") && self.peek_at(1) == Tok::Eq {
                    self.bump(); self.bump();
                    self.parse_num_expr()?
                } else {
                    self.parse_num_expr()?
                };
                let mut cx = 0.0;
                let mut cy = 0.0;
                let mut seg = pattern_segments(nx.saturating_mul(ny));
                let mut skip_corners = false;
                while self.peek() == Tok::Comma {
                    self.bump();
                    if matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == Tok::Eq {
                        let k = self.expect_ident()?;
                        self.bump();
                        let v = self.parse_num_expr()?;
                        match k {
                            "cx" => cx = v,
                            "cy" => cy = v,
                            "seg" => seg = fround(v) as usize,
                            "skip_corners" | "corners" => skip_corners = v != 0.0,
                            _ => {}
                        }
                    } else {
                        seg = fround(self.parse_num_expr()?) as usize;
                    }
                }
                self.expect(Tok::RParen)?;
                let base_c = generate::circle_2d(r, seg.clamp(6, 32));
                if nx.saturating_mul(ny) > MAX_HOLES {
                    return Err("too many holes in one pattern");
                }
                let ox = cx - (nx as f64 - 1.0) * dx * 0.5;
                let oy = cy - (ny as f64 - 1.0) * dy * 0.5;
                for iy in 0..ny {
                    let stagger = if is_hex && (iy % 2 == 1) { dx * 0.5 } else { 0.0 };
                    let row_nx = if is_hex && (iy % 2 == 1) { nx.saturating_sub(1) } else { nx };
                    for ix in 0..row_nx {
                        if skip_corners && (ix == 0 || ix + 1 == row_nx) && (iy == 0 || iy + 1 == ny) {
                            continue;
                        }
                        let hx = ox + ix as f64 * dx + stagger;
                        let hy = oy + iy as f64 * dy;
                        out.push(base_c.iter().map(|&(px, py)| (px + hx, py + hy)).collect());
                    }
                }
            }
            "hradial" | "radial" | "HR" => {
                let n = fround(self.parse_num_expr()?) as usize;
                self.expect(Tok::Comma)?;
                let ring_r = self.parse_num_expr()?;
                self.expect(Tok::Comma)?;
                let r = self.parse_num_expr()?;
                let mut cx = 0.0;
                let mut cy = 0.0;
                let mut a0 = 0.0;
                let mut seg = pattern_segments(n);
                while self.peek() == Tok::Comma {
                    self.bump();
                    if matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == Tok::Eq {
                        let k = self.expect_ident()?;
                        self.bump();
                        let v = self.parse_num_expr()?;
                        match k {
                            "cx" => cx = v,
                            "cy" => cy = v,
                            "a0" => a0 = v,
                            "seg" => seg = fround(v) as usize,
                            _ => {}
                        }
                    } else {
                        seg = fround(self.parse_num_expr()?) as usize;
                    }
                }
                self.expect(Tok::RParen)?;
                let base_c = generate::circle_2d(r, seg.clamp(6, 32));
                if n > MAX_HOLES {
                    return Err("too many holes in one pattern");
                }
                for i in 0..n {
                    let a = a0.to_radians() + TAU * (i as f64) / (n.max(1) as f64);
                    let hx = cx + ring_r * fcos(a);
                    let hy = cy + ring_r * fsin(a);
                    out.push(base_c.iter().map(|&(px, py)| (px + hx, py + hy)).collect());
                }
            }
            "hcirc" | "circ" | "hole" | "HC" => {
                let n = self.parse_nums_rparen(&mut a)?;
                let base_c = generate::circle_2d(a[2], (if n > 3 { fround(a[3]) as usize } else { 32 }).clamp(6, 64));
                out.push(base_c.iter().map(|&(px, py)| (px + a[0], py + a[1])).collect());
            }
            "hslot" | "slot" | "HS" => {
                let n = self.parse_nums_rparen(&mut a)?;
                let base = generate::slot_2d(a[2], a[3], if n > 4 { fround(a[4]) as usize } else { 8 })?;
                out.push(base.iter().map(|&(px, py)| (px + a[0], py + a[1])).collect());
            }
            "hrect" | "rect" => {
                let n = self.parse_nums_rparen(&mut a)?;
                let base = generate::rrect_2d(a[2], a[3], if n > 4 { a[4] } else { 0.0 }, 4)?;
                out.push(base.iter().map(|&(px, py)| (px + a[0], py + a[1])).collect());
            }
            _ => return Err("unknown hole specification"),
        }
        Ok(())
    }

    // Arithmetic expression parser (precedence climbing)
    #[inline(never)]
    fn parse_num_expr(&mut self) -> Result<f64> {
        let mut lhs = self.parse_term()?;
        loop {
            match self.peek() {
                // `@0,1,0 - C(1)` ends the number: a solid follows.
                Tok::Plus | Tok::Minus if self.solid_at(self.pos + 1) => break,
                Tok::Plus => { self.bump(); lhs += self.parse_term()?; }
                Tok::Minus => { self.bump(); lhs -= self.parse_term()?; }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_term(&mut self) -> Result<f64> {
        let mut lhs = self.parse_power()?;
        loop {
            match self.peek() {
                Tok::Star => { self.bump(); lhs *= self.parse_power()?; }
                Tok::Slash => {
                    self.bump();
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 { return Err("division by zero"); }
                    lhs /= rhs;
                }
                Tok::Percent => { self.bump(); lhs %= self.parse_power()?; }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_power(&mut self) -> Result<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Tok::Caret {
            self.bump();
            let exp = self.nested(Self::parse_power)?;
            Ok(fpow(base, exp))
        } else {
            Ok(base)
        }
    }

    fn parse_unary(&mut self) -> Result<f64> {
        match self.peek() {
            Tok::Minus => { self.bump(); Ok(-self.nested(Self::parse_unary)?) }
            Tok::Plus => { self.bump(); self.nested(Self::parse_unary) }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64> {
        match self.bump() {
            Tok::Num(v) => Ok(v),
            Tok::LParen => {
                let v = self.nested(Self::parse_num_expr)?;
                self.expect(Tok::RParen)?;
                Ok(v)
            }
            Tok::Ident(name) => {
                if self.peek() == Tok::LParen {
                    if self.defs.get(&name).is_some_and(|d| d.number) {
                        return self.nested(|ev| ev.call_number(name));
                    }
                    self.bump();
                    let mut a = [0.0f64; 8];
                    self.nested(|ev| ev.parse_nums_rparen(&mut a))?;
                    let (a0, a1) = (a[0], a[1]);
                    match name {
                        "sin" => Ok(fsin(a0.to_radians())),
                        "cos" => Ok(fcos(a0.to_radians())),
                        "tan" => Ok(ftan(a0.to_radians())),
                        "sinr" => Ok(fsin(a0)),
                        "cosr" => Ok(fcos(a0)),
                        "acos" => Ok(facos(a0).to_degrees()),
                        "atan2" => Ok(fatan2(a0, a1).to_degrees()),
                        "sqrt" => Ok(fsqrt(a0)),
                        "abs" => Ok(a0.abs()),
                        "min" => Ok(a0.min(a1)),
                        "max" => Ok(a0.max(a1)),
                        "floor" => Ok(ffloor(a0)),
                        "ceil" => Ok(fceil(a0)),
                        "round" => Ok(fround(a0)),
                        "rad" => Ok(a0.to_radians()),
                        "deg" => Ok(a0.to_degrees()),
                        "spow" => Ok(if a0 < 0.0 { -fpow(-a0, a1) } else { fpow(a0, a1) }),
                        _ => Err("unknown math function"),
                    }
                } else {
                    match name {
                        "pi" | "PI" => Ok(PI),
                        "tau" | "TAU" => Ok(TAU),
                        _ => self
                            .vars
                            .get(&name)
                            .copied()
                            .ok_or("undefined variable"),
                    }
                }
            }
            _ => Err("expected numeric expression"),
        }
    }
}

struct PlacementMods {
    pos: V3,
    rot: Quat,
    scale: V3,
    floor: bool,
    on: Option<String>,
    mat_idx: Option<usize>,
    smooth_deg: Option<f64>,
    mirror_x: bool,
    mirror_y: bool,
    mirror_z: bool,
    repeat: Option<(usize, V3)>,
    radial: Option<(usize, f64, f64, f64, u8, bool)>,
    grid: Option<(usize, usize, f64, f64)>,
}

impl Default for PlacementMods {
    fn default() -> Self {
        Self {
            pos: V3::ZERO,
            rot: Quat::IDENTITY,
            scale: V3::ONE,
            floor: false,
            on: None,
            mat_idx: None,
            smooth_deg: None,
            mirror_x: false,
            mirror_y: false,
            mirror_z: false,
            repeat: None,
            radial: None,
            grid: None,
        }
    }
}

const NO_LENGTH: &str = "a length is missing (only a cutter may leave it out, to go right through)";

fn is_shape(name: &str) -> bool {
    matches!(split_axis(name).0, "box" | "B" | "rbox" | "RB" | "cyl" | "cylinder" | "C" | "cone" | "frustum" | "K"
        | "sphere" | "S" | "capsule" | "CAP" | "torus" | "T" | "ring" | "R" | "rev" | "revolve" | "lathe" | "L"
        | "loft" | "LO" | "sweep" | "SW" | "tube" | "W" | "plate" | "extrude2d" | "P" | "gear" | "G" | "thread" | "TH")
}

/// Modifiers that may follow a shape without a `|`.
fn is_modifier(name: &str) -> bool {
    matches!(name, "bev" | "bevel" | "shell" | "inset" | "extrude" | "sub" | "subdivide" | "simp" | "simplify"
        | "array" | "radial_op" | "cut" | "union" | "inter" | "intersect")
}

fn is_outline(name: &str) -> bool {
    matches!(name, "circle" | "circ" | "CI" | "rect" | "rrect" | "RR" | "slot" | "fillet" | "F" | "spline" | "SP" | "superellipse" | "SE" | "polar" | "PO")
}

/// `Cx` is the shape `C` lying along x.
fn split_axis(name: &str) -> (&str, Option<u8>) {
    let Some((base, axis)) = name.len().checked_sub(1).and_then(|n| name.split_at_checked(n)) else { return (name, None) };
    match (base, axis) {
        ("C" | "K" | "CAP" | "T" | "R" | "L" | "P" | "G" | "TH" | "LO" | "cyl" | "cone" | "capsule" | "torus" | "ring" | "plate", "x" | "y" | "z") => {
            (base, Some(axis.as_bytes()[0]).filter(|&a| a != b'y'))
        }
        _ => (name, None),
    }
}

/// Longer than any way through a solid with these bounds.
fn through(b: Aabb) -> f64 {
    4.0 * (b.extent().len() + b.min.abs().max(b.max.abs()).max_elem())
}

/// The placement that a mirror image of `tf`'s contents has.
fn mirrored(mut tf: Transform, axes: u8) -> Transform {
    for k in 0..3 {
        if axes >> k & 1 == 1 {
            tf.pos.set(k, -tf.pos.get(k));
            // Turning keeps its axis along k and reverses about the others.
            let q = &mut tf.rot;
            match k {
                0 => (q.y, q.z) = (-q.y, -q.z),
                1 => (q.x, q.z) = (-q.x, -q.z),
                _ => (q.x, q.y) = (-q.x, -q.y),
            }
        }
    }
    tf
}

/// The mirror image of a mesh.
fn flipped(m: &Mesh, axes: u8) -> Mesh {
    let mut m = m.clone();
    for k in 0..3 {
        if axes >> k & 1 == 1 {
            for p in &mut m.p {
                p.set(k, -p.get(k));
            }
        }
    }
    if axes.count_ones() % 2 == 1 {
        for f in 0..m.face_count() {
            let (a, b) = (m.face_off[f] as usize, m.face_off[f + 1] as usize);
            m.face_idx[a..b].reverse();
        }
    }
    m
}

/// Whether mirroring along axis `k` maps the corners onto themselves.
fn is_symmetric(m: &Mesh, k: usize) -> bool {
    let size = m.bounds().extent().max_elem().max(1e-30);
    let (mut here, mut there) = (0u64, 0u64);
    let hash = |v: V3| {
        let mut h = 0x9e37_79b9_7f4a_7c15u64;
        for c in [v.x, v.y, v.z] {
            // The offset keeps round numbers away from the rounding border.
            h = (h ^ ffloor(c / size * 1e6 + 0.317) as i64 as u64).wrapping_mul(0xff51_afd7_ed55_8ccd);
            h ^= h >> 32;
        }
        h
    };
    for &p in &m.p {
        let mut q = p;
        q.set(k, -p.get(k));
        here = here.wrapping_add(hash(p));
        there = there.wrapping_add(hash(q));
    }
    here == there
}

/// Apply every tool, together where they keep clear of each other.
/// Tells whether a cut missed the body.
fn apply_all(body: &mut Solid, tools: Vec<Mesh>, mode: BoolMode) -> Result<bool> {
    let mut tools = tools.into_iter();
    let first = tools.next().ok_or("nothing to place")?;
    if mode == BoolMode::Intersect {
        let mut all = Chain::new(first);
        for t in tools {
            all.add(t, BoolMode::Union, 0).map_err(|(_, e)| e)?;
        }
        all.flush().map_err(|(_, e)| e)?;
        return body.apply(&all.body.mesh()?, mode).map(|()| false);
    }
    let mut chain = Chain::new(Mesh::with_capacity(0, 0, 0));
    core::mem::swap(chain.solid(), body);
    let mut done = chain.add(first, mode, 0);
    for t in tools {
        done = done.and_then(|()| chain.add(t, mode, 0));
    }
    done = done.and_then(|()| chain.flush());
    core::mem::swap(chain.solid(), body);
    done.map(|()| !chain.missed.is_empty()).map_err(|(_, e)| e)
}

const UNKNOWN_SHAPE: &str = "unknown shape (B RB C K S CAP T R L LO SW W P G TH, or a def)";
const MISSED: &str = "this cut misses the body";

/// A body and the cuts or joins still to be made to it. Tools of one kind wait
/// here. Their order makes no difference, so those that keep clear of each
/// other are applied in one pass.
struct Chain {
    body: Body,
    mode: BoolMode,
    /// Each tool with the place in the script it came from.
    tools: Vec<(usize, Mesh)>,
    boxes: Vec<Aabb>,
    /// Places of cuts that did not reach the body.
    missed: Vec<usize>,
}

impl Chain {
    fn new(mesh: Mesh) -> Self {
        Self { body: Body::Mesh(mesh), mode: BoolMode::Union, tools: Vec::new(), boxes: Vec::new(), missed: Vec::new() }
    }

    fn solid(&mut self) -> &mut Solid {
        if let Body::Mesh(m) = &mut self.body {
            self.body = Body::Solid(Solid::new(core::mem::replace(m, Mesh::with_capacity(0, 0, 0))));
        }
        match &mut self.body {
            Body::Solid(s) => s,
            Body::Mesh(_) => unreachable!(),
        }
    }

    /// At least the bounds of the body once everything is applied.
    fn bounds(&self) -> Aabb {
        let b = self.body.bounds();
        if self.mode == BoolMode::Union { self.boxes.iter().fold(b, |b, &t| b.union(t)) } else { b }
    }

    fn add(&mut self, tool: Mesh, mode: BoolMode, from: usize) -> core::result::Result<(), (usize, &'static str)> {
        if mode != self.mode || self.tools.len() >= 1024 {
            self.flush()?;
            self.mode = mode;
        }
        self.boxes.push(tool.bounds());
        self.tools.push((from, tool));
        Ok(())
    }

    /// Apply what is waiting. An error names the place of the tool behind it.
    fn flush(&mut self) -> core::result::Result<(), (usize, &'static str)> {
        let mut waiting: Vec<_> = core::mem::take(&mut self.tools).into_iter().zip(core::mem::take(&mut self.boxes)).collect();
        let alone = waiting.len() == 1;
        while !waiting.is_empty() {
            let (mut tools, mut boxes) = (Vec::new(), Vec::<Aabb>::new());
            let mut later = Vec::new();
            for (t, b) in waiting {
                let gap = 1e-6 * b.extent().max_elem();
                if boxes.iter().any(|o| o.overlaps(b, gap)) {
                    later.push((t, b));
                } else {
                    boxes.push(b);
                    tools.push(t);
                }
            }
            waiting = later;
            self.pass(tools, boxes, alone)?;
        }
        Ok(())
    }

    /// Apply tools that keep clear of each other.
    fn pass(&mut self, tools: Vec<(usize, Mesh)>, boxes: Vec<Aabb>, alone: bool) -> core::result::Result<(), (usize, &'static str)> {
        let mode = self.mode;
        if alone {
            let (from, tool) = &tools[0];
            self.solid().apply(tool, mode).map_err(|e| (*from, e))?;
            if self.solid().missed {
                self.missed.push(*from);
            }
            return Ok(());
        }
        // Among several cuts, one may find its place already cut away.
        if mode == BoolMode::Cut {
            let body = self.body.bounds();
            self.missed.extend(tools.iter().zip(&boxes).filter(|(_, b)| !b.overlaps(body, 0.0)).map(|(t, _)| t.0));
        }
        let mut all = Mesh::with_capacity(
            tools.iter().map(|t| t.1.p.len()).sum(),
            tools.iter().map(|t| t.1.face_count()).sum(),
            tools.iter().map(|t| t.1.face_idx.len()).sum(),
        );
        all.analytic_clean = tools.iter().all(|t| t.1.analytic_clean);
        for t in &tools {
            all.append(&t.1);
        }
        if self.solid().apply_parts(&all, &boxes, mode).is_ok() {
            return Ok(());
        }
        tools.iter().try_for_each(|(from, tool)| self.solid().apply(tool, mode).map_err(|e| (*from, e)))
    }
}

fn split_inline_mat_kv(s: &str) -> Option<(&str, f64)> {
    let b = s.as_bytes();
    let mut split = 0;
    while split < b.len() && b[split].is_ascii_alphabetic() {
        split += 1;
    }
    if split == 0 || split == b.len() {
        return None;
    }
    let val: f64 = parse_f64_fast(&s[split..])?;
    Some((&s[..split], val))
}

fn hash_mesh_sig(m: &Mesh, smooth_deg: f64, mat_idx: usize) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x100000001b3);
    };
    mix(&mut h, m.p.len() as u64);
    mix(&mut h, m.face_idx.len() as u64);
    mix(&mut h, m.face_off.len() as u64);
    mix(&mut h, mat_idx as u64);
    mix(&mut h, fround(smooth_deg * 100.0) as u64);
    for p in &m.p {
        mix(&mut h, fround(p.x * 1e6) as i64 as u64);
        mix(&mut h, fround(p.y * 1e6) as i64 as u64);
        mix(&mut h, fround(p.z * 1e6) as i64 as u64);
    }
    for &i in &m.face_idx {
        mix(&mut h, i as u64);
    }
    h
}

/// Evaluate a `.pmm` DSL script into a validated, watertight, instanced `BuiltScene`.
pub fn eval_dsl(src: &str, full_self_check: bool) -> Result<BuiltScene> {
    eval_dsl_at(src, full_self_check).map_err(|e| e.msg)
}

/// Run a whole script; an error carries the place it was found at.
fn run_script(ev: &mut Eval<'_>, at: &[u32]) -> core::result::Result<(), Fault> {
    let end = ev.toks.len().saturating_sub(1);
    let mut run = ev.run_block(end, Transform::default(), None, "");
    if run.is_ok() && ev.peek() == Tok::RBrace {
        run = Err("'}' without a '{'");
    }
    if run.is_ok() && ev.parts.is_empty() {
        run = Err("script produced no parts");
    }
    run.map_err(|msg| Fault { msg, at: at[ev.blame.unwrap_or(ev.pos).min(at.len() - 1)] as usize })
}

/// Like `eval_dsl`, telling where an error is.
pub fn eval_dsl_at(src: &str, full_self_check: bool) -> core::result::Result<BuiltScene, Fault> {
    build(src, full_self_check, None, true).map(|b| b.0)
}

/// Run a script. `glb` asks for a GLB, compressed or not, written part by part
/// as they are made. Without `keep_meshes` the scene then comes without meshes,
/// which saves the memory for them.
pub fn build(
    src: &str,
    full_self_check: bool,
    glb: Option<bool>,
    keep_meshes: bool,
) -> core::result::Result<(BuiltScene, Option<GlbChunks>), Fault> {
    let (toks, at) = lex(src)?;
    let mut ev = Eval::new(&toks, full_self_check);
    ev.glb_stream = glb.map(GlbStream::new);
    ev.keep_meshes = keep_meshes;
    run_script(&mut ev, &at)?;
    let chunks = ev.glb_stream.take().map(|stream| {
        let instances: Vec<GlbInstance> = ev
            .parts
            .iter()
            .map(|p| GlbInstance { name: p.id.clone(), mesh_idx: p.mesh_idx, transform: p.transform })
            .collect();
        stream.finish_chunks(&instances, &ev.materials, ev.unit_scale)
    });
    let scene = BuiltScene {
        unit_scale: ev.unit_scale,
        materials: ev.materials,
        meshes: ev.meshes,
        all_watertight: ev.parts.iter().all(|p| p.watertight),
        mesh_count: ev.parts.iter().map(|p| p.mesh_idx + 1).max().unwrap_or(0),
        parts: ev.parts,
        total_triangles: ev.total_triangles,
        total_holes: ev.total_holes,
        warnings: ev.warnings.iter().map(|&(i, msg)| Fault { msg, at: at[i.min(at.len() - 1)] as usize }).collect(),
    };
    Ok((scene, chunks))
}
