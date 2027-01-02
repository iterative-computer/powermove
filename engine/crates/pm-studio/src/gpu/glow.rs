//! Glowing meshes as lights: a list of bright triangles and two levels of
//! trees to pick from them. See shaders/glow.wgsl for the sampling.
//!
//! A compute pass reads the emission of every triangle once per upload. The
//! host builds one tree per mesh in the mesh's own space. Movement only
//! rebuilds the small tree over the placed instances.
use super::{Renderer, RtGeometry, RtPlacement, TRACE_WGSL};
use crate::scene::GpuMaterial;

/// Emitters at least this bright on the display are drawn directly. Dimmer
/// ones are large or faint enough for bounces to find.
const LIMIT: f32 = 0.5;
/// Triangles one scan can report (64 bytes each).
const FOUND: u32 = 131_072;
const LEAVES: usize = 65_536;
/// Pieces are cut until they are about this many times longer than wide.
const SLIVER: f32 = 6.;
const HALVINGS: u32 = 6;
/// GLOW_ROWS in glow.wgsl.
const TILE_ROWS: u32 = 24;
/// And for every pixel after them.
const NOTES: u32 = 5;
const SCAN_ROW: u32 = 65_535 * 64;

type Row = [f32; 4];

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Found {
    a: Row,
    b: Row,
    c: Row,
    color: Row,
}

/// One mesh as it stands in the scene.
#[derive(Clone, Copy, PartialEq)]
struct Place {
    first: u32,
    count: u32,
    transform: [f32; 12],
}

/// A mesh with listed triangles, in its own space.
#[derive(Clone, Copy)]
struct Mesh {
    row: u32,
    leaves: u32,
    bounds: Bounds,
}

#[derive(Clone, Copy)]
struct Bounds {
    low: [f32; 3],
    high: [f32; 3],
    power: f32,
}

impl Bounds {
    fn join(self, o: Self) -> Self {
        Self {
            low: std::array::from_fn(|k| self.low[k].min(o.low[k])),
            high: std::array::from_fn(|k| self.high[k].max(o.high[k])),
            power: self.power + o.power,
        }
    }

    fn center(&self) -> [f32; 3] {
        std::array::from_fn(|k| 0.5 * (self.low[k] + self.high[k]))
    }

    /// The sphere around the box, with its radius and share of `whole` as
    /// half floats.
    fn node(&self, whole: f32) -> Row {
        let c = self.center();
        let radius = (0..3).map(|k| (self.high[k] - self.low[k]).powi(2)).sum::<f32>().sqrt() * 0.5;
        // A little larger, so that rounding keeps every triangle inside, and
        // never too dim to draw.
        let radius = super::f32_to_f16((radius * 1.001).clamp(1e-6, 60000.));
        let power = super::f32_to_f16((self.power / whole * 4096.).clamp(1e-6, 60000.));
        let w = u32::from(radius) | u32::from(power) << 16;
        [c[0], c[1], c[2], f32::from_bits(w)]
    }
}

pub(super) struct Glow {
    pub(super) buffer: wgpu::Buffer,
    places: Vec<Place>,
    meshes: std::collections::HashMap<u32, Mesh>,
    /// Rows before the triangle table, for the header, instances and top tree.
    reserved: usize,
    /// Row where the leaves of cut triangles are listed.
    pieces: u32,
    /// Brightness of each material: now, and when its triangles were scanned.
    pub(super) bright: Vec<f32>,
    scanned: Vec<f32>,
    exposure: f32,
    stale: bool,
    moved: bool,
    /// Lists of the clusters that lit each tile, and every pixel's note.
    pub(super) memory: wgpu::Buffer,
    pub(super) forget: bool,
    learn: Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout, wgpu::Buffer)>,
    pipeline: Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>,
    /// glow_add() for each set of scene features.
    add: std::collections::HashMap<u32, wgpu::ComputePipeline>,
}

fn luminance(c: &[f32]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The brightest this material can glow, or zero when the shader would not
/// list it (glow-scan.wgsl applies the same rules).
fn brightness(m: &GpuMaterial) -> f32 {
    let flags = m.policy[1] as u32;
    if m.spec[1] > 0. || m.layers[0] > 0. || m.policy[3] > 0. || flags & 4 == 0 || flags & 40 != 0 {
        return 0.;
    }
    luminance(&m.emit)
}

fn blank(device: &wgpu::Device, rows: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("glowing meshes"),
        size: (rows.max(4) * 16) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Leaves below `node` in a tree of `total` (root 1, children 2i and 2i + 1).
fn leaves_below(node: usize, total: usize) -> usize {
    let (mut low, mut high, mut sum) = (node, node + 1, 0);
    while low < 2 * total {
        sum += high.min(2 * total).saturating_sub(low.max(total));
        (low, high) = (2 * low, 2 * high);
    }
    sum
}

/// Arrange `items` into the tree's leaf order and fill its nodes.
fn grow<T: Copy>(items: &mut [T], bounds: &impl Fn(&T) -> Bounds) -> (Vec<Row>, Vec<T>) {
    fn split<T: Copy>(node: usize, total: usize, items: &mut [T], bounds: &impl Fn(&T) -> Bounds,
        nodes: &mut [Row], leaves: &mut [Option<T>], power: f32) -> Bounds {
        let whole = if node >= total {
            leaves[node - total] = Some(items[0]);
            bounds(&items[0])
        } else {
            let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
            for item in items.iter() {
                let c = bounds(item).center();
                for k in 0..3 {
                    low[k] = low[k].min(c[k]);
                    high[k] = high[k].max(c[k]);
                }
            }
            let axis = (0..3).max_by(|&a, &b| (high[a] - low[a]).total_cmp(&(high[b] - low[b]))).unwrap();
            let left = leaves_below(2 * node, total);
            items.select_nth_unstable_by(left - 1, |a, b| bounds(a).center()[axis].total_cmp(&bounds(b).center()[axis]));
            let (a, b) = items.split_at_mut(left);
            split(2 * node, total, a, bounds, nodes, leaves, power).join(split(2 * node + 1, total, b, bounds, nodes, leaves, power))
        };
        nodes[node] = whole.node(power);
        whole
    }
    let total = items.len();
    let mut nodes = vec![[0.; 4]; 2 * total];
    let mut leaves = vec![None; total];
    if total > 0 {
        let power = items.iter().map(|i| bounds(i).power).sum::<f32>().max(1e-30);
        split(1, total, items, bounds, &mut nodes, &mut leaves, power);
    }
    (nodes, leaves.into_iter().map(|l| l.expect("every leaf")).collect())
}

fn from_to(a: &Row, b: &Row) -> [f32; 3] {
    std::array::from_fn(|k| b[k] - a[k])
}

fn square(v: [f32; 3]) -> f32 {
    v.iter().map(|x| x * x).sum()
}

impl Found {
    fn area(&self) -> f32 {
        let (u, v) = (from_to(&self.a, &self.b), from_to(&self.a, &self.c));
        0.5 * square([u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]).sqrt()
    }

    /// How often to halve the triangle until it is `sliver` times longer than wide.
    fn halvings(&self, sliver: f32) -> u32 {
        let long = [(&self.a, &self.b), (&self.b, &self.c), (&self.c, &self.a)].map(|(p, q)| square(from_to(p, q)));
        let ratio = long.into_iter().fold(0., f32::max) / (2. * self.area()).max(1e-30);
        (ratio / sliver).max(1.).log2().ceil().min(HALVINGS as f32) as u32
    }
}

/// A triangle or one of its equal pieces, numbered as in glow_piece().
#[derive(Clone, Copy)]
struct Piece {
    corners: [Row; 3],
    triangle: u32,
    cut: u32,
    color: Row,
}

impl Piece {
    fn cut(t: &Found, halvings: u32, out: &mut Vec<Piece>) {
        for turns in 0..1u32 << halvings {
            let [mut a, mut b, mut c] = [t.a, t.b, t.c];
            for i in 0..halvings {
                let l = [(&a, &b), (&b, &c), (&c, &a)].map(|(p, q)| square(from_to(p, q)));
                if l[0] >= l[1] && l[0] >= l[2] {
                    (a, b, c) = (c, a, b);
                } else if l[2] > l[1] {
                    (a, b, c) = (b, c, a);
                }
                let m = std::array::from_fn(|k| 0.5 * (b[k] + c[k]));
                if turns >> i & 1 != 0 { b = a } else { c = a }
                a = m;
            }
            let mut color = t.color;
            color[3] = 0.5f32.powi(halvings as i32) * t.area() * luminance(&t.color);
            out.push(Piece { corners: [a, b, c], triangle: t.a[3].to_bits(), cut: halvings | turns << 8, color });
        }
    }

    fn bounds(&self) -> Bounds {
        let [a, b, c] = &self.corners;
        Bounds {
            low: std::array::from_fn(|k| a[k].min(b[k]).min(c[k])),
            high: std::array::from_fn(|k| a[k].max(b[k]).max(c[k])),
            power: self.color[3],
        }
    }

    fn leaf(&self) -> Row {
        let h = |v: f32| u32::from(super::f32_to_f16(v.min(60000.)));
        [self.triangle, self.cut, h(self.color[0]) | h(self.color[1]) << 16, h(self.color[2])].map(f32::from_bits)
    }
}

impl Mesh {
    /// World bounds and power of this mesh under a row-major 3x4 transform.
    fn placed(&self, t: &[f32; 12]) -> Bounds {
        let b = &self.bounds;
        let mut out = Bounds { low: [0.; 3], high: [0.; 3], power: 0. };
        for r in 0..3 {
            let (mut low, mut high) = (t[4 * r + 3], t[4 * r + 3]);
            for k in 0..3 {
                let (x, y) = (t[4 * r + k] * b.low[k], t[4 * r + k] * b.high[k]);
                low += x.min(y);
                high += x.max(y);
            }
            (out.low[r], out.high[r]) = (low, high);
        }
        let det = t[0] * (t[5] * t[10] - t[6] * t[9]) - t[1] * (t[4] * t[10] - t[6] * t[8])
            + t[2] * (t[4] * t[9] - t[5] * t[8]);
        out.power = b.power * det.abs().powf(2. / 3.);
        out
    }
}

impl Glow {
    #[cfg(all(feature = "metalfx", target_os = "macos"))]
    pub(super) fn has_add(&self, mask: u32) -> bool {
        self.add.contains_key(&mask)
    }

    #[cfg(all(test, feature = "metalfx", target_os = "macos"))]
    pub(super) fn adds(&self) -> usize {
        self.add.len()
    }

    #[cfg(all(feature = "metalfx", target_os = "macos"))]
    pub(super) fn keep_add(&mut self, mask: u32, pipeline: Option<wgpu::ComputePipeline>) {
        self.add.extend(pipeline.map(|p| (mask, p)));
    }

    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            buffer: blank(device, 4),
            places: Vec::new(),
            meshes: Default::default(),
            reserved: 0,
            pieces: 0,
            bright: Vec::new(),
            scanned: Vec::new(),
            exposure: 0.,
            stale: true,
            moved: false,
            memory: blank(device, 1),
            forget: true,
            learn: None,
            add: Default::default(),
            pipeline: None,
        }
    }

    /// Follow the scene's materials and placements. `geometry` also covers
    /// replaced textures.
    pub(super) fn update(&mut self, materials: &[GpuMaterial], geometries: &[RtGeometry], placements: &[RtPlacement], geometry: bool) {
        self.bright.clear();
        self.bright.extend(materials.iter().map(brightness));
        self.stale |= geometry;
        let place = |p: &RtPlacement| Place {
            first: p.triangle_offset,
            count: geometries[p.geometry].vertex_count / 3,
            transform: p.transform,
        };
        // Clusters are known by the number of their instance.
        self.forget |= geometry || self.places.len() != placements.len();
        if self.places.len() != placements.len() || !self.places.iter().zip(placements).all(|(old, p)| *old == place(p)) {
            self.places.clear();
            self.places.extend(placements.iter().map(place));
            self.moved = true;
        }
    }

    pub(super) fn textures_changed(&mut self) {
        self.stale = true;
    }

    fn limit(exposure: f32) -> f32 {
        static TEST: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
        TEST.get_or_init(|| std::env::var("STUDIO_GLOW").ok()?.parse().ok()).unwrap_or(LIMIT) / exposure.max(1e-6)
    }

    /// Known from the materials alone, before any triangle is scanned.
    pub(super) fn wanted(&self, exposure: f32) -> bool {
        let limit = Self::limit(exposure);
        self.bright.iter().any(|&b| b > limit)
    }

    /// Many times brighter than white, so that even a sliver of it shows in a pixel.
    pub(super) fn dazzles(&self, exposure: f32) -> bool {
        self.bright.iter().any(|&b| b * exposure > 2.)
    }

    /// Enough separate lamps that the shader should compare a few before it
    /// traces towards one.
    pub(super) fn crowded(&self) -> bool {
        self.places.iter().filter(|p| self.meshes.contains_key(&p.first)).take(4).count() == 4
    }

    /// Small changes of brightness or exposure leave the list a good guide.
    /// The shader weighs with the live emission in any case.
    fn outdated(&self, exposure: f32) -> bool {
        let limit = Self::limit(exposure);
        let far = |a: f32, b: f32| a > 2. * b || b > 2. * a;
        self.stale || far(exposure, self.exposure) || self.bright.len() != self.scanned.len()
            || self.bright.iter().zip(&self.scanned).any(|(&now, &then)| now.max(then) > limit && far(now, then))
    }

    fn dynamic_rows(&self) -> Vec<Row> {
        let row = |v: [u32; 4]| v.map(f32::from_bits);
        let mut rows = vec![[0.; 4]; 1 + self.places.len()];
        let mut lit: Vec<(u32, Bounds)> = self.places.iter().enumerate()
            .filter_map(|(i, p)| Some((i as u32, self.meshes.get(&p.first)?.placed(&p.transform)))).collect();
        let (nodes, leaves) = grow(&mut lit, &|l| l.1);
        rows[0] = row([self.places.len() as u32, leaves.len() as u32, self.reserved as u32, self.pieces]);
        for (k, &(i, _)) in leaves.iter().enumerate() {
            let m = &self.meshes[&self.places[i as usize].first];
            rows[1 + i as usize] = row([m.row, m.leaves, k as u32 + 1, 0]);
        }
        rows.extend(nodes);
        rows.extend(leaves.iter().map(|l| row([l.0, 0, 0, 0])));
        rows
    }

    /// Build every mesh tree and the triangle table. Returns the static rows.
    fn plant(&mut self, mut found: Vec<Found>, triangles: usize) -> Vec<Row> {
        if found.len() > LEAVES {
            // Keep the brightest. Bounces still find the rest.
            found.select_nth_unstable_by(LEAVES, |a, b| luminance(&b.color).total_cmp(&luminance(&a.color)));
            found.truncate(LEAVES);
        }
        found.sort_unstable_by_key(|t| t.a[3].to_bits());
        // Compact pieces, or coarser ones when a scene has too many slivers.
        let mut sliver = SLIVER;
        while found.iter().map(|t| 1usize << t.halvings(sliver)).sum::<usize>() > 2 * LEAVES {
            sliver *= 2.;
        }
        let mut pieces = Vec::with_capacity(found.len());
        let mut table = vec![0u32; triangles.next_multiple_of(4)];
        for t in &found {
            let halvings = t.halvings(sliver);
            if halvings > 0 {
                table[t.a[3].to_bits() as usize] = halvings << 27 | pieces.len() as u32;
            }
            Piece::cut(t, halvings, &mut pieces);
        }
        let mut numbers = vec![0u32; pieces.len().next_multiple_of(4)];
        self.reserved = 1 + 4 * (self.places.len() + self.places.len() / 4 + 16);
        self.pieces = (self.reserved + table.len() / 4) as u32;
        let trunk = self.pieces as usize + numbers.len() / 4;
        self.meshes.clear();
        let mut trees: Vec<Row> = Vec::new();
        let mut spans: Vec<_> = self.places.iter().map(|p| (p.first, p.count)).collect();
        spans.sort_unstable();
        spans.dedup();
        for (first, count) in spans {
            let start = pieces.partition_point(|p| p.triangle < first);
            let end = pieces.partition_point(|p| p.triangle < first + count);
            if start == end {
                continue;
            }
            let mine = &mut pieces[start..end];
            let bounds = mine.iter().map(Piece::bounds).reduce(Bounds::join).expect("not empty");
            let (nodes, leaves) = grow(mine, &Piece::bounds);
            self.meshes.insert(first, Mesh { row: (trunk + trees.len()) as u32, leaves: leaves.len() as u32, bounds });
            trees.extend(nodes);
            for (k, p) in leaves.iter().enumerate() {
                let slot = table[p.triangle as usize];
                if p.cut == 0 {
                    table[p.triangle as usize] = k as u32 + 1;
                } else {
                    numbers[((slot & 0x7ff_ffff) + (p.cut >> 8)) as usize] = k as u32 + 1;
                }
                trees.push(p.leaf());
            }
        }
        let mut rows: Vec<Row> = bytemuck::pod_collect_to_vec(&table);
        rows.extend(bytemuck::pod_collect_to_vec::<u32, Row>(&numbers));
        rows.extend(trees);
        rows
    }
}

impl Renderer {
    /// Update the two-level emissive-triangle BVH (`glow.buffer`) for inline
    /// next-event estimation in Adaptive (mode 0) and Native (mode 3) paths.
    pub(super) fn prepare_glow_tree(&mut self) {
        let exposure = self.base.env_zenith[3];
        let Some(rt) = &self.rt else { return };
        if rt.group.is_none() || !self.glow.wanted(exposure) {
            return;
        }
        let outgrown = 1 + 4 * self.glow.places.len() > self.glow.reserved;
        let rescan = outgrown || self.glow.outdated(exposure);
        if rescan {
            let start = std::time::Instant::now();
            let found = self.scan_glow(Glow::limit(exposure));
            let listed = found.len();
            let rows = self.glow.plant(found, self.total_tris);
            let glow = &mut self.glow;
            glow.scanned.clone_from(&glow.bright);
            glow.exposure = exposure;
            glow.stale = false;
            let size = ((glow.reserved + rows.len()) * 16) as u64;
            if glow.buffer.size() < size {
                glow.buffer = blank(&self.device, glow.reserved + rows.len());
                let rt = self.rt.as_mut().expect("checked above");
                let tlas = rt.tlas.as_ref().expect("bound with the group");
                rt.group = Some(super::rt_group(&self.device, &rt.layout, tlas, glow));
            }
            self.queue.write_buffer(&glow.buffer, (glow.reserved * 16) as u64, bytemuck::cast_slice(&rows));
            if std::env::var_os("STUDIO_TIMINGS").is_some() {
                eprintln!("STUDIO_GLOW triangles={listed} meshes={} ms={:.2}", glow.meshes.len(), start.elapsed().as_secs_f64() * 1000.);
            }
        }
        if rescan || self.glow.moved {
            self.glow.moved = false;
            self.queue.write_buffer(&self.glow.buffer, 0, bytemuck::cast_slice(&self.glow.dynamic_rows()));
        }
        self.glow.forget |= rescan;
    }

    /// Bring the lists up to date before a trace that samples them.
    pub(super) fn prepare_glow(&mut self) {
        let Some(rt) = &self.rt else { return };
        if rt.group.is_none() {
            return;
        }
        if !self.samples_glow(2) {
            // The guide pass may still read which triangles are visible.
            self.make_glow_room();
            if self.samples_glow_inline(2) {
                self.prepare_glow_tree();
            }
            return;
        }
        self.prepare_glow_tree();
        self.learn_glow();
    }

    /// Fit the lists and notes to the picture. A new buffer starts out empty.
    fn make_glow_room(&mut self) -> bool {
        let (w, h) = (self.width, self.height);
        let tiles = w.div_ceil(8) * h.div_ceil(8);
        let rows = ((tiles * TILE_ROWS + w * h * NOTES) as usize).div_ceil(2);
        if self.glow.memory.size() == (rows * 16) as u64 {
            return false;
        }
        self.glow.memory = blank(&self.device, rows);
        self.glow.forget = false;
        let rt = self.rt.as_mut().expect("glow needs ray queries");
        let tlas = rt.tlas.as_ref().expect("bound with the group");
        rt.group = Some(super::rt_group(&self.device, &rt.layout, tlas, &self.glow));
        true
    }

    pub(super) fn release_glow_notes(&mut self) {
        let Some(rt) = &mut self.rt else { return };
        self.glow.memory = blank(&self.device, 0);
        self.glow.forget = true;
        rt.group = rt.tlas.as_ref().map(|tlas| super::rt_group(&self.device, &rt.layout, tlas, &self.glow));
    }

    /// The pass that draws glowing meshes for the picture just traced.
    pub(super) fn ensure_glow_add(&mut self, mask: Option<u32>) -> Option<wgpu::ComputePipeline> {
        let mask = mask.filter(|mask| mask & super::SPEC_GLOW != 0)?;
        let rt = self.rt.as_ref()?;
        let device = &self.device;
        Some(self.glow.add.entry(mask).or_insert_with(|| add_pipeline(device, &rt.pl, &rt.module, mask)).clone())
    }

    pub(super) fn encode_glow_add(&self, enc: &mut wgpu::CommandEncoder, pipeline: &wgpu::ComputePipeline, group: &wgpu::BindGroup) {
        let mut pass = enc.begin_compute_pass(&super::named_pass("studio glow add"));
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.set_bind_group(1, self.rt.as_ref().expect("made with the pipeline").group.as_ref(), &[]);
        pass.dispatch_workgroups(self.width.div_ceil(8), self.height.div_ceil(8), 1);
    }

    /// Sum up what the last frame saw into this frame's lists.
    fn learn_glow(&mut self) {
        let (w, h) = (self.width, self.height);
        if self.make_glow_room() {
            return;
        }
        let device = &self.device;
        let (pipeline, layout, params) = self.glow.learn.get_or_insert_with(|| {
            let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
                label: Some("glow learn"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/glow-learn.wgsl").into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("glow learn"),
                entries: &[super::uniform(0), super::storage(1, false)],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("glow learn"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("glow learn"), layout: Some(&pl), module: &module, entry_point: Some("learn"),
                compilation_options: Default::default(), cache: None,
            });
            let params = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("glow learn"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
            });
            (pipeline, layout, params)
        });
        let forget = std::mem::take(&mut self.glow.forget);
        self.queue.write_buffer(params, 0, bytemuck::cast_slice(&[w, h, u32::from(forget), 0]));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glow learn"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.glow.memory.as_entire_binding() },
            ],
        });
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&super::named_pass("studio glow"));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(64), h.div_ceil(64), 1);
        }
        self.queue.submit([enc.finish()]);
    }

    fn scan_glow(&mut self, limit: f32) -> Vec<Found> {
        use wgpu::BufferUsages as Use;
        let device = self.device.clone();
        let group = self.trace_group().clone();
        let (pipeline, layout) = self.glow.pipeline.get_or_insert_with(|| {
            let (types, _) = TRACE_WGSL.split_once("fn imported_defaults(").expect("trace.wgsl record declarations");
            let module = super::own_kernel(&device, wgpu::ShaderModuleDescriptor {
                label: Some("glow scan"),
                source: wgpu::ShaderSource::Wgsl(
                    format!("{types}\n{}", include_str!("../shaders/glow-scan.wgsl")).into(),
                ),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("glow scan"),
                entries: &[super::uniform(0), super::storage(1, false), super::storage(2, false)],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("glow scan"),
                bind_group_layouts: &[Some(&self.trace_layout), Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("glow scan"),
                layout: Some(&pl),
                module: &module,
                entry_point: Some("scan"),
                compilation_options: Default::default(),
                cache: None,
            });
            (pipeline, layout)
        });
        let buffer = |label, size, usage| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        let params = buffer("glow scan", 16, Use::UNIFORM | Use::COPY_DST);
        let count = buffer("glow count", 16, Use::STORAGE | Use::COPY_SRC | Use::COPY_DST);
        let room = FOUND.min(self.total_tris.max(1) as u32);
        let bytes = u64::from(room) * std::mem::size_of::<Found>() as u64;
        let found = buffer("glow found", bytes, Use::STORAGE | Use::COPY_SRC);
        let triangles = self.total_tris as u32;
        let mut limit = limit;
        // A wall of light can overflow the list. Raise the bar until it fits.
        for _ in 0..12 {
            let q = [triangles, room, limit.to_bits(), SCAN_ROW];
            self.queue.write_buffer(&params, 0, bytemuck::cast_slice(&q));
            let outputs = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("glow scan"),
                layout,
                entries: &[(0, &params), (1, &count), (2, &found)].map(|(binding, b)| wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }),
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.clear_buffer(&count, 0, None);
            {
                let mut pass = enc.begin_compute_pass(&super::named_pass("studio glow"));
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.set_bind_group(1, &outputs, &[]);
                pass.dispatch_workgroups(triangles.min(SCAN_ROW).div_ceil(64), triangles.div_ceil(SCAN_ROW), 1);
            }
            self.queue.submit([enc.finish()]);
            let total: u32 = read(&device, &self.queue, &count, 4)[0];
            if total <= room {
                return read(&device, &self.queue, &found, u64::from(total) * std::mem::size_of::<Found>() as u64);
            }
            limit *= 1.6;
        }
        Vec::new()
    }
}

pub(super) fn add_pipeline(device: &wgpu::Device, pl: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, mask: u32) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("glow add"),
        layout: Some(pl),
        module,
        entry_point: Some("glow_add"),
        compilation_options: wgpu::PipelineCompilationOptions {
            constants: &[("cap_mask", f64::from(mask)), ("trace_mode", 2.)],
            ..Default::default()
        },
        cache: None,
    })
}

fn read<T: bytemuck::AnyBitPattern + bytemuck::NoUninit>(device: &wgpu::Device, queue: &wgpu::Queue, from: &wgpu::Buffer, bytes: u64) -> Vec<T> {
    if bytes == 0 {
        return Vec::new();
    }
    let copy = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("glow readback"), size: bytes, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(from, 0, &copy, 0, bytes);
    queue.submit([enc.finish()]);
    copy.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let view = copy.slice(..).get_mapped_range().expect("glow readback");
    bytemuck::pod_collect_to_vec(&view)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::math::{v3, Vec3};
    use crate::scene::{Camera, Material, Object, Scene};

    fn quad(corners: [[f32; 3]; 4]) -> crate::mesh::Mesh {
        let v: String = corners.iter().map(|c| format!("v {} {} {}\n", c[0], c[1], c[2])).collect();
        crate::mesh::load_obj(&format!("{v}f 1 2 3 4"), 1.)
    }

    /// A damp floor below two small lamps, one of them half behind a post.
    pub(crate) fn street() -> Scene {
        let mut s = crate::scene::preset("hero", "starlight", 0.).unwrap();
        s.camera = Camera::lens(v3(0., 1.6, 6.), v3(0., 0., 0.), 35., 0.);
        s.environment = (Vec3::ZERO, Vec3::ZERO);
        s.world = Default::default();
        s.exposure = 1.;
        s.shadow_catcher = false;
        s.lights.clear();
        let lamp = |e| Material { emission: e, ..Material::dielectric(Vec3::ZERO, 1.) };
        s.materials = vec![
            Material::dielectric(Vec3::splat(0.3), 0.35),
            lamp(v3(60., 50., 35.)),
            lamp(v3(40., 2., 1.)),
        ];
        let object = |mesh, material| Object { mesh, material };
        s.objects = vec![
            object(quad([[-4., 0., 4.], [4., 0., 4.], [4., 0., -4.], [-4., 0., -4.]]), 0),
            object(quad([[-1.1, 0.8, -1.], [-0.9, 0.8, -1.], [-0.9, 0.95, -1.], [-1.1, 0.95, -1.]]), 1),
            object(quad([[0.9, 0.8, -1.], [1.1, 0.8, -1.], [1.1, 0.95, -1.], [0.9, 0.95, -1.]]), 2),
            // A neon tube: hundreds of times longer than wide.
            object(quad([[0.3, 0.05, -2.], [0.31, 0.05, -2.], [0.31, 6., -2.], [0.3, 6., -2.]]), 2),
            object(quad([[-1., 0., 0.], [-0.8, 0., 0.], [-0.8, 0.9, 0.], [-1., 0.9, 0.]]), 0),
        ];
        s
    }

    pub(crate) fn mean_and_noise(frames: &[Vec<f32>]) -> (Vec<f64>, f64) {
        let n = frames.len() as f64;
        let mut mean = vec![0f64; frames[0].len()];
        for f in frames {
            for (m, &v) in mean.iter_mut().zip(f) { *m += f64::from(v) / n; }
        }
        let noise = frames.iter().flat_map(|f| f.iter().zip(&mean)).map(|(&v, m)| (f64::from(v) - m).powi(2)).sum::<f64>();
        (mean, noise / (n * frames[0].len() as f64))
    }

    #[test]
    fn heap_leaf_counts_and_bounds_hold_for_every_size() {
        for total in 1..70 {
            assert_eq!(leaves_below(1, total), total);
            for node in 1..total {
                assert_eq!(leaves_below(node, total), leaves_below(2 * node, total) + leaves_below(2 * node + 1, total));
            }
            let mut items: Vec<f32> = (0..total).map(|i| (total - 1 - i) as f32).collect();
            let (nodes, leaves) = grow(&mut items, &|&x| Bounds { low: [x; 3], high: [x + 1.; 3], power: 1. });
            assert_eq!((nodes.len(), leaves.len()), (2 * total, total));
            let root = nodes[1];
            assert!((root[0] - total as f32 / 2.).abs() < 1e-3);
            assert_eq!(root[3].to_bits() >> 16, u32::from(super::super::f32_to_f16(4096.)));
        }
    }

    /// Direct draws must add no light and lose none, and calm the picture.
    #[test]
    fn small_lamps_match_bounced_light_with_less_noise() {
        let Ok(mut r) = Renderer::new(96, 64) else { return };
        if !r.has_hardware_rt() { return }
        let scene = street();
        let prepared = scene.prepare();
        let mut run = |glow: bool| {
            r.set_scene(&scene, &prepared);
            r.instant_neural = true;
            if !glow { r.glow.bright.fill(0.); }
            let frames: Vec<Vec<f32>> = (0..96).map(|_| {
                r.trace(4, 3, true, 0);
                r.radiance()
            }).collect();
            mean_and_noise(&frames)
        };
        let (bounced, loud) = run(false);
        let (drawn, calm) = run(true);
        let sum = |m: &[f64]| m.iter().sum::<f64>();
        let ratio = sum(&drawn) / sum(&bounced);
        eprintln!("energy {ratio:.4} variance {loud:.5} -> {calm:.5}");
        assert!((ratio - 1.).abs() < 0.03, "energy {ratio}");
        assert!(calm < loud * 0.25, "variance {loud} -> {calm}");
    }
}
