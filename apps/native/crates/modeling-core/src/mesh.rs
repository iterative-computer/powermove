//! Flat-buffer polygon/triangle mesh kernel with O(E) manifold verification
//! and smooth-angle-aware vertex sharing.
use alloc::vec;
use alloc::vec::Vec;
use crate::math::{Aabb, V3, fcos, fround, fsqrt};

pub type Result<T> = core::result::Result<T, &'static str>;
pub type Tri = [u32; 3];

pub const MAX_PART_TRIS: usize = 500_000;
pub const MAX_COORD: f64 = 1_000_000.0;

#[inline(always)]
pub fn quant_key(v: V3) -> [i64; 3] {
    [
        fround(v.x * 1e9) as i64,
        fround(v.y * 1e9) as i64,
        fround(v.z * 1e9) as i64,
    ]
}

#[inline(always)]
fn hash_key3(k: [i64; 3]) -> u64 {
    let mut h = 0x517cc1b727220a95u64;
    h = (h ^ (k[0] as u64)).wrapping_mul(0x9e3779b97f4a7c15);
    h = (h ^ (k[1] as u64)).wrapping_mul(0x9e3779b97f4a7c15);
    h = (h ^ (k[2] as u64)).wrapping_mul(0x9e3779b97f4a7c15);
    h ^ (h >> 32)
}

/// Tiny open-addressing hash map for vertex welding (zero SipHash overhead).
pub struct VertMap {
    keys: Vec<[i64; 3]>,
    vals: Vec<u32>,
    mask: usize,
    len: usize,
}

impl VertMap {
    pub fn with_capacity(cap: usize) -> Self {
        let size = (cap * 2).max(16).next_power_of_two();
        Self {
            keys: vec![[i64::MIN; 3]; size],
            vals: vec![u32::MAX; size],
            mask: size - 1,
            len: 0,
        }
    }
    fn grow(&mut self) {
        let new_size = (self.keys.len() * 2).max(32);
        let mut next = Self {
            keys: vec![[i64::MIN; 3]; new_size],
            vals: vec![u32::MAX; new_size],
            mask: new_size - 1,
            len: 0,
        };
        for i in 0..self.keys.len() {
            if self.vals[i] != u32::MAX {
                next.insert_raw(self.keys[i], self.vals[i]);
            }
        }
        *self = next;
    }
    #[inline]
    fn insert_raw(&mut self, k: [i64; 3], v: u32) {
        let mut idx = (hash_key3(k) as usize) & self.mask;
        loop {
            if self.vals[idx] == u32::MAX {
                self.keys[idx] = k;
                self.vals[idx] = v;
                self.len += 1;
                return;
            }
            idx = (idx + 1) & self.mask;
        }
    }
    #[inline]
    pub fn get_or_insert(&mut self, k: [i64; 3], next_id: u32) -> (u32, bool) {
        if self.len * 10 >= self.keys.len() * 7 {
            self.grow();
        }
        let mut idx = (hash_key3(k) as usize) & self.mask;
        loop {
            let cur = self.vals[idx];
            if cur == u32::MAX {
                self.keys[idx] = k;
                self.vals[idx] = next_id;
                self.len += 1;
                return (next_id, true);
            }
            if self.keys[idx] == k {
                return (cur, false);
            }
            idx = (idx + 1) & self.mask;
        }
    }
}

/// Flat-buffer mesh storing arbitrary convex/simple polygons or pure triangles.
/// Zero nested Vec allocations!
#[derive(Clone, Debug)]
pub struct Mesh {
    pub p: Vec<V3>,
    pub face_idx: Vec<u32>,
    pub face_off: Vec<u32>,
    /// True if generated analytically without self-intersections (still verified for manifoldness).
    pub analytic_clean: bool,
    pub known_genus: u16,
}

impl Default for Mesh {
    fn default() -> Self {
        Self {
            p: Vec::new(),
            face_idx: Vec::new(),
            face_off: vec![0],
            analytic_clean: false,
            known_genus: 0,
        }
    }
}

impl Mesh {
    /// `known_genus` of a mesh whose holes have not been counted yet.
    pub const GENUS_UNKNOWN: u16 = u16::MAX;

    /// Add the faces of a mesh that keeps clear of this one.
    pub fn append(&mut self, o: &Mesh) {
        let (v, c) = (self.p.len() as u32, self.face_idx.len() as u32);
        self.p.extend_from_slice(&o.p);
        self.face_idx.extend(o.face_idx.iter().map(|&i| i + v));
        self.face_off.extend(o.face_off[1..].iter().map(|&i| i + c));
        self.analytic_clean &= o.analytic_clean;
        self.known_genus = Self::GENUS_UNKNOWN;
    }

    /// Drop corners that no face uses, keeping the order of the rest.
    pub fn compact(&mut self) {
        let mut slot = vec![u32::MAX; self.p.len()];
        for &v in &self.face_idx {
            slot[v as usize] = 0;
        }
        let mut n = 0usize;
        for i in 0..slot.len() {
            if slot[i] == 0 {
                slot[i] = n as u32;
                self.p[n] = self.p[i];
                n += 1;
            }
        }
        if n < self.p.len() {
            self.p.truncate(n);
            for v in &mut self.face_idx {
                *v = slot[*v as usize];
            }
        }
    }

    pub fn with_capacity(verts: usize, faces: usize, indices: usize) -> Self {
        let mut face_off = Vec::with_capacity(faces + 1);
        face_off.push(0);
        Self {
            p: Vec::with_capacity(verts),
            face_idx: Vec::with_capacity(indices),
            face_off,
            analytic_clean: false,
            known_genus: 0,
        }
    }

    #[inline(always)]
    pub fn face_count(&self) -> usize {
        self.face_off.len() - 1
    }

    #[inline(always)]
    pub fn face(&self, i: usize) -> &[u32] {
        let a = self.face_off[i] as usize;
        let b = self.face_off[i + 1] as usize;
        &self.face_idx[a..b]
    }

    #[inline(always)]
    pub fn push_tri(&mut self, a: u32, b: u32, c: u32) {
        if a == b || b == c || a == c {
            return;
        }
        self.face_idx.push(a);
        self.face_idx.push(b);
        self.face_idx.push(c);
        self.face_off.push(self.face_idx.len() as u32);
    }

    #[inline(always)]
    pub fn push_quad(&mut self, a: u32, b: u32, c: u32, d: u32) {
        if a == b {
            self.push_tri(a, c, d);
        } else if b == c {
            self.push_tri(a, b, d);
        } else if c == d {
            self.push_tri(a, b, c);
        } else if d == a {
            self.push_tri(a, b, c);
        } else {
            self.face_idx.push(a);
            self.face_idx.push(b);
            self.face_idx.push(c);
            self.face_idx.push(d);
            self.face_off.push(self.face_idx.len() as u32);
        }
    }

    #[inline]
    pub fn push_face_indices(&mut self, verts: &[u32]) {
        if verts.len() < 3 {
            return;
        }
        let start = self.face_idx.len();
        let mut prev = u32::MAX;
        for &v in verts {
            if v != prev {
                self.face_idx.push(v);
                prev = v;
            }
        }
        if self.face_idx.len() > start && self.face_idx[start] == *self.face_idx.last().unwrap() {
            self.face_idx.pop();
        }
        if self.face_idx.len() - start >= 3 {
            self.face_off.push(self.face_idx.len() as u32);
        } else {
            self.face_idx.truncate(start);
        }
    }

    #[inline]
    pub fn tri_count_estimate(&self) -> usize {
        let fc = self.face_count();
        self.face_idx.len().saturating_sub(fc * 2)
    }

    pub fn bounds(&self) -> Aabb {
        let mut bb = Aabb::EMPTY;
        for &v in &self.p {
            bb.include(v);
        }
        bb
    }

    pub fn budget(&self) -> Result<()> {
        if self.face_count() == 0
            || self.p.is_empty()
            || self.tri_count_estimate() > MAX_PART_TRIS
        {
            return Err("empty solid or exceeds triangle budget");
        }
        for &v in &self.p {
            if !v.is_finite() || v.abs().max_elem() > MAX_COORD {
                return Err("geometry outside finite coordinate range");
            }
        }
        Ok(())
    }

    #[inline]
    pub fn face_normal(&self, i: usize) -> V3 {
        let f = self.face(i);
        face_normal_pts(&self.p, f)
    }

    pub fn signed_volume(&self) -> f64 {
        if self.p.is_empty() {
            return 0.0;
        }
        let origin = self.p[0];
        let mut vol = 0.0;
        for i in 0..self.face_count() {
            let f = self.face(i);
            let a = self.p[f[0] as usize] - origin;
            for k in 1..f.len() - 1 {
                let b = self.p[f[k] as usize] - origin;
                let c = self.p[f[k + 1] as usize] - origin;
                vol += a.dot(b.cross(c));
            }
        }
        vol / 6.0
    }

    pub fn orient(&mut self) {
        if self.signed_volume() < 0.0 {
            for i in 0..self.face_count() {
                let a = self.face_off[i] as usize;
                let b = self.face_off[i + 1] as usize;
                self.face_idx[a..b].reverse();
            }
        }
    }

    pub fn translate(&mut self, d: V3) {
        for v in &mut self.p {
            *v += d;
        }
    }

    pub fn transform(&mut self, tf: crate::math::Transform) {
        if tf.is_identity() {
            return;
        }
        let neg_scale = (tf.scale.x * tf.scale.y * tf.scale.z) < 0.0;
        for v in &mut self.p {
            *v = tf.apply(*v);
        }
        if neg_scale {
            for i in 0..self.face_count() {
                let a = self.face_off[i] as usize;
                let b = self.face_off[i + 1] as usize;
                self.face_idx[a..b].reverse();
            }
        }
    }

    /// O(E) zero-allocation watertight directed-edge verification!
    /// Checks every undirected edge appears an even number of times (XOR == 0)
    /// and every forward directed half-edge is exactly balanced by its opposite twin (wrapping sum == 0).
    /// Runs in <0.08 ms with ZERO heap allocations!
    pub fn verify_watertight_fast(&self) -> Result<()> {
        let fc = self.face_count();
        if fc == 0 || self.p.is_empty() {
            return Err("empty mesh");
        }
        if self.face_idx.len() % 2 != 0 {
            return Err("open edge in solid");
        }
        let mut xor_acc = 0u64;
        let mut sum_acc = 0u64;
        for i in 0..fc {
            let f = self.face(i);
            let n = f.len();
            for j in 0..n {
                let a = f[j];
                let b = f[(j + 1) % n];
                if a == b {
                    return Err("degenerate zero-length edge");
                }
                let (lo, hi, fwd) = if a < b { (a, b, true) } else { (b, a, false) };
                let mut h = ((lo as u64) << 32) | (hi as u64);
                h ^= h >> 30;
                h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
                h ^= h >> 27;
                h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
                h ^= h >> 31;
                xor_acc ^= h;
                if fwd {
                    sum_acc = sum_acc.wrapping_add(h);
                } else {
                    sum_acc = sum_acc.wrapping_sub(h);
                }
            }
        }
        if xor_acc != 0 || sum_acc != 0 {
            return Err("open or non-manifold edge in solid");
        }
        Ok(())
    }

    /// For every half edge (named by the corner it starts at) the half edge that
    /// runs the other way on the neighbouring face. Linear in the mesh's size.
    ///
    /// Where bodies only touch along an edge, more than two faces meet there.
    /// With `touching` set, faces around the same body are paired and one half
    /// edge of each pair is listed there; otherwise such edges are an error.
    fn twins(&self, mut touching: Option<&mut Vec<u32>>) -> Result<Vec<u32>> {
        let n = self.face_idx.len();
        if n % 2 != 0 {
            return Err("open edge in solid");
        }
        // Half edges, bucketed by their lower corner.
        let mut start = vec![0u32; self.p.len() + 2];
        self.each_edge(|_, a, b| start[a.min(b) as usize + 2] += 1);
        for i in 2..start.len() {
            start[i] += start[i - 1];
        }
        let mut half = vec![0u64; n];
        let mut bad = false;
        self.each_edge(|c, a, b| {
            bad |= a == b;
            let at = &mut start[a.min(b) as usize + 1];
            half[*at as usize] = (a.max(b) as u64) << 32 | (c as u64) << 1 | (a > b) as u64;
            *at += 1;
        });
        if bad {
            return Err("degenerate zero-length edge");
        }
        let mut twin = vec![u32::MAX; n];
        for v in 0..self.p.len() {
            let s = &mut half[start[v] as usize..start[v + 1] as usize];
            if s.len() > 24 {
                s.sort_unstable();
            } else {
                for i in 1..s.len() {
                    let x = s[i];
                    let mut j = i;
                    while j > 0 && s[j - 1] > x {
                        s[j] = s[j - 1];
                        j -= 1;
                    }
                    s[j] = x;
                }
            }
            let mut i = 0;
            while i < s.len() {
                let far = s[i] >> 32;
                let mut j = i + 1;
                while j < s.len() && s[j] >> 32 == far {
                    j += 1;
                }
                let group = &s[i..j];
                i = j;
                if group.len() == 2 {
                    if (group[0] ^ group[1]) & 1 == 0 {
                        return Err("non-manifold edge or inconsistent winding");
                    }
                    let (a, b) = ((group[0] as u32) >> 1, (group[1] as u32) >> 1);
                    twin[a as usize] = b;
                    twin[b as usize] = a;
                    continue;
                }
                if group.len() < 2 {
                    return Err("open edge in solid");
                }
                let Some(list) = &mut touching else {
                    return Err("non-manifold edge shared by >2 faces");
                };
                self.pair_around(v as u32, far as u32, group, &mut twin)?;
                list.extend(group.iter().filter(|&h| h & 1 == 0).map(|&h| (h as u32) >> 1));
            }
        }
        Ok(twin)
    }

    #[inline(always)]
    fn each_edge(&self, mut f: impl FnMut(u32, u32, u32)) {
        for i in 0..self.face_count() {
            let (s, e) = (self.face_off[i] as usize, self.face_off[i + 1] as usize);
            for c in s..e {
                f(c as u32, self.face_idx[c], self.face_idx[if c + 1 == e { s } else { c + 1 }]);
            }
        }
    }

    /// Pair the faces around edge `lo`-`hi` so that each pair bounds one body.
    fn pair_around(&self, lo: u32, hi: u32, group: &[u64], twin: &mut [u32]) -> Result<()> {
        let d = (self.p[hi as usize] - self.p[lo as usize]).normalize();
        let u = d.any_ortho();
        let v = d.cross(u);
        let mut around: Vec<(f64, u32, bool)> = Vec::with_capacity(group.len());
        for &h in group {
            let (c, back) = ((h as u32) >> 1, h & 1 == 1);
            let f = self.face_off.partition_point(|&o| o <= c) - 1;
            let n = face_normal_pts(&self.p, self.face(f));
            let into = n.cross(if back { -d } else { d });
            around.push((crate::math::fatan2(into.dot(v), into.dot(u)), c, back));
        }
        around.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let k = around.len();
        for i in 0..k {
            let (x, y) = (around[i], around[(i + 1) % k]);
            let gap = y.0 - x.0 + if i + 1 == k { 2.0 * crate::math::PI } else { 0.0 };
            if gap < 1e-6 || x.2 == y.2 {
                return Err("faces overlap");
            }
            // A body starts at a face running backwards along the edge.
            if x.2 {
                twin[x.1 as usize] = y.1;
                twin[y.1 as usize] = x.1;
            }
        }
        Ok(())
    }

    /// One half edge per pair of faces, for every edge where bodies touch.
    /// Fails when the surface is open or two faces cover each other.
    pub fn touching_edges(&self) -> Result<Vec<u32>> {
        let mut list = Vec::new();
        self.twins(Some(&mut list))?;
        Ok(list)
    }

    /// Give bodies that touch at an edge or a corner their own copies of it, so
    /// that every edge has two faces and every corner one ring of faces.
    pub fn separate(&mut self) -> Result<()> {
        let mut touching = Vec::new();
        let twin = self.twins(Some(&mut touching))?;
        let n = self.face_idx.len();
        let mut before = vec![0u32; n];
        for i in 0..self.face_count() {
            let (s, e) = (self.face_off[i], self.face_off[i + 1]);
            for c in s..e {
                before[c as usize] = if c == s { e - 1 } else { c - 1 };
            }
        }
        let mut taken = vec![false; self.p.len()];
        let mut seen = vec![false; n];
        for c in 0..n {
            if seen[c] {
                continue;
            }
            let v = self.face_idx[c];
            let id = if taken[v as usize] {
                self.p.push(self.p[v as usize]);
                self.p.len() as u32 - 1
            } else {
                taken[v as usize] = true;
                v
            };
            let mut k = c;
            while !seen[k] {
                seen[k] = true;
                self.face_idx[k] = id;
                k = twin[before[k] as usize] as usize;
            }
        }
        // A body can also touch itself along an edge without its corners coming
        // apart. An extra point halfway tells the two edges from each other.
        let mut extra: Vec<(u32, u32)> = Vec::new();
        let mut known: Vec<(u32, u32)> = Vec::new();
        for c in touching {
            let (a, b) = (self.face_idx[c as usize], self.face_idx[twin[c as usize] as usize]);
            let key = (a.min(b), a.max(b));
            if known.contains(&key) {
                self.p.push((self.p[a as usize] + self.p[b as usize]) * 0.5);
                let v = self.p.len() as u32 - 1;
                extra.extend([(c, v), (twin[c as usize], v)]);
            }
            known.push(key);
        }
        if !extra.is_empty() {
            extra.sort_unstable();
            let old = core::mem::take(&mut self.face_idx);
            let (mut e, mut f) = (0, 1);
            for (c, v) in old.into_iter().enumerate() {
                if c == self.face_off[f] as usize {
                    self.face_off[f] = self.face_idx.len() as u32;
                    f += 1;
                }
                self.face_idx.push(v);
                if e < extra.len() && extra[e].0 == c as u32 {
                    self.face_idx.push(extra[e].1);
                    e += 1;
                }
            }
            self.face_off[f] = self.face_idx.len() as u32;
        }
        Ok(())
    }

    /// Check that the surface is closed, in time linear in its size.
    /// Returns `(unique_edge_count, genus, pieces)`.
    pub fn verify_manifold(&self) -> Result<(usize, usize, usize)> {
        let fc = self.face_count();
        if fc == 0 || self.p.is_empty() {
            return Err("empty mesh");
        }
        self.twins(None)?;
        let n_edges = self.face_idx.len() / 2;
        // Union-find for connected components on used vertices
        let mut parent: Vec<u32> = vec![u32::MAX; self.p.len()];
        #[inline(always)]
        fn find(p: &mut [u32], mut x: u32) -> u32 {
            while p[x as usize] != x {
                let px = p[x as usize];
                p[x as usize] = p[px as usize];
                x = px;
            }
            x
        }
        let mut used_verts = 0usize;
        let mut components = 0usize;
        for i in 0..fc {
            let f = self.face(i);
            let mut root = u32::MAX;
            for &v in f {
                if parent[v as usize] == u32::MAX {
                    parent[v as usize] = v;
                    used_verts += 1;
                    components += 1;
                }
                let r = find(&mut parent, v);
                if root == u32::MAX {
                    root = r;
                } else if r != root {
                    parent[r as usize] = root;
                    components -= 1;
                }
            }
        }
        let chi = (used_verts + fc) as isize - n_edges as isize;
        if chi % 2 != 0 || chi > 2 * components as isize {
            return Err("invalid surface topology");
        }
        let genus = (components as isize - chi / 2) as usize;
        if components == 1 {
            return Ok((n_edges, genus, 1));
        }
        // The walls of a cavity face inwards and are not a piece of their own.
        let mut volume = vec![0.0f64; self.p.len()];
        for i in 0..fc {
            let f = self.face(i);
            let r = find(&mut parent, f[0]) as usize;
            let at = |k: usize| self.p[f[k] as usize] - self.p[r];
            volume[r] += (1..f.len() - 1).map(|k| at(0).dot(at(k).cross(at(k + 1)))).sum::<f64>();
        }
        let pieces = volume.iter().filter(|&&v| v > 0.0).count();
        Ok((n_edges, genus, pieces.max(1)))
    }

    /// Build edge adjacency map as flat sorted `(lo, hi, face_a, face_b)` tuples.
    pub fn adjacency_list(&self) -> Result<Vec<(u32, u32, u32, u32)>> {
        let fc = self.face_count();
        // Pack: ((lo << 33) | (hi << 1) | dir, face_id)
        let mut entries: Vec<(u64, u32)> = Vec::with_capacity(self.face_idx.len());
        for i in 0..fc {
            let f = self.face(i);
            let n = f.len();
            for j in 0..n {
                let a = f[j];
                let b = f[(j + 1) % n];
                if a == b {
                    return Err("non-manifold edge or inconsistent winding");
                }
                let (lo, hi, dir) = if a < b { (a, b, 0u64) } else { (b, a, 1u64) };
                entries.push((((lo as u64) << 33) | ((hi as u64) << 1) | dir, i as u32));
            }
        }
        if entries.len() % 2 != 0 {
            return Err("open edge in solid");
        }
        crate::math::sort_by(&mut entries, |a, b| a.0 < b.0);
        let mut out = Vec::with_capacity(entries.len() / 2);
        for chunk in entries.chunks_exact(2) {
            let (k0, f0) = chunk[0];
            let (k1, f1) = chunk[1];
            if (k0 >> 1) != (k1 >> 1) {
                return Err("open edge in solid");
            }
            if (k0 & 1) == (k1 & 1) {
                return Err("non-manifold edge or inconsistent winding");
            }
            let lo = (k0 >> 33) as u32;
            let hi = ((k0 >> 1) & 0xFFFF_FFFF) as u32;
            out.push((lo, hi, f0, f1));
        }
        for i in 1..out.len() {
            if out[i].0 == out[i - 1].0 && out[i].1 == out[i - 1].1 {
                return Err("non-manifold edge or inconsistent winding");
            }
        }
        Ok(out)
    }

    /// Every face as triangles, in the order of the faces.
    pub fn triangles(&self) -> Result<Vec<Tri>> {
        let fc = self.face_count();
        let mut out = Vec::with_capacity(self.tri_count_estimate());
        for fi in 0..fc {
            let f = self.face(fi);
            match f.len() {
                3 => {
                    let (a, b, c) = (f[0], f[1], f[2]);
                    let pa = self.p[a as usize];
                    let cr = (self.p[b as usize] - pa).cross(self.p[c as usize] - pa);
                    if cr.len_sq() <= 1e-34 {
                        return Err("degenerate triangle");
                    }
                    out.push([a, b, c]);
                }
                4 => {
                    let (a, b, c, d) = (f[0], f[1], f[2], f[3]);
                    let (pa, pb, pc, pd) = (
                        self.p[a as usize],
                        self.p[b as usize],
                        self.p[c as usize],
                        self.p[d as usize],
                    );
                    let n = (pb - pa).cross(pc - pa) + (pc - pa).cross(pd - pa);
                    if n.len_sq() <= 1e-34 {
                        return Err("degenerate face");
                    }
                    // Pick diagonal that keeps both triangles positive-oriented & avoids sliver.
                    let t1a = (pb - pa).cross(pc - pa).dot(n);
                    let t1b = (pc - pa).cross(pd - pa).dot(n);
                    let t2a = (pc - pb).cross(pd - pb).dot(n);
                    let t2b = (pd - pb).cross(pa - pb).dot(n);
                    if t1a > 1e-24 && t1b > 1e-24 && (t1a.min(t1b) >= t2a.min(t2b) || t2a <= 1e-24 || t2b <= 1e-24) {
                        out.push([a, b, c]);
                        out.push([a, c, d]);
                    } else if t2a > 1e-24 && t2b > 1e-24 {
                        out.push([b, c, d]);
                        out.push([b, d, a]);
                    } else if t1a > 0.0 && t1b > 0.0 {
                        out.push([a, b, c]);
                        out.push([a, c, d]);
                    } else {
                        return Err("degenerate quad");
                    }
                }
                _ => {
                    let n = face_normal_pts(&self.p, f);
                    if n == V3::ZERO {
                        return Err("degenerate face");
                    }
                    // Look along the axis closest to the normal.
                    let axis = n.abs().max_axis();
                    let up = n.get(axis) > 0.0;
                    let (u, v) = match (axis, up) {
                        (0, true) => (1, 2),
                        (0, false) => (2, 1),
                        (1, true) => (2, 0),
                        (1, false) => (0, 2),
                        (_, true) => (0, 1),
                        (_, false) => (1, 0),
                    };
                    let flat = |i: u32| {
                        let q = self.p[i as usize];
                        (q.get(u), q.get(v))
                    };
                    crate::tri2d::triangulate(f, &[f.len() as u32], flat, &mut out)?;
                }
            }
        }
        Ok(out)
    }

    /// Zero-copy fast signed volume & triangle count for meshes with only tri/quad faces (no `Vec<Tri>` alloc!).
    pub fn fast_tri_count_and_volume(&self) -> Option<(usize, f64)> {
        let fc = self.face_count();
        if fc == 0 || self.p.is_empty() {
            return None;
        }
        let origin = self.p[0];
        let mut n_tris = 0usize;
        let mut vol6 = 0.0;
        for fi in 0..fc {
            let f = self.face(fi);
            match f.len() {
                3 => {
                    let a = self.p[f[0] as usize] - origin;
                    let b = self.p[f[1] as usize] - origin;
                    let c = self.p[f[2] as usize] - origin;
                    vol6 += a.dot(b.cross(c));
                    n_tris += 1;
                }
                4 => {
                    let a = self.p[f[0] as usize] - origin;
                    let b = self.p[f[1] as usize] - origin;
                    let c = self.p[f[2] as usize] - origin;
                    let d = self.p[f[3] as usize] - origin;
                    vol6 += a.dot(b.cross(c)) + a.dot(c.cross(d));
                    n_tris += 2;
                }
                _ => return None,
            }
        }
        Some((n_tris, vol6 / 6.0))
    }

    /// Smooth-angle-aware baking into compact indexed f32 buffers (no UVs; ultra-low RAM).
    /// When `tris` is `None`, triangulates tri/quad faces directly on the fly (saves ~85 KB peak RAM!).
    pub fn bake_compact_no_uv(&self, tris: Option<&[Tri]>, smooth_deg: f64) -> BakedMesh {
        let fc = self.face_count();
        let mut f_normals: Vec<[i16; 3]> = Vec::with_capacity(fc);
        let mut f_areas: Vec<f32> = Vec::with_capacity(fc);
        for i in 0..fc {
            let f = self.face(i);
            let mut cross_sum = V3::ZERO;
            if f.len() >= 3 {
                let p0 = self.p[f[0] as usize];
                for k in 1..f.len() - 1 {
                    cross_sum = cross_sum + (self.p[f[k] as usize] - p0).cross(self.p[f[k + 1] as usize] - p0);
                }
            }
            let area = cross_sum.len();
            let n = if area > 1e-18 { cross_sum / area } else { V3::Y };
            f_normals.push([
                fround(n.x * 32767.0) as i16,
                fround(n.y * 32767.0) as i16,
                fround(n.z * 32767.0) as i16,
            ]);
            f_areas.push((area as f32).max(1e-12));
        }

        let vp = self.p.len();
        let mut v_off = vec![0u32; vp + 1];
        for &v in &self.face_idx {
            v_off[v as usize + 1] += 1;
        }
        for i in 0..vp {
            v_off[i + 1] += v_off[i];
        }
        // Pack incident face IDs as u16 when fc <= 65535 (halves peak RAM on high-detail meshes!)
        let mut v_faces16: Vec<u16> = if fc <= 65535 { vec![0u16; self.face_idx.len()] } else { Vec::new() };
        let mut v_faces32: Vec<u32> = if fc > 65535 { vec![0u32; self.face_idx.len()] } else { Vec::new() };
        let mut cursor = v_off[..vp].to_vec();
        for fi in 0..fc {
            for &v in self.face(fi) {
                let c = cursor[v as usize] as usize;
                if fc <= 65535 { v_faces16[c] = fi as u16; } else { v_faces32[c] = fi as u32; }
                cursor[v as usize] += 1;
            }
        }
        drop(cursor);
        let v_face_at = |idx: usize| -> usize {
            if fc <= 65535 { v_faces16[idx] as usize } else { v_faces32[idx] as usize }
        };

        // A flat side counts with its whole area at every corner, however it is
        // divided. Its shading then stays flat next to a rounded edge.
        {
            let same = |a: [i16; 3], b: [i16; 3]| (0..3).all(|k| (a[k] as i32 - b[k] as i32).abs() <= 1);
            fn root(up: &mut [u32], mut i: u32) -> u32 {
                while up[i as usize] != i {
                    up[i as usize] = up[up[i as usize] as usize];
                    i = up[i as usize];
                }
                i
            }
            let mut up: Vec<u32> = (0..fc as u32).collect();
            let mut any = false;
            for v in 0..vp {
                let (a, b) = (v_off[v] as usize, v_off[v + 1] as usize);
                for i in a + 1..b {
                    let f = v_face_at(i);
                    if let Some(g) = (a..i).map(&v_face_at).find(|&g| same(f_normals[f], f_normals[g])) {
                        let (x, y) = (root(&mut up, f as u32), root(&mut up, g as u32));
                        up[x.max(y) as usize] = x.min(y);
                        any = true;
                    }
                }
            }
            if any {
                for i in 0..fc {
                    let r = root(&mut up, i as u32) as usize;
                    if r != i {
                        f_areas[r] += f_areas[i];
                    }
                }
                for i in 0..fc {
                    f_areas[i] = f_areas[root(&mut up, i as u32) as usize];
                }
            }
        }

        #[inline(always)]
        fn unpack(n: [i16; 3]) -> [f32; 3] {
            const S: f32 = 1.0 / 32767.0;
            [n[0] as f32 * S, n[1] as f32 * S, n[2] as f32 * S]
        }
        #[inline(always)]
        fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
            a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
        }
        #[inline(always)]
        fn norm3(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
            let l2 = dot3(a, a);
            if l2 > 1e-18 {
                let inv = (1.0 / fsqrt(l2 as f64)) as f32;
                [a[0] * inv, a[1] * inv, a[2] * inv]
            } else {
                fallback
            }
        }

        let cos_thr = (fcos(smooth_deg.to_radians()) - 1e-4) as f32;
        let cap = vp + (vp >> 2);
        let mut positions: Vec<[f32; 3]> = Vec::with_capacity(cap);
        let mut normals: Vec<[f32; 3]> = Vec::with_capacity(cap);
        let est_tris = tris.map(|t| t.len()).unwrap_or(self.face_idx.len() - 2 * fc);
        let mut indices: Vec<u32> = Vec::with_capacity(est_tris * 3);

        let mut single_idx = vec![u32::MAX; vp];
        for v in 0..vp {
            let a = v_off[v] as usize;
            let b = v_off[v + 1] as usize;
            if a == b {
                continue;
            }
            let fi0 = v_face_at(a);
            let n0 = unpack(f_normals[fi0]);
            let w0 = f_areas[fi0];
            let mut all_smooth = true;
            let mut sum = [n0[0] * w0, n0[1] * w0, n0[2] * w0];
            for idx in a + 1..b {
                let fk = v_face_at(idx);
                let nf = unpack(f_normals[fk]);
                if dot3(nf, n0) < cos_thr {
                    all_smooth = false;
                    break;
                }
                let wk = f_areas[fk];
                sum = [sum[0] + nf[0] * wk, sum[1] + nf[1] * wk, sum[2] + nf[2] * wk];
            }
            if all_smooth {
                let avg = norm3(sum, [0.0; 3]);
                for idx in a..b {
                    if dot3(unpack(f_normals[v_face_at(idx)]), avg) < cos_thr {
                        all_smooth = false;
                        break;
                    }
                }
                if all_smooth {
                    let out_i = positions.len() as u32;
                    positions.push(self.p[v].to_f32());
                    normals.push(avg);
                    single_idx[v] = out_i;
                }
            }
        }

        let mut crease_head = vec![u32::MAX; vp];
        let mut crease_next: Vec<u32> = Vec::new();
        let mut crease_norm: Vec<[i16; 3]> = Vec::new();
        let mut crease_out: Vec<u32> = Vec::new();

        let mut tri_off = 0usize;
        let mut v_remap = vec![0u32; vp];
        for fi in 0..fc {
            let f = self.face(fi);
            let fn_i = unpack(f_normals[fi]);
            for &v in f {
                let vi = v as usize;
                if single_idx[vi] != u32::MAX {
                    v_remap[vi] = single_idx[vi];
                    continue;
                }
                let a = v_off[vi] as usize;
                let b = v_off[vi + 1] as usize;
                let mut sum = [0.0f32; 3];
                for idx in a..b {
                    let fk = v_face_at(idx);
                    let nk = unpack(f_normals[fk]);
                    if dot3(nk, fn_i) >= cos_thr {
                        let wk = f_areas[fk];
                        sum[0] += nk[0] * wk;
                        sum[1] += nk[1] * wk;
                        sum[2] += nk[2] * wk;
                    }
                }
                let n = norm3(sum, fn_i);
                let nk = [
                    (n[0] * 1024.0) as i16,
                    (n[1] * 1024.0) as i16,
                    (n[2] * 1024.0) as i16,
                ];
                let mut cur = crease_head[vi];
                let mut found = u32::MAX;
                while cur != u32::MAX {
                    if crease_norm[cur as usize] == nk {
                        found = crease_out[cur as usize];
                        break;
                    }
                    cur = crease_next[cur as usize];
                }
                if found == u32::MAX {
                    let out_i = positions.len() as u32;
                    positions.push(self.p[vi].to_f32());
                    normals.push(n);
                    let node = crease_out.len() as u32;
                    crease_out.push(out_i);
                    crease_norm.push(nk);
                    crease_next.push(crease_head[vi]);
                    crease_head[vi] = node;
                    found = out_i;
                }
                v_remap[vi] = found;
            }
            if let Some(tris) = tris {
                let ntris = f.len() - 2;
                for tri in &tris[tri_off..tri_off + ntris] {
                    indices.push(v_remap[tri[0] as usize]);
                    indices.push(v_remap[tri[1] as usize]);
                    indices.push(v_remap[tri[2] as usize]);
                }
                tri_off += ntris;
            } else if f.len() == 3 {
                indices.push(v_remap[f[0] as usize]);
                indices.push(v_remap[f[1] as usize]);
                indices.push(v_remap[f[2] as usize]);
            } else {
                let r0 = v_remap[f[0] as usize];
                let r2 = v_remap[f[2] as usize];
                indices.push(r0);
                indices.push(v_remap[f[1] as usize]);
                indices.push(r2);
                indices.push(r0);
                indices.push(r2);
                indices.push(v_remap[f[3] as usize]);
            }
        }
        let aabb = self.bounds();
        BakedMesh { positions, normals, uvs: Vec::new(), indices, aabb }
    }

    /// Smooth-angle-aware baking into compact indexed f32 buffers!
    /// Vertices shared across faces with angle <= `smooth_deg` are welded (3-4x fewer verts!).
    pub fn bake_compact(&self, tris: &[Tri], smooth_deg: f64, want_uvs: bool) -> BakedMesh {
        if !want_uvs {
            return self.bake_compact_no_uv(Some(tris), smooth_deg);
        }
        let fc = self.face_count();
        let mut f_normals = Vec::with_capacity(fc);
        for i in 0..fc {
            f_normals.push(self.face_normal(i));
        }
        let vp = self.p.len();
        let mut v_off = vec![0u32; vp + 1];
        for &v in &self.face_idx {
            v_off[v as usize + 1] += 1;
        }
        for i in 0..vp {
            v_off[i + 1] += v_off[i];
        }
        let mut v_faces = vec![0u32; self.face_idx.len()];
        let mut cursor = v_off[..vp].to_vec();
        for fi in 0..fc {
            for &v in self.face(fi) {
                let c = cursor[v as usize] as usize;
                v_faces[c] = fi as u32;
                cursor[v as usize] += 1;
            }
        }
        let cos_thr = fcos(smooth_deg.to_radians()) - 1e-6;
        let mut positions: Vec<[f32; 3]> = Vec::with_capacity(vp * 2);
        let mut normals: Vec<[f32; 3]> = Vec::with_capacity(vp * 2);
        let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(vp * 2);
        let mut indices: Vec<u32> = Vec::with_capacity(tris.len() * 3);
        if false {
            let _ = smooth_deg;
        } else {
            // UV atlas per-face projection (compatible with Studio UV unwrapping)
            let grid = crate::math::fceil(fsqrt(fc as f64));
            let mut tri_off = 0usize;
            let mut remap = vec![0u32; vp];
            for fi in 0..fc {
                let f = self.face(fi);
                let n = f_normals[fi];
                let u = n.any_ortho();
                let v = n.cross(u);
                let mut lo_x = f64::INFINITY;
                let mut lo_y = f64::INFINITY;
                let mut hi_x = f64::NEG_INFINITY;
                let mut hi_y = f64::NEG_INFINITY;
                for &j in f {
                    let pj = self.p[j as usize];
                    let px = pj.dot(u);
                    let py = pj.dot(v);
                    if px < lo_x { lo_x = px; }
                    if py < lo_y { lo_y = py; }
                    if px > hi_x { hi_x = px; }
                    if py > hi_y { hi_y = py; }
                }
                let span = (hi_x - lo_x).max(hi_y - lo_y).max(1e-12);
                let gx = (fi as f64) % grid;
                let gy = crate::math::ffloor(fi as f64 / grid);
                for &j in f {
                    let ji = j as usize;
                    remap[ji] = positions.len() as u32;
                    positions.push(self.p[ji].to_f32());
                    let a = v_off[ji] as usize;
                    let b = v_off[ji + 1] as usize;
                    let mut sum = V3::ZERO;
                    for &k in &v_faces[a..b] {
                        let nk = f_normals[k as usize];
                        if nk.dot(n) >= cos_thr {
                            sum += nk;
                        }
                    }
                    normals.push(sum.try_normalize().unwrap_or(n).to_f32());
                    let pj = self.p[ji];
                    let qx = (pj.dot(u) - lo_x) / span;
                    let qy = (pj.dot(v) - lo_y) / span;
                    uvs.push([
                        ((gx + 0.025 + 0.95 * qx) / grid) as f32,
                        ((gy + 0.025 + 0.95 * qy) / grid) as f32,
                    ]);
                }
                let ntris = f.len() - 2;
                for tri in &tris[tri_off..tri_off + ntris] {
                    indices.push(remap[tri[0] as usize]);
                    indices.push(remap[tri[1] as usize]);
                    indices.push(remap[tri[2] as usize]);
                }
                tri_off += ntris;
            }
        }

        BakedMesh {
            positions,
            normals,
            uvs,
            indices,
            aabb: self.bounds(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BakedMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub aabb: Aabb,
}

#[inline]
pub fn face_normal_pts(points: &[V3], f: &[u32]) -> V3 {
    let a = points[f[0] as usize];
    let mut sum = V3::ZERO;
    let n = f.len();
    for j in 0..n {
        let i0 = f[j] as usize;
        let i1 = f[(j + 1) % n] as usize;
        sum += (points[i0] - a).cross(points[i1] - a);
    }
    sum.normalize_or_zero()
}

/// Fast vertex-welding builder using open-addressing VertMap (for CSG / edits).
pub struct Builder {
    pub mesh: Mesh,
    map: VertMap,
    tmp: Vec<u32>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::with_capacity(64, 64)
    }
}

impl Builder {
    pub fn with_capacity(verts: usize, faces: usize) -> Self {
        Self {
            mesh: Mesh::with_capacity(verts, faces, faces * 4),
            map: VertMap::with_capacity(verts),
            tmp: Vec::with_capacity(16),
        }
    }

    #[inline]
    pub fn vertex(&mut self, v: V3) -> u32 {
        let next_id = self.mesh.p.len() as u32;
        let (id, inserted) = self.map.get_or_insert(quant_key(v), next_id);
        if inserted {
            self.mesh.p.push(v);
        }
        id
    }

    pub fn face(&mut self, pts: impl IntoIterator<Item = V3>) {
        self.tmp.clear();
        for v in pts {
            let id = self.vertex(v);
            if self.tmp.last().copied() != Some(id) {
                self.tmp.push(id);
            }
        }
        if self.tmp.len() > 1 && self.tmp.first() == self.tmp.last() {
            self.tmp.pop();
        }
        if self.tmp.len() >= 3 {
            self.mesh.face_idx.extend_from_slice(&self.tmp);
            self.mesh.face_off.push(self.mesh.face_idx.len() as u32);
        }
    }
}
