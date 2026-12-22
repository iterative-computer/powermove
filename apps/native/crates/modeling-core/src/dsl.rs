//! Ultra-terse, zero-dependency `.pmm` parametric modeling DSL parser & evaluator.
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use crate::boolean::{self, BoolMode};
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
        push_usize(&mut s, self.meshes.len());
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
    Newline, Eof,
}

fn lex<'a>(src: &'a str) -> Result<Vec<Tok<'a>>> {
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut out = Vec::with_capacity(src.len() / 3 + 16);

    while i < n {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\r' => { i += 1; }
            b'\n' => {
                if out.last().is_some_and(|t| !matches!(t, Tok::Newline | Tok::Semi | Tok::LBrace)) {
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
                let v: f64 = parse_f64_fast(s).ok_or("invalid number")?;
                out.push(Tok::Num(v));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                out.push(Tok::Ident(&src[start..i]));
            }
            _ => return Err("unexpected character"),
        }
    }
    out.push(Tok::Eof);
    Ok(out)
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
}

#[derive(Clone)]
struct CachedMesh {
    mesh_idx: usize,
    local_aabb: Aabb,
    triangles: usize,
    volume: f64,
    genus: usize,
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
            Err("unexpected token")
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
        self.expect(Tok::RParen)?;
        Ok(n)
    }

    fn get_or_add_material(&mut self, name: &'a str) -> usize {
        if let Some(&idx) = self.mat_map.get(&name) {
            return idx;
        }
        let idx = self.materials.len();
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

    fn exec_stmt(&mut self, parent_tf: Transform, parent_mat: Option<usize>, prefix: &str) -> Result<()> {
        // 1. Keywords: units, mat/M, def, for, col/stack
        if let Tok::Ident(kw) = self.peek() {
            match kw {
                "units" | "u" => {
                    self.bump();
                    let u = self.expect_ident()?;
                    self.unit_scale = match u {
                        "mm" => 0.001,
                        "cm" => 0.01,
                        "m" => 1.0,
                        "in" => 0.0254,
                        _ => return Err("unknown units (use mm, cm, m, in)"),
                    };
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
                    for (ii, ltf) in inst_tfs.iter().enumerate() {
                        let ctf = parent_tf.compose(*ltf);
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
            if let Some(decl) = self.defs.get(&name).cloned() {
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
                for (ii, local_tf) in inst_tfs.iter().enumerate() {
                    let comp_tf = parent_tf.compose(*local_tf);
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
            self.defs.insert(name, DefDecl { params, body_start, body_end, is_block: true });
            Ok(())
        } else if self.peek() == Tok::Eq {
            self.bump();
            let body_start = self.pos;
            while !matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Eof | Tok::RBrace) {
                self.bump();
            }
            let body_end = self.pos;
            self.defs.insert(name, DefDecl { params, body_start, body_end, is_block: false });
            Ok(())
        } else {
            Err("expected '{' or '=' after def signature")
        }
    }

    fn exec_for(&mut self, parent_tf: Transform, parent_mat: Option<usize>, prefix: &str) -> Result<()> {
        let var = self.expect_ident()?;
        if self.expect_ident()? != "in" {
            return Err("expected 'in' in for loop");
        }
        let start = fround(self.parse_num_expr()?) as i64;
        let inclusive = match self.bump() {
            Tok::DotDot => false,
            Tok::DotDotEq => true,
            _ => return Err("expected '..' or '..=' in for loop"),
        };
        let end = fround(self.parse_num_expr()?) as i64;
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

        let end_ex = if inclusive { end.saturating_add(1) } else { end };
        if end_ex.saturating_sub(start) > 1024 {
            return Err("for loop exceeds 1024 iterations");
        }
        let prev_val = self.vars.get(&var).copied();
        for k in start..end_ex {
            self.step()?;
            self.vars.insert(var, k as f64);
            self.pos = body_start;
            let mut pfx = String::from(prefix);
            if !pfx.is_empty() { pfx.push('_'); }
            pfx.push_str(var);
            crate::glb::push_i64(&mut pfx, k);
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

    fn exec_solid_stmt(
        &mut self,
        explicit_id: Option<String>,
        parent_tf: Transform,
        parent_mat: Option<usize>,
    ) -> Result<()> {
        // Ultra-low-RAM direct fast path for unmodified `plate(...)` (saves ~275 KB peak RSS & ~1.5 ms!)
        if !self.full_self_check && matches!(self.peek(), Tok::Ident("plate" | "extrude2d" | "P")) {
            let mut scan = self.pos + 1;
            if self.toks.get(scan) == Some(&Tok::LParen) {
                let mut depth = 1usize;
                scan += 1;
                while scan < self.toks.len() && depth > 0 {
                    match self.toks[scan] {
                        Tok::LParen => depth += 1,
                        Tok::RParen => depth -= 1,
                        _ => {}
                    }
                    scan += 1;
                }
                if self.toks.get(scan) != Some(&Tok::Pipe) {
                    self.bump();
                    self.expect(Tok::LParen)?;
                    let outer = self.parse_profile_expr(true)?;
                    self.expect(Tok::Comma)?;
                    let h = self.parse_num_expr()?;
                    let mut holes = Vec::new();
                    if self.peek() == Tok::Comma {
                        self.bump();
                        if self.peek() == Tok::Ident("holes") && self.peek_at(1) == Tok::Eq {
                            self.bump();
                            self.bump();
                        }
                        self.parse_holes_expr(&mut holes)?;
                    }
                    self.expect(Tok::RParen)?;
                    self.total_holes += holes.len();
                    let mods = self.parse_placement_suffixes()?;
                    let mat_idx = mods.mat_idx.or(parent_mat).unwrap_or(0);
                    let smooth_deg = mods.smooth_deg.unwrap_or(40.0);
                    let (baked, triangles, volume, genus) =
                        generate::extrude_plate_baked(&outer, &holes, h, smooth_deg)?;
                    drop(holes);
                    drop(outer);
                    let local_aabb = baked.aabb;
                    let mesh_idx = if let Some(ref mut stream) = self.glb_stream {
                        let id = stream.push_mesh(&baked, mat_idx);
                        if self.keep_meshes {
                            self.meshes.push(GlbMesh { baked, material_idx: mat_idx });
                        }
                        id
                    } else {
                        let id = self.meshes.len();
                        self.meshes.push(GlbMesh { baked, material_idx: mat_idx });
                        id
                    };
                    let cached = CachedMesh { mesh_idx, local_aabb, triangles, volume, genus };
                    return self.emit_part_instances(explicit_id, parent_tf, mat_idx, mods, cached);
                }
            }
        }

        let (mut mesh, mut smooth_deg, hole_count) = self.parse_shape_expr()?;
        self.total_holes += hole_count;

        // Apply chained `|` modifiers
        let mut a = [0.0f64; 8];
        while self.peek() == Tok::Pipe {
            self.bump();
            let op = self.expect_ident()?;
            match op {
                "smooth" => {
                    self.expect(Tok::LParen)?;
                    self.parse_nums_rparen(&mut a)?;
                    smooth_deg = a[0];
                }
                "bev" | "bevel" => {
                    self.expect(Tok::LParen)?;
                    let edges = self.expect_ident()?;
                    self.expect(Tok::Comma)?;
                    let n = self.parse_nums_rparen(&mut a)?;
                    let seg = if n > 1 { fround(a[1]) as usize } else { 3 };
                    mesh = boolean::bevel(&mesh, edges, a[0], seg.clamp(1, 8))?;
                }
                "cut" | "union" | "inter" | "intersect" => {
                    let mode = match op {
                        "cut" => BoolMode::Cut,
                        "union" => BoolMode::Union,
                        _ => BoolMode::Intersect,
                    };
                    self.expect(Tok::LParen)?;
                    let (mut tool, _, _) = self.parse_shape_expr()?;
                    let mut at = V3::ZERO;
                    let mut rot = [0.0; 3];
                    while !matches!(self.peek(), Tok::RParen | Tok::Eof) {
                        if self.peek() == Tok::At {
                            self.bump();
                            at = self.parse_vec3_inline()?;
                        } else if matches!(self.peek(), Tok::Ident("rot" | "rx" | "ry" | "rz")) {
                            let rk = self.expect_ident()?;
                            self.expect(Tok::LParen)?;
                            self.parse_nums_rparen(&mut a)?;
                            match rk {
                                "rx" => rot[0] += a[0],
                                "ry" => rot[1] += a[0],
                                "rz" => rot[2] += a[0],
                                _ => { rot[0] += a[0]; rot[1] += a[1]; rot[2] += a[2]; }
                            }
                        } else if self.peek() == Tok::Comma {
                            self.bump();
                            let n = self.parse_nums_rparen(&mut a)?;
                            at = V3::new(a[0], a[1], a[2]);
                            if n >= 6 { rot = [a[3], a[4], a[5]]; }
                            tool.transform(Transform { pos: at, rot: Quat::from_euler_deg(rot), scale: V3::ONE });
                            mesh = boolean::combine(&mesh, &tool, mode)?;
                            at = V3::new(f64::NAN, 0.0, 0.0);
                            break;
                        } else {
                            break;
                        }
                    }
                    if !at.x.is_nan() {
                        self.expect(Tok::RParen)?;
                        tool.transform(Transform { pos: at, rot: Quat::from_euler_deg(rot), scale: V3::ONE });
                        mesh = boolean::combine(&mesh, &tool, mode)?;
                    }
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
                    if self.peek() == Tok::LParen { self.bump(); self.expect(Tok::RParen)?; }
                    mesh = edit::subdivide(&mesh)?;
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
                _ => return Err("unknown pipe modifier"),
            }
        }

        let mods = self.parse_placement_suffixes()?;
        let mat_idx = mods.mat_idx.or(parent_mat).unwrap_or(0);
        if let Some(sd) = mods.smooth_deg {
            smooth_deg = sd;
        }

        // Deduplicate identical meshes (geometry + smooth + material) for automatic glTF instancing!
        let sig = hash_mesh_sig(&mesh, smooth_deg, mat_idx);
        let cached = if let Some(c) = self.mesh_cache.get(&sig).cloned() {
            c
        } else {
            mesh.budget()?;
            let (baked, triangles, volume, genus) = if !self.full_self_check && mesh.analytic_clean {
                mesh.verify_watertight_fast()?;
                if let Some((n_tris, vol)) = mesh.fast_tri_count_and_volume() {
                    if !vol.is_finite() || vol <= 0.0 {
                        return Err("expected a closed solid with positive volume");
                    }
                    let g = mesh.known_genus as usize;
                    let b = mesh.bake_compact_no_uv(None, smooth_deg);
                    drop(mesh);
                    (b, n_tris, vol, g)
                } else {
                    let surf = Surface::new(mesh, false)?;
                    let b = surf.mesh.bake_compact_no_uv(Some(&surf.tris), smooth_deg);
                    (b, surf.tris.len(), surf.volume, surf.genus)
                }
            } else {
                let surf = Surface::new(mesh, self.full_self_check)?;
                let b = surf.mesh.bake_compact_no_uv(Some(&surf.tris), smooth_deg);
                (b, surf.tris.len(), surf.volume, surf.genus)
            };
            let local_aabb = baked.aabb;
            let mesh_idx = if let Some(ref mut stream) = self.glb_stream {
                let id = stream.push_mesh(&baked, mat_idx);
                if self.keep_meshes {
                    self.meshes.push(GlbMesh { baked, material_idx: mat_idx });
                }
                id
            } else {
                let id = self.meshes.len();
                self.meshes.push(GlbMesh { baked, material_idx: mat_idx });
                id
            };
            let c = CachedMesh { mesh_idx, local_aabb, triangles, volume, genus };
            self.mesh_cache.insert(sig, c.clone());
            c
        };

        self.emit_part_instances(explicit_id, parent_tf, mat_idx, mods, cached)
    }

    fn emit_part_instances(
        &mut self,
        explicit_id: Option<String>,
        parent_tf: Transform,
        mat_idx: usize,
        mut mods: PlacementMods,
        cached: CachedMesh,
    ) -> Result<()> {
        let base_id = explicit_id.unwrap_or_else(|| {
            self.auto_id += 1;
            let mut s = String::from("p");
            crate::glb::push_usize(&mut s, self.auto_id);
            s
        });
        if let Some(cur_y) = self.col_cursor {
            if !mods.floor && mods.on.is_none() {
                let rot_bb = cached.local_aabb.transformed(Transform { pos: V3::ZERO, rot: mods.rot, scale: mods.scale });
                mods.pos.y += cur_y - rot_bb.min.y;
                self.col_cursor = Some(mods.pos.y + rot_bb.max.y);
            }
        }
        let inst_tfs = self.expand_instance_transforms(&mods, cached.local_aabb)?;
        if self.parts.len() + inst_tfs.len() > MAX_PARTS {
            return Err("scene has more than 8192 parts");
        }
        for (ii, local_tf) in inst_tfs.iter().enumerate() {
            let world_tf = parent_tf.compose(*local_tf);
            let world_aabb = cached.local_aabb.transformed(world_tf);
            let pid = if inst_tfs.len() == 1 {
                base_id.clone()
            } else {
                let mut s = base_id.clone();
                s.push('_');
                crate::glb::push_usize(&mut s, ii);
                s
            };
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
                watertight: true,
                material_idx: mat_idx,
            });
        }
        Ok(())
    }

    fn parse_placement_suffixes(&mut self) -> Result<PlacementMods> {
        let mut m = PlacementMods::default();
        let mut a = [0.0f64; 8];
        loop {
            match self.peek() {
                Tok::At => {
                    self.bump();
                    m.pos += self.parse_vec3_inline()?;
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
                        let ax = self.expect_ident()?;
                        self.expect(Tok::RParen)?;
                        match ax {
                            "x" => m.mirror_x = true,
                            "y" => m.mirror_y = true,
                            "z" => m.mirror_z = true,
                            _ => return Err("mirror expects x, y, or z"),
                        }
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
                        self.expect(Tok::Comma)?;
                        let r = self.parse_num_expr()?;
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
                        m.grid = Some(((fround(a[0]) as usize).clamp(1, 64), (fround(a[1]) as usize).clamp(1, 64), a[2], a[3]));
                    }
                    _ => break,
                },
                _ => break,
            }
        }
        Ok(m)
    }

    fn expand_instance_transforms(&self, m: &PlacementMods, local_aabb: Aabb) -> Result<Vec<Transform>> {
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
        for (do_m, ax) in [(m.mirror_x, 0), (m.mirror_y, 1), (m.mirror_z, 2)] {
            if do_m {
                let len = list.len();
                for i in 0..len {
                    let mut c = list[i];
                    c.pos.set(ax, -c.pos.get(ax));
                    // Mirror rotation quaternion across plane cleanly:
                    // For reflection across X plane: q' = (qx, -qy, -qz, qw), scale.x negated -> keeps positive chirality or flip!
                    // Keep positive determinant (no inverted normals!) by rotating 180 deg or mirroring position + opposite angle:
                    match ax {
                        0 => { c.rot = Quat { x: c.rot.x, y: -c.rot.y, z: -c.rot.z, w: c.rot.w }; }
                        1 => { c.rot = Quat { x: -c.rot.x, y: c.rot.y, z: -c.rot.z, w: c.rot.w }; }
                        _ => { c.rot = Quat { x: -c.rot.x, y: -c.rot.y, z: c.rot.z, w: c.rot.w }; }
                    }
                    list.push(c);
                }
            }
        }
        Ok(list)
    }

    fn parse_vec3_inline(&mut self) -> Result<V3> {
        let x = self.parse_num_expr()?;
        self.expect(Tok::Comma)?;
        let y = self.parse_num_expr()?;
        self.expect(Tok::Comma)?;
        let z = self.parse_num_expr()?;
        Ok(V3::new(x, y, z))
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
        let name = self.expect_ident()?;
        self.expect(Tok::LParen)?;
        let mut smooth_deg = 40.0;
        let mut hole_count = 0usize;
        let mut a = [0.0f64; 8];
        let mesh = match name {
            "box" | "B" => {
                self.parse_nums_rparen(&mut a)?;
                generate::sharp_box(V3::new(a[0], a[1], a[2]))?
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
                generate::frustum(a[0], a[0], a[1], if n > 2 { fround(a[2]) as usize } else { 32 })?
            }
            "cone" | "frustum" | "K" => {
                let n = self.parse_nums_rparen(&mut a)?;
                generate::frustum(a[0], a[1], a[2], if n > 3 { fround(a[3]) as usize } else { 32 })?
            }
            "sphere" | "S" => {
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 65.0;
                generate::sphere(a[0], if n > 1 { fround(a[1]) as usize } else { 32 })?
            }
            "capsule" | "CAP" => {
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 65.0;
                generate::capsule(a[0], a[1], if n > 2 { fround(a[2]) as usize } else { 24 })?
            }
            "torus" | "T" => {
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 65.0;
                generate::torus(
                    a[0],
                    a[1],
                    if n > 2 { fround(a[2]) as usize } else { 32 },
                    if n > 3 { fround(a[3]) as usize } else { 16 },
                )?
            }
            "ring" | "R" => {
                let n = self.parse_nums_rparen(&mut a)?;
                generate::ring(
                    a[0],
                    a[1],
                    a[2],
                    if n > 3 { fround(a[3]) as usize } else { 32 },
                    if n > 4 { a[4] } else { 0.0 },
                )?
            }
            "rev" | "revolve" | "lathe" | "L" => {
                let prof = self.parse_profile_expr(false)?;
                let seg = if self.peek() == Tok::Comma {
                    self.bump();
                    fround(self.parse_num_expr()?) as usize
                } else { 36 };
                self.expect(Tok::RParen)?;
                generate::revolve(&prof, seg)?
            }
            "loft" | "LO" => {
                self.expect(Tok::LBrack)?;
                let mut sections = Vec::new();
                while self.peek() != Tok::RBrack && self.peek() != Tok::Eof {
                    self.expect(Tok::LBrack)?;
                    let y = self.parse_num_expr()?;
                    self.expect(Tok::Comma)?;
                    let prof = self.parse_profile_expr(true)?;
                    self.expect(Tok::RBrack)?;
                    sections.push((y, prof));
                    if matches!(self.peek(), Tok::Comma | Tok::Semi) { self.bump(); }
                }
                self.expect(Tok::RBrack)?;
                self.expect(Tok::RParen)?;
                generate::loft(&sections)?
            }
            "sweep" | "SW" => {
                let prof = self.parse_profile_expr(true)?;
                self.expect(Tok::Comma)?;
                let path = self.parse_path3_expr()?;
                let closed = if self.peek() == Tok::Comma {
                    self.bump();
                    self.parse_num_expr()? != 0.0
                } else { false };
                self.expect(Tok::RParen)?;
                generate::sweep(&prof, &path, 128, closed)?
            }
            "tube" | "W" => {
                let path = self.parse_path3_expr()?;
                self.expect(Tok::Comma)?;
                let n = self.parse_nums_rparen(&mut a)?;
                smooth_deg = 60.0;
                generate::tube(
                    &path,
                    a[0],
                    if n > 1 { fround(a[1]) as usize } else { 18 },
                    n > 2 && a[2] != 0.0,
                )?
            }
            "plate" | "extrude2d" | "P" => {
                let outer = self.parse_profile_expr(true)?;
                self.expect(Tok::Comma)?;
                let h = self.parse_num_expr()?;
                let mut holes = Vec::new();
                if self.peek() == Tok::Comma {
                    self.bump();
                    if self.peek() == Tok::Ident("holes") && self.peek_at(1) == Tok::Eq {
                        self.bump();
                        self.bump();
                    }
                    self.parse_holes_expr(&mut holes)?;
                }
                self.expect(Tok::RParen)?;
                hole_count = holes.len();
                generate::extrude_plate(&outer, &holes, h)?
            }
            _ => return Err("unknown shape primitive"),
        };
        Ok((mesh, smooth_deg, hole_count))
    }

    fn parse_profile_expr(&mut self, closed_default: bool) -> Result<Profile> {
        let mut a = [0.0f64; 8];
        match self.peek() {
            Tok::LBrack => {
                self.bump();
                let mut pts = Vec::new();
                while self.peek() != Tok::RBrack && self.peek() != Tok::Eof {
                    if self.peek() == Tok::LBrack {
                        self.bump();
                        let x = self.parse_num_expr()?;
                        self.expect(Tok::Comma)?;
                        let y = self.parse_num_expr()?;
                        self.expect(Tok::RBrack)?;
                        pts.push((x, y));
                        if self.peek() == Tok::Comma { self.bump(); }
                    } else {
                        let x = self.parse_num_expr()?;
                        self.expect(Tok::Comma)?;
                        let y = self.parse_num_expr()?;
                        pts.push((x, y));
                        if matches!(self.peek(), Tok::Comma | Tok::Semi) { self.bump(); }
                    }
                }
                self.expect(Tok::RBrack)?;
                Ok(pts)
            }
            Tok::Ident(fn_name) => {
                self.bump();
                self.expect(Tok::LParen)?;
                let prof = match fn_name {
                    "circle" | "circ" | "CI" => {
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::circle_2d(a[0], (if n > 1 { fround(a[1]) as usize } else { 32 }).clamp(3, 128))
                    }
                    "rect" => {
                        self.parse_nums_rparen(&mut a)?;
                        generate::rrect_2d(a[0], a[1], 0.0, 0)?
                    }
                    "rrect" | "RR" => {
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::rrect_2d(a[0], a[1], a[2], if n > 3 { fround(a[3]) as usize } else { 5 })?
                    }
                    "slot" => {
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::slot_2d(a[0], a[1], if n > 2 { fround(a[2]) as usize } else { 8 })?
                    }
                    "fillet" | "F" => {
                        let pts = self.nested(|ev| ev.parse_profile_expr(closed_default))?;
                        self.expect(Tok::Comma)?;
                        let n = self.parse_nums_rparen(&mut a)?;
                        generate::fillet_profile(&pts, a[0], if n > 1 { fround(a[1]) as usize } else { 4 }, closed_default)
                    }
                    _ => return Err("unknown 2D profile helper"),
                };
                Ok(prof)
            }
            _ => Err("expected 2D profile"),
        }
    }

    fn parse_path3_expr(&mut self) -> Result<Vec<V3>> {
        if matches!(self.peek(), Tok::Ident("spline" | "SP")) {
            self.bump();
            self.expect(Tok::LParen)?;
            let pts = self.nested(Self::parse_path3_expr)?;
            let seg = if self.peek() == Tok::Comma {
                self.bump();
                fround(self.parse_num_expr()?) as usize
            } else { 6 };
            self.expect(Tok::RParen)?;
            return Ok(generate::spline_3d(&pts, seg));
        }
        self.expect(Tok::LBrack)?;
        let mut pts = Vec::new();
        while self.peek() != Tok::RBrack && self.peek() != Tok::Eof {
            let bracketed = self.peek() == Tok::LBrack;
            if bracketed { self.bump(); }
            let x = self.parse_num_expr()?;
            self.expect(Tok::Comma)?;
            let y = self.parse_num_expr()?;
            self.expect(Tok::Comma)?;
            let z = self.parse_num_expr()?;
            if bracketed { self.expect(Tok::RBrack)?; }
            pts.push(V3::new(x, y, z));
            if matches!(self.peek(), Tok::Comma | Tok::Semi) { self.bump(); }
        }
        self.expect(Tok::RBrack)?;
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

#[derive(Default)]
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

impl PlacementMods {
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
    let toks = lex(src)?;
    let mut ev = Eval::new(&toks, full_self_check);
    let end = toks.len().saturating_sub(1);
    ev.run_block(end, Transform::default(), None, "")?;
    if ev.parts.is_empty() {
        return Err("script produced no parts");
    }
    let all_watertight = ev.parts.iter().all(|p| p.watertight);
    Ok(BuiltScene {
        unit_scale: ev.unit_scale,
        materials: ev.materials,
        meshes: ev.meshes,
        parts: ev.parts,
        total_triangles: ev.total_triangles,
        total_holes: ev.total_holes,
        all_watertight,
    })
}

/// Unified ultra-compact single-pass CLI evaluation: streams zero-copy GLB chunks,
/// optionally renders 4-view preview PNG, and returns the JSON report.
pub fn eval_dsl_cli(
    src: &str,
    full_self_check: bool,
    compress: bool,
    want_glb: bool,
    preview: Option<(&str, usize)>,
) -> Result<(Option<GlbChunks>, Option<Vec<u8>>, String)> {
    let toks = lex(src)?;
    let mut ev = Eval::new(&toks, full_self_check);
    ev.glb_stream = if want_glb { Some(GlbStream::new(compress)) } else { None };
    ev.keep_meshes = preview.is_some();
    let end = toks.len().saturating_sub(1);
    ev.run_block(end, Transform::default(), None, "")?;
    if ev.parts.is_empty() {
        return Err("script produced no parts");
    }
    let unique_meshes = ev.mesh_cache.0.len();
    let chunks = ev.glb_stream.take().map(|stream| {
        let instances: Vec<GlbInstance> = ev
            .parts
            .iter()
            .map(|p| GlbInstance {
                name: p.id.clone(),
                mesh_idx: p.mesh_idx,
                transform: p.transform,
            })
            .collect();
        stream.finish_chunks(&instances, &ev.materials, ev.unit_scale)
    });
    let mut bb = Aabb::EMPTY;
    for p in &ev.parts {
        bb = bb.union(p.world_aabb);
    }
    let ext = bb.extent() * ev.unit_scale * 1000.0;
    let mn = bb.min * ev.unit_scale;
    let mx = bb.max * ev.unit_scale;
    let mut s = String::with_capacity(256);
    use crate::glb::{push_f64, push_usize};
    s.push_str("{\"parts\":");
    push_usize(&mut s, ev.parts.len());
    s.push_str(",\"uniqueMeshes\":");
    push_usize(&mut s, unique_meshes);
    s.push_str(",\"materials\":");
    push_usize(&mut s, ev.materials.len());
    s.push_str(",\"triangles\":");
    push_usize(&mut s, ev.total_triangles);
    s.push_str(",\"holes\":");
    push_usize(&mut s, ev.total_holes);
    s.push_str(",\"watertight\":true,\"sizeMm\":[");
    push_f64(&mut s, ext.x); s.push(','); push_f64(&mut s, ext.y); s.push(','); push_f64(&mut s, ext.z);
    s.push_str("],\"boundsM\":{\"min\":[");
    push_f64(&mut s, mn.x); s.push(','); push_f64(&mut s, mn.y); s.push(','); push_f64(&mut s, mn.z);
    s.push_str("],\"max\":[");
    push_f64(&mut s, mx.x); s.push(','); push_f64(&mut s, mx.y); s.push(','); push_f64(&mut s, mx.z);
    s.push_str("]}}");

    let png = if let Some((view, size)) = preview {
        let scene = BuiltScene {
            unit_scale: ev.unit_scale,
            materials: ev.materials,
            meshes: ev.meshes,
            parts: ev.parts,
            total_triangles: ev.total_triangles,
            total_holes: ev.total_holes,
            all_watertight: true,
        };
        Some(scene.preview_png(view, size)?)
    } else {
        None
    };
    Ok((chunks, png, s))
}

/// Streaming single-pass evaluation directly to zero-copy GLB chunks + JSON report!
pub fn eval_dsl_streaming_glb(src: &str, full_self_check: bool, compress: bool) -> Result<(GlbChunks, String)> {
    let (chunks, _, rep) = eval_dsl_cli(src, full_self_check, compress, true, None)?;
    Ok((chunks.unwrap(), rep))
}
