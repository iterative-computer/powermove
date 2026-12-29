//! Triangle meshes and the procedural shapes Phase 0 renders.
//!
//! The tablet is an original, generic design: a rounded slab with softened
//! edges, an inset display and a camera bump, proportioned like an 8.3-inch
//! tablet (195 × 135 × 6.3 mm). Units are millimetres.

mod strand;
use crate::math::{Vec3, v3};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<[u32; 3]>,
    /// Optional linear vertex tint; empty means white.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<Vec3>,
    /// Optional material per triangle, for shared multi-material nature meshes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triangle_materials: Vec<usize>,
}

impl Mesh {
    fn vertex(&mut self, p: Vec3, n: Vec3, uv: [f32; 2]) -> u32 {
        self.positions.push(p);
        self.normals.push(n.normalize());
        self.uvs.push(uv);
        (self.positions.len() - 1) as u32
    }

    /// Apply `f` to every position and `g` to every normal (rigid placement).
    pub fn transformed(&self, f: impl Fn(Vec3) -> Vec3, g: impl Fn(Vec3) -> Vec3) -> Mesh {
        Mesh {
            positions: self.positions.iter().map(|&p| f(p)).collect(),
            normals: self.normals.iter().map(|&n| g(n).normalize()).collect(),
            uvs: self.uvs.clone(),
            indices: self.indices.clone(),
            colors: self.colors.clone(),
            triangle_materials: self.triangle_materials.clone(),
        }
    }

    /// Rotate about x by `tilt`, then about y by `turn`, then move by `offset`.
    pub fn placed(&self, tilt: f32, turn: f32, offset: Vec3) -> Mesh {
        self.transformed(move |p| p.rotate_x(tilt).rotate_y(turn) + offset, move |n| n.rotate_x(tilt).rotate_y(turn))
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        self.positions.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), &p| (lo.min(p), hi.max(p)))
    }
}

/// A triangle's corners as the tracer keeps them. Metal's acceleration structure
/// can lose a triangle that shares an edge with one without area next to it in
/// the list, which poles, bevels and many imported models have. Such a one shows
/// nowhere, so make it a single point: then it has no edge to share.
pub fn packed_corners(p: [Vec3; 3]) -> [[f32; 4]; 3] {
    let sides = [p[1] - p[0], p[2] - p[0], p[2] - p[1]];
    let longest = sides.map(|s| s.dot(s)).into_iter().fold(0., f32::max);
    let area = sides[0].cross(sides[1]);
    // Thinner than a millionth of its length is what rounding makes of nothing.
    let empty = area.length() <= 1e-6 * longest;
    if empty { [p[0].to4(0.); 3] } else { p.map(|p| p.to4(0.)) }
}

/// A rounded rectangle outline in the xz plane: points and outward normals,
/// counter-clockwise seen from +y.
fn rounded_rect(half_w: f32, half_d: f32, radius: f32, segments: usize) -> Vec<(Vec3, Vec3)> {
    let corners = [
        (v3(half_w - radius, 0.0, half_d - radius), 0.0f32),
        (v3(-(half_w - radius), 0.0, half_d - radius), 90.0),
        (v3(-(half_w - radius), 0.0, -(half_d - radius)), 180.0),
        (v3(half_w - radius, 0.0, -(half_d - radius)), 270.0),
    ];
    let mut out = Vec::new();
    for (center, start) in corners {
        for s in 0..=segments {
            let a = (start + 90.0 * s as f32 / segments as f32).to_radians();
            // +x → +z is counter-clockwise when seen from +y with z toward the viewer.
            let n = v3(a.cos(), 0.0, a.sin());
            out.push((center + n * radius, n));
        }
    }
    out
}

/// A flat, fan-triangulated cap over a convex outline at height `y`.
fn cap(mesh: &mut Mesh, outline: &[(Vec3, Vec3)], inset: f32, y: f32, up: bool, uv_extent: (f32, f32)) {
    let n = if up { Vec3::Y } else { -Vec3::Y };
    let uv = |p: Vec3| [0.5 + p.x / (2.0 * uv_extent.0), 0.5 - p.z / (2.0 * uv_extent.1)];
    let center = mesh.vertex(v3(0.0, y, 0.0), n, [0.5, 0.5]);
    let ring: Vec<u32> = outline
        .iter()
        .map(|&(p, o)| {
            let q = p - o * inset + v3(0.0, y, 0.0);
            mesh.vertex(q, n, uv(q))
        })
        .collect();
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        mesh.indices.push(if up { [center, b, a] } else { [center, a, b] });
    }
}

/// The tablet body: sides swept with a rounded edge profile, plus top and
/// bottom caps. Returns (body, top glass, display) meshes; the display sits
/// a hair above the glass and carries UVs for the screen composition.
pub struct Tablet {
    pub body: Mesh,
    pub glass: Mesh,
    pub display: Mesh,
    pub camera_ring: Mesh,
    pub camera_lens: Mesh,
}

pub fn tablet() -> Tablet {
    let (w, d, t) = (134.8f32, 195.4f32, 6.3f32);
    let (corner, edge, bezel) = (10.5f32, 1.4f32, 6.8f32);
    let outline = rounded_rect(w / 2.0, d / 2.0, corner, 24);

    // Edge profile: bottom arc, straight side, top arc (offset outward, height, normal).
    let mut profile: Vec<(f32, f32, f32, f32)> = Vec::new();
    for s in 0..=8 {
        let a = (-90.0 + 90.0 * s as f32 / 8.0f32).to_radians();
        profile.push((-edge + edge * a.cos(), edge + edge * a.sin(), a.cos(), a.sin()));
    }
    for s in 0..=8 {
        let a = (90.0 * s as f32 / 8.0f32).to_radians();
        profile.push((-edge + edge * a.cos(), t - edge + edge * a.sin(), a.cos(), a.sin()));
    }

    let mut body = Mesh::default();
    let rows = profile.len() as u32;
    for (p, n) in &outline {
        for &(o, y, no, ny) in &profile {
            let pos = *p + *n * o + v3(0.0, y, 0.0);
            body.vertex(pos, *n * no + v3(0.0, ny, 0.0), [0.0, 0.0]);
        }
    }
    let count = outline.len() as u32;
    for i in 0..count {
        let j = (i + 1) % count;
        for r in 0..rows - 1 {
            let (a, b, c, e) = (i * rows + r, j * rows + r, j * rows + r + 1, i * rows + r + 1);
            body.indices.push([a, e, b]);
            body.indices.push([b, e, c]);
        }
    }
    cap(&mut body, &outline, edge, 0.0, false, (w / 2.0, d / 2.0));

    let mut glass = Mesh::default();
    cap(&mut glass, &outline, edge, t, true, (w / 2.0, d / 2.0));

    let screen_outline = rounded_rect(w / 2.0 - bezel, d / 2.0 - bezel, corner - bezel * 0.75, 16);
    let mut display = Mesh::default();
    cap(&mut display, &screen_outline, 0.0, t + 0.01, true, (w / 2.0 - bezel, d / 2.0 - bezel));

    // Camera bump on the back, near one corner.
    let at = v3(w / 2.0 - 13.0, 0.0, -(d / 2.0 - 13.0));
    let camera_ring = cylinder(at, 5.6, -0.7, 48).0;
    let camera_lens = cylinder(at, 4.4, -0.72, 48).1;
    Tablet { body, glass, display, camera_ring, camera_lens }
}

/// A short cylinder extending `height` from its base at `center`: (side + cap, cap only).
fn cylinder(center: Vec3, radius: f32, height: f32, segments: usize) -> (Mesh, Mesh) {
    let mut side = Mesh::default();
    for s in 0..=segments {
        let a = std::f32::consts::TAU * s as f32 / segments as f32;
        let n = v3(a.cos(), 0.0, a.sin());
        side.vertex(center + n * radius, n, [0.0, 0.0]);
        side.vertex(center + n * radius + v3(0.0, height, 0.0), n, [0.0, 0.0]);
    }
    for s in 0..segments as u32 {
        let (a, b, c, d) = (2 * s, 2 * s + 1, 2 * s + 2, 2 * s + 3);
        if height < 0.0 {
            side.indices.push([a, c, b]);
            side.indices.push([b, c, d]);
        } else {
            side.indices.push([a, b, c]);
            side.indices.push([b, d, c]);
        }
    }
    let ring: Vec<(Vec3, Vec3)> = (0..segments)
        .map(|s| {
            let a = std::f32::consts::TAU * s as f32 / segments as f32;
            let n = v3(a.cos(), 0.0, a.sin());
            (n * radius, n)
        })
        .collect();
    let mut lid = Mesh::default();
    cap(&mut lid, &ring, 0.0, height, height > 0.0, (radius, radius));
    let lid = lid.transformed(|p| p + center, |n| n);
    let mut both = side.clone();
    let base = both.positions.len() as u32;
    both.positions.extend(&lid.positions);
    both.normals.extend(&lid.normals);
    both.uvs.extend(&lid.uvs);
    both.indices.extend(lid.indices.iter().map(|t| [t[0] + base, t[1] + base, t[2] + base]));
    (both, lid)
}

/// A stylus: a round barrel with a conical tip, along +x, resting at y=radius.
pub fn stylus() -> Mesh {
    let (radius, barrel, tip) = (4.45f32, 148.0f32, 18.0f32);
    let segments = 48usize;
    let mut m = Mesh::default();
    // Rings: back cap edge, barrel start, barrel end, tip end.
    let rings = [(0.0f32, radius), (barrel, radius), (barrel + tip * 0.85, 1.2), (barrel + tip, 0.35)];
    for &(x, r) in &rings {
        for s in 0..=segments {
            let a = std::f32::consts::TAU * s as f32 / segments as f32;
            let (c, sn) = (a.cos(), a.sin());
            let slope = if x > barrel { (radius - 1.2) / (tip * 0.85) } else { 0.0 };
            m.vertex(v3(x, radius + r * c, r * sn), v3(slope, c, sn), [0.0, 0.0]);
        }
    }
    let stride = segments as u32 + 1;
    for ring in 0..rings.len() as u32 - 1 {
        for s in 0..segments as u32 {
            let (a, b) = (ring * stride + s, ring * stride + s + 1);
            let (c, d) = (a + stride, b + stride);
            m.indices.push([a, c, b]);
            m.indices.push([b, c, d]);
        }
    }
    // Flat back cap.
    let center = m.vertex(v3(0.0, radius, 0.0), v3(-1.0, 0.0, 0.0), [0.0, 0.0]);
    for s in 0..segments as u32 {
        m.indices.push([center, s, s + 1]);
    }
    m
}

/// A sphere (test scenes).
pub fn sphere(center: Vec3, radius: f32, rings: usize, segments: usize) -> Mesh {
    let mut m = Mesh::default();
    for r in 0..=rings {
        let phi = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segments {
            let th = std::f32::consts::TAU * s as f32 / segments as f32;
            let n = v3(phi.sin() * th.cos(), phi.cos(), phi.sin() * th.sin());
            m.vertex(center + n * radius, n, [s as f32 / segments as f32, r as f32 / rings as f32]);
        }
    }
    let stride = segments as u32 + 1;
    for r in 0..rings as u32 {
        for s in 0..segments as u32 {
            let (a, b) = (r * stride + s, r * stride + s + 1);
            let (c, d) = (a + stride, b + stride);
            m.indices.push([a, b, c]);
            m.indices.push([b, d, c]);
        }
    }
    m
}

/// A Wavefront OBJ (triangles or polygons; positions, normals, texcoords).
/// A `.usdz` converts to OBJ with macOS ModelIO (`tools/usdz-to-obj.swift`).
pub fn load_obj(text: &str, scale: f32) -> Mesh {
    if !scale.is_finite() { return Mesh::default(); }
    let (mut p, mut n, mut t) = (Vec::new(), Vec::new(), Vec::new());
    let mut m = Mesh::default();
    let mut cache = std::collections::HashMap::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let f = |it: &mut std::str::SplitWhitespace| -> f32 { it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0) };
        match it.next() {
            Some("v") => p.push(v3(f(&mut it), f(&mut it), f(&mut it)) * scale),
            Some("vn") => n.push(v3(f(&mut it), f(&mut it), f(&mut it))),
            Some("vt") => t.push([f(&mut it), f(&mut it)]),
            Some("f") => {
                // OBJ indexes are 1-based, or relative to the vertices seen
                // at this face. Resolve before caching so repeated negative
                // tokens after new vertices do not alias an earlier face.
                let parsed: Option<Vec<_>> = it.map(|corner| {
                    let mut parts=corner.split('/');
                    let index=|text:&str,len:usize|->Option<usize>{
                        let raw=text.parse::<i64>().ok()?;
                        let i=if raw<0 {(len as i64).checked_add(raw)?}else{raw.checked_sub(1)?};
                        (i>=0 && (i as usize)<len).then_some(i as usize)
                    };
                    let pi=index(parts.next()?,p.len())?;
                    let optional=|text:Option<&str>,len:usize|->Option<Option<usize>>{
                        match text {None|Some("")=>Some(None),Some(text)=>Some(Some(index(text,len)?))}
                    };
                    let ti=optional(parts.next(),t.len())?;
                    let ni=optional(parts.next(),n.len())?;
                    if parts.next().is_some(){return None;}
                    Some((pi,ti,ni))
                }).collect();
                let Some(parsed)=parsed else {continue;};
                let ids:Vec<u32>=parsed.into_iter().map(|(pi,ti,ni)|{
                    *cache.entry((pi,ti,ni)).or_insert_with(||{
                        m.positions.push(p[pi]);
                        m.uvs.push(ti.map(|i|t[i]).unwrap_or([0.,0.]));
                        m.normals.push(ni.map(|i|n[i]).unwrap_or(Vec3::ZERO));
                        (m.positions.len()-1) as u32
                    })
                }).collect();
                for k in 1..ids.len().saturating_sub(1) {
                    m.indices.push([ids[0], ids[k], ids[k + 1]]);
                }
            }
            _ => {}
        }
    }
    // Faceted normals where the file has none.
    for tri in m.indices.clone() {
        let [a, b, c] = tri.map(|i| m.positions[i as usize]);
        let fnorm = (b - a).cross(c - a).normalize();
        for i in tri {
            if m.normals[i as usize] == Vec3::ZERO {
                m.normals[i as usize] = fnorm;
            }
        }
    }
    m
}

fn append_mesh(dst: &mut Mesh, src: &Mesh) {
    let base = dst.positions.len() as u32;
    dst.positions.extend_from_slice(&src.positions);
    dst.normals.extend_from_slice(&src.normals);
    dst.uvs.extend_from_slice(&src.uvs);
    for &[a, b, c] in &src.indices {
        dst.indices.push([base + a, base + b, base + c]);
    }
}

/// Sweeps a rounded rectangle with a custom `(outward_offset, y, normal_out, normal_y)`
/// profile, capped top and bottom.
fn swept_slab(
    half_w: f32,
    half_d: f32,
    corner_r: f32,
    corner_segs: usize,
    profile: &[(f32, f32, f32, f32)],
    cap_bottom: bool,
    cap_top: bool,
) -> Mesh {
    let outline = rounded_rect(half_w, half_d, corner_r.min(half_w * 0.95).min(half_d * 0.95), corner_segs);
    sweep_outline(&outline, (half_w, half_d), profile, cap_bottom, cap_top)
}

fn sweep_outline(
    outline: &[(Vec3, Vec3)],
    extent: (f32, f32),
    profile: &[(f32, f32, f32, f32)],
    cap_bottom: bool,
    cap_top: bool,
) -> Mesh {
    let mut mesh = Mesh::default();
    let rows = profile.len() as u32;
    for (p, n) in outline {
        for &(o, y, no, ny) in profile {
            let pos = *p + *n * o + v3(0.0, y, 0.0);
            mesh.vertex(pos, *n * no + v3(0.0, ny, 0.0), [0.0, 0.0]);
        }
    }
    let count = outline.len() as u32;
    for i in 0..count {
        let j = (i + 1) % count;
        for r in 0..rows - 1 {
            let (a, b, c, e) = (i * rows + r, j * rows + r, j * rows + r + 1, i * rows + r + 1);
            mesh.indices.push([a, e, b]);
            mesh.indices.push([b, e, c]);
        }
    }
    if cap_bottom {
        let &(o0, y0, _, _) = profile.first().unwrap();
        cap(&mut mesh, outline, -o0, y0, false, extent);
    }
    if cap_top {
        let &(o1, y1, _, _) = profile.last().unwrap();
        cap(&mut mesh, outline, -o1, y1, true, extent);
    }
    mesh
}

fn rounded_box(
    center: Vec3,
    w: f32,
    h: f32,
    d: f32,
    corner_r: f32,
    bevel_r: f32,
    corner_segs: usize,
) -> Mesh {
    let b = bevel_r.min(h * 0.45).min(w * 0.45).min(d * 0.45);
    let mut profile = Vec::new();
    for s in 0..=4 {
        let a = (-90.0 + 90.0 * s as f32 / 4.0f32).to_radians();
        profile.push((-b + b * a.cos(), b + b * a.sin(), a.cos(), a.sin()));
    }
    for s in 0..=4 {
        let a = (90.0 * s as f32 / 4.0f32).to_radians();
        profile.push((-b + b * a.cos(), h - b + b * a.sin(), a.cos(), a.sin()));
    }
    let m = swept_slab(w * 0.5, d * 0.5, corner_r, corner_segs, &profile, true, true);
    m.transformed(|p| p + v3(center.x, center.y - h * 0.5, center.z), |n| n)
}

mod key_print;

/// Millimetre-proportioned 14-inch MacBook Pro (312.6 × 221.2 × 15.5 mm),
/// resting on its four feet at y = 0 with the display opened to 108°.
pub struct MacBookPro {
    pub chassis: Mesh,
    pub rubber: Mesh,
    pub dark_trim: Mesh,
    pub keycaps: Mesh,
    pub legends: Mesh,
    pub trackpad: Mesh,
    pub glass: Mesh,
    pub display: Mesh,
    pub lens: Mesh,
}

pub fn macbook_pro() -> MacBookPro {
    let (w, d) = (312.6f32, 221.2f32);
    let corner = 13.5f32;
    let base_top = 11.4f32;

    // 1. Sculpted unibody lower deck: rounded lower belly sweeping into crisp vertical walls.
    let mut base_profile: Vec<(f32, f32, f32, f32)> = Vec::new();
    // Curved lower belly from y=1.6 (inset 6.5 mm) to y=6.0 (full width).
    let belly_steps = 8;
    for s in 0..=belly_steps {
        let u = s as f32 / belly_steps as f32;
        let a = (-90.0 + 90.0 * u).to_radians();
        let ox = -6.5 + 6.5 * a.cos();
        let oy = 1.6 + 4.4 * (1.0 + a.sin());
        let nx = a.cos() / 6.5;
        let ny = a.sin() / 4.4;
        let nl = (nx * nx + ny * ny).sqrt().max(1e-5);
        base_profile.push((ox, oy, nx / nl, ny / nl));
    }
    // Crisp 0.45 mm top micro-bevel up to y=11.4.
    let tb = 0.45f32;
    for s in 0..=4 {
        let a = (90.0 * s as f32 / 4.0f32).to_radians();
        base_profile.push((-tb + tb * a.cos(), base_top - tb + tb * a.sin(), a.cos(), a.sin()));
    }
    // Add vertices along the front straight so the thumb recess is part of
    // the metal. The top cap and the rolled edge share the same outline.
    let mut outline = rounded_rect(w * 0.5, d * 0.5, corner, 24);
    let front = outline.windows(2).position(|p| p[0].0.x > 0. && p[1].0.x < 0.).unwrap() + 1;
    outline.splice(front..front, (-36..=36).rev().map(|x| {
        (v3(x as f32, 0., d * 0.5), v3(0., 0., 1.))
    }));
    base_profile.insert(belly_steps + 1, (0., base_top - 2.8, 1., 0.));
    let mut chassis = sweep_outline(&outline, (w * 0.5, d * 0.5), &base_profile, true, true);
    for (p, n) in chassis.positions.iter_mut().zip(&mut chassis.normals) {
        if p.z < d * 0.5 - 0.5 || p.y <= base_top - 2.8 { continue; }
        let t = ((35. - p.x.abs()) / 9.).clamp(0., 1.);
        let depth = 2.6 * t * t * (3. - 2. * t);
        let rise = ((p.y - base_top + 2.8) / 2.35).min(1.);
        p.z -= depth * rise;
        n.x -= n.z * 2.6 * 6. * t * (1. - t) * p.x.signum() * rise / 9.;
        n.y += n.z * depth / 2.35;
        *n = n.normalize();
    }

    // 2. Four dark rubber feet resting on y = 0.
    let mut rubber = Mesh::default();
    for &sx in &[-1.0f32, 1.0] {
        for &sz in &[-1.0f32, 1.0] {
            let (side, _) = cylinder(v3(sx * 124.0, 0.0, sz * 80.0), 10.2, 2.0, 32);
            append_mesh(&mut rubber, &side);
        }
    }

    // 3. Dark anodized accents: hinge barrel, front thumb notch, side ports, keyboard well, speaker grilles.
    let mut dark_trim = Mesh::default();
    // Rear clutch hinge bar.
    append_mesh(&mut dark_trim, &rounded_box(v3(0.0, 11.2, -104.5), 196.0, 4.6, 9.2, 2.0, 1.4, 8));
    // Left flank ports: MagSafe 3, 2× Thunderbolt/USB-C, 3.5 mm audio jack.
    append_mesh(&mut dark_trim, &rounded_box(v3(-w * 0.5 + 0.35, 8.3, -58.0), 1.0, 3.0, 14.5, 0.45, 0.25, 4));
    append_mesh(&mut dark_trim, &rounded_box(v3(-w * 0.5 + 0.35, 8.3, -36.0), 1.0, 2.6, 8.8, 0.45, 0.25, 4));
    append_mesh(&mut dark_trim, &rounded_box(v3(-w * 0.5 + 0.35, 8.3, -19.0), 1.0, 2.6, 8.8, 0.45, 0.25, 4));
    append_mesh(&mut dark_trim, &rounded_box(v3(-w * 0.5 + 0.35, 8.3, -2.0), 1.0, 3.2, 3.2, 0.45, 0.3, 6));
    // Right flank ports: HDMI, Thunderbolt/USB-C, SDXC slot.
    append_mesh(&mut dark_trim, &rounded_box(v3(w * 0.5 - 0.35, 8.3, -46.0), 1.0, 3.6, 14.2, 0.45, 0.25, 4));
    append_mesh(&mut dark_trim, &rounded_box(v3(w * 0.5 - 0.35, 8.3, -23.0), 1.0, 2.6, 8.8, 0.45, 0.25, 4));
    append_mesh(&mut dark_trim, &rounded_box(v3(w * 0.5 - 0.35, 8.3, 6.0), 1.0, 2.0, 24.0, 0.45, 0.2, 4));

    // Recessed matte black keyboard well plate sitting flush on the top deck.
    append_mesh(&mut dark_trim, &rounded_box(v3(0.0, base_top + 0.12, -32.0), 258.0, 0.36, 105.0, 4.5, 0.12, 10));
    // Flat apertures avoid shiny raised ribs on the two speaker grilles.
    let hole = cylinder(Vec3::ZERO, 0.28, 0.02, 6).1;
    for side in [-1., 1.] {
        for row in 0..94 {
            for col in 0..11 {
                let x = side * 141.0 + (col - 5) as f32 * 1.05 + (row % 2) as f32 * 0.525;
                let z = -81.0 + row as f32 * 1.05;
                append_mesh(&mut dark_trim, &hole.transformed(|p| p + v3(x, base_top, z), |n| n));
            }
        }
    }
    // Hairline recessed dark border framing the Force Touch glass trackpad (non-overlapping).
    append_mesh(&mut dark_trim, &rounded_box(v3(0.0, base_top + 0.04, 63.5), 130.0, 0.08, 82.0, 4.7, 0.02, 12));

    // 4. Sculpted 6-row MacBook Pro keyboard keycaps (real ANSI proportions + inverted-T arrows + Touch ID ring).
    let mut keycaps = Mesh::default();
    let kb_left = -125.5f32;
    let kb_width = 251.0f32;
    let key_gap = 1.9f32;
    let key_h = 1.0f32;
    let mut legends = Mesh::default();
    let ink_y = base_top + 0.30 + key_h + 0.02;
    let labels: &[&[&str]] = &[
        &["ESC", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", ""],
        &["`", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "=", "DELETE"],
        &["TAB", "Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P", "[", "]", r"\"],
        &["CAPS LOCK", "A", "S", "D", "F", "G", "H", "J", "K", "L", ";", "'", "RETURN"],
        &["SHIFT", "Z", "X", "C", "V", "B", "N", "M", ",", ".", "/", "SHIFT"],
    ];
    let key_y = base_top + 0.30 + key_h * 0.5;
    let rows: &[(f32, f32, &[f32])] = &[
        // (z_center, row_depth, relative key widths)
        (-74.5, 13.8, &[1.55, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]), // Fn + Touch ID
        (-57.5, 15.2, &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.55]), // Numbers + Delete
        (-40.5, 15.2, &[1.55, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]), // Tab + QWERTY
        (-23.5, 15.2, &[1.80, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.75]),      // Caps + ASDF + Return
        (-6.5,  15.2, &[2.30, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.25]),           // Shift + ZXCV + Shift
    ];
    for (&(zc, rd, widths), row) in rows.iter().zip(labels) {
        debug_assert_eq!(widths.len(), row.len());
        let sum: f32 = widths.iter().sum();
        let total_gaps = key_gap * (widths.len() - 1) as f32;
        let unit = (kb_width - total_gaps) / sum;
        let mut x = kb_left;
        for (idx, &wu) in widths.iter().enumerate() {
            let kw = wu * unit;
            let cx = x + kw * 0.5;
            append_mesh(&mut keycaps, &rounded_box(v3(cx, key_y, zc), kw, key_h, rd, 1.65, 0.38, 5));
            // Touch ID circular metallic ring on top-right key.
            if zc < -70.0 && idx + 1 == widths.len() {
                let (ring, _) = cylinder(v3(cx, ink_y - 0.06, zc), 4.9, 0.10, 32);
                append_mesh(&mut chassis, &ring);
                append_mesh(&mut dark_trim, &cylinder(v3(cx, ink_y, zc), 4.55, 0.07, 32).1);
            } else {
                let text = row[idx];
                let height = if text.len() > 1 { 2.35 } else { 3.9 };
                key_print::label(&mut legends, v3(cx, ink_y, zc), text, height);
            }
            x += kw + key_gap;
        }
    }
    // Bottom modifier + Spacebar + inverted-T arrows row (z = +10.5).
    let bot_z = 10.5f32;
    let bot_d = 15.2f32;
    let bot_widths: &[f32] = &[1.0, 1.0, 1.0, 1.3, 5.2, 1.3, 1.0, 1.0, 1.0, 1.0];
    let bot_sum: f32 = bot_widths.iter().sum();
    let bot_unit = (kb_width - key_gap * (bot_widths.len() - 1) as f32) / bot_sum;
    let mut bx = kb_left;
    for (idx, &wu) in bot_widths.iter().enumerate() {
        let kw = wu * bot_unit;
        let cx = bx + kw * 0.5;
        let bottom = ["FN", "CTRL", "OPT", "CMD", "", "CMD", "OPT", "←", "↓", "→"];
        if idx >= 7 {
            key_print::label(&mut legends, v3(cx, ink_y, bot_z + 4.1), bottom[idx], 2.6);
            if idx == 8 {
                key_print::label(&mut legends, v3(cx, ink_y, bot_z - 4.1), "↑", 2.6);
            }
        } else if idx != 4 {
            key_print::label(&mut legends, v3(cx, ink_y, bot_z + 3.1), bottom[idx], 2.35);
        }
        if idx == 7 || idx == 9 {
            // Left & right arrows (half-height aligned to bottom).
            let ah = (bot_d - key_gap * 0.7) * 0.5;
            append_mesh(&mut keycaps, &rounded_box(v3(cx, key_y, bot_z + (bot_d - ah) * 0.5), kw, key_h, ah, 1.0, 0.3, 4));
        } else if idx == 8 {
            // Up & down stacked half-height arrows.
            let ah = (bot_d - key_gap * 0.7) * 0.5;
            append_mesh(&mut keycaps, &rounded_box(v3(cx, key_y, bot_z - (bot_d - ah) * 0.5), kw, key_h, ah, 1.0, 0.3, 4));
            append_mesh(&mut keycaps, &rounded_box(v3(cx, key_y, bot_z + (bot_d - ah) * 0.5), kw, key_h, ah, 1.0, 0.3, 4));
        } else {
            append_mesh(&mut keycaps, &rounded_box(v3(cx, key_y, bot_z), kw, key_h, bot_d, 1.2, 0.35, 4));
        }
        bx += kw + key_gap;
    }

    // 5. Force Touch etched glass trackpad seated cleanly above its hairline border.
    let trackpad = rounded_box(v3(0.0, base_top + 0.16, 63.5), 129.0, 0.16, 81.0, 4.2, 0.06, 12);

    // 6. Ultra-thin Display Lid built flat in XZ then hinged upright to 108° open angle.
    let (lid_w, lid_d, lid_t) = (w, 214.0f32, 3.8f32);
    let mut lid_profile: Vec<(f32, f32, f32, f32)> = Vec::new();
    let lb = 1.3f32;
    for s in 0..=6 {
        let a = (-90.0 + 90.0 * s as f32 / 6.0f32).to_radians();
        lid_profile.push((-lb + lb * a.cos(), lb + lb * a.sin(), a.cos(), a.sin()));
    }
    let ft = 0.55f32;
    for s in 0..=4 {
        let a = (90.0 * s as f32 / 4.0f32).to_radians();
        lid_profile.push((-ft + ft * a.cos(), lid_t - ft + ft * a.sin(), a.cos(), a.sin()));
    }
    let lid_shell_local = swept_slab(lid_w * 0.5, lid_d * 0.5, corner, 24, &lid_profile, true, false);
    let lid_outline = rounded_rect(lid_w * 0.5, lid_d * 0.5, corner, 24);
    let mut glass_local = Mesh::default();
    cap(&mut glass_local, &lid_outline, ft, lid_t + 0.01, true, (lid_w * 0.5, lid_d * 0.5));

    // Active Liquid Retina XDR panel (299 × 194.5 mm, thin 5 mm top/side bezel, 14.5 mm chin).
    let (scr_w, scr_d) = (299.0f32, 194.5f32);
    let scr_z_shift = -4.75f32; // shifted slightly toward top edge (-z) for realistic chin
    let scr_outline = rounded_rect(scr_w * 0.5, scr_d * 0.5, 6.2, 16);
    let mut display_local = Mesh::default();
    cap(&mut display_local, &scr_outline, 0.0, lid_t + 0.04, true, (scr_w * 0.5, scr_d * 0.5));
    let display_local = display_local.transformed(|p| p + v3(0.0, 0.0, scr_z_shift), |n| n);

    // MacBook Pro top-center camera notch + tiny sapphire lens.
    let notch_z = scr_z_shift - scr_d * 0.5 + 3.4;
    let notch_local = rounded_box(v3(0.0, lid_t + 0.07, notch_z), 35.0, 0.08, 6.8, 1.8, 0.03, 6);
    append_mesh(&mut glass_local, &notch_local);
    let lens_local = cylinder(v3(0.0, lid_t + 0.08, notch_z), 1.35, 0.08, 24).1;

    // Hinge transform: shift lid so bottom edge sits at z=0, tilt +72° around X (108° open),
    // and seat cleanly onto the rear hinge axis (0, 11.4, -104.5).
    let open_angle = 72.0f32.to_radians();
    let hinge_at = v3(0.0, base_top + 0.2, -104.5);
    let place_lid = |m: &Mesh| -> Mesh {
        m.transformed(
            |p| (p + v3(0.0, -lid_t * 0.5, -lid_d * 0.5)).rotate_x(open_angle) + hinge_at,
            |n| n.rotate_x(open_angle),
        )
    };
    append_mesh(&mut chassis, &place_lid(&lid_shell_local));
    let glass = place_lid(&glass_local);
    let display = place_lid(&display_local);
    let lens = place_lid(&lens_local);

    MacBookPro { chassis, rubber, dark_trim, keycaps, legends, trackpad, glass, display, lens }
}

#[cfg(test)]
mod robustness_tests {
    use super::*;
    #[test]
    fn raised_cylinder_cap_is_flat_and_meets_the_rim() {
        for h in [-0.2, 0.2] {
            let (_, cap) = cylinder(v3(3., 12., -4.), 2., h, 16);
            assert!(cap.positions.iter().all(|p| p.y == 12. + h));
        }
    }

    #[test]
    fn laptop_legends_clear_the_keycaps() {
        let laptop = macbook_pro();
        let (_, top) = laptop.keycaps.bounds();
        let (low, high) = laptop.legends.bounds();
        assert!(low.y > top.y && high.y - top.y < 0.05);
        assert!(laptop.legends.indices.len() > 500);
    }

    #[test]
    fn malformed_obj_indices_skip_only_the_broken_face() {
        let vertices="v 0 0 0\nv 1 0 0\nv 0 1 0\n";
        for face in ["f 0 1 2","f 1 2 99","f -99 -2 -1","f 1/99 2/99 3/99","f 1//99 2//99 3//99"] {
            let m=load_obj(&format!("{vertices}{face}\nf 1 2 3"),1.);
            assert_eq!(m.indices.len(),1,"{face}");
            assert!(m.normals.iter().all(|n|(n.length()-1.).abs()<1e-6));
        }
    }
    #[test]
    fn relative_obj_indices_follow_each_faces_current_vertex_count() {
        let m=load_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nf -3 -2 -1\nv 0 0 1\nf -3 -2 -1",1.);
        assert_eq!(m.indices.len(),2);
        let last=m.indices[1][2] as usize;
        assert_eq!(m.positions[last],v3(0.,0.,1.));
    }
}
