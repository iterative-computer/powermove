//! Solid letters shaped with the local fonts or the outlines the project
//! sent, given depth by the editor's own extrusion.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::with_project;
#[cfg(target_os = "linux")]
pub(crate) use linux::version;
#[cfg(not(target_os = "linux"))]
pub(crate) fn version() -> [u64; 3] { [0; 3] }

use pm_code3d::{Geo, Letters};
pub use pm_geom3d::extrusion::Outline;
use std::sync::{Arc, Mutex};

type Made = std::result::Result<Arc<Geo>, String>;

/// Let code draw text. Runs once; later calls do nothing.
pub fn install() {
    pm_code3d::letters_with(make);
}
fn make(ask: &Letters) -> Made {
    let key = version();
    static KNOWN: Mutex<Vec<(Letters, [u64; 3], Arc<Geo>)>> = Mutex::new(Vec::new());
    if let Some((_, _, g)) = KNOWN.lock().ok().and_then(|k| k.iter().find(|(a, v, _)| a == ask && *v == key).cloned()) {
        return Ok(g);
    }
    let made = Arc::new(solid(ask)?);
    if let Ok(mut known) = KNOWN.lock() {
        if known.len() >= 24 {
            known.remove(0);
        }
        known.push((ask.clone(), key, made.clone()));
    }
    Ok(made)
}

/// Each letter's outlines.
pub type Outlines = Vec<Vec<Outline>>;
type Source = Arc<dyn Fn(&Letters) -> std::result::Result<Outlines, String> + Send + Sync>;
static GIVEN: Mutex<Option<Source>> = Mutex::new(None);

/// From now on every letter's outlines come from `source`, not from the fonts
/// here.
pub fn outlines_from(source: Source) {
    *GIVEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(source);
    #[cfg(target_os = "linux")]
    linux::SENT.fetch_add(1, std::sync::atomic::Ordering::Release);
}

/// Outlines are drawn large, so curves split finely and the builder's
/// smallest step is far below a pixel.
const HIGH: f64 = 100.;

/// The outlines of `ask`, with capitals [`HIGH`] units high. Its size, depth
/// and bevel don't matter here.
pub fn outlines(ask: &Letters) -> std::result::Result<Outlines, String> {
    let given = GIVEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match given {
        Some(source) => source(ask),
        #[cfg(target_vendor = "apple")]
        None => fonts::of(ask, HIGH),
        #[cfg(target_os = "linux")]
        None => linux::of(ask),
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        None => Err("Text needs the outlines of its letters".into()),
    }
}
/// Capitals are `size` high, the last line stands on y 0, and the middle of
/// the widest line and of the depth is the origin.
fn solid(ask: &Letters) -> std::result::Result<Geo, String> {
    use pm_geom3d::extrusion::{Bevel, Options, build};
    let k = f64::from(ask.size) / HIGH;
    if !(k > 0. && k.is_finite()) {
        return Err("text needs a size above 0".into());
    }
    let depth = (f64::from(ask.depth) / k).clamp(0., 10_000.);
    let bevel = (f64::from(ask.bevel) / k).clamp(0., 40.);
    let glyphs = outlines(ask)?;
    let mut out = Geo::default();
    for (index, glyph) in glyphs.iter().enumerate() {
        let made = build(glyph, Options {
            depth,
            bevel: if bevel > 0. { Bevel::Convex } else { Bevel::None },
            bevel_depth: bevel,
            hole_bevel_depth: 100.,
            steps: 4,
        })?.geometry;
        // The builder lists corners one by one; sharing equal ones keeps
        // curves smooth and edges sharp when a model bends the letters.
        let mut seen = std::collections::HashMap::new();
        let corners: Vec<u32> = (0..made.positions.len() / 3).map(|v| {
            let p: [f32; 3] = std::array::from_fn(|a| made.positions[v * 3 + a]);
            let n: [f32; 3] = std::array::from_fn(|a| made.normals[v * 3 + a]);
            let key = (p.map(|x| (x * 1e3).round() as i64), n.map(|x| (x * 1e3).round() as i32));
            *seen.entry(key).or_insert_with(|| {
                out.positions.push([p[0] * k as f32, p[1] * k as f32, (p[2] + depth as f32 / 2.) * k as f32]);
                out.normals.push(n);
                out.item.push(index as f32);
                (out.positions.len() - 1) as u32
            })
        }).collect();
        out.triangles.extend(corners.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2]));
        if out.triangles.len() > 1_000_000 {
            return Err("That is too much text for one shape".into());
        }
    }
    let Some((lo, hi)) = out.bounds() else { return Err("That text has no letters to draw".into()) };
    out.uvs = out.positions.iter().map(|p| [0, 1].map(|a| (p[a] - lo[a]) / (hi[a] - lo[a]).max(1e-9))).collect();
    Ok(out)
}

#[cfg(target_vendor = "apple")]
mod fonts {
    use objc2_core_foundation::{CFArray, CFAttributedString, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGAffineTransform};
    use objc2_core_graphics::{CGPath, CGPathElement, CGPathElementType};
    use objc2_core_text::{
        CTFont, CTFontDescriptor, CTFontUIFontType, CTLine, CTRun, kCTFontAttributeName, kCTFontFamilyNameAttribute, kCTFontTraitsAttribute, kCTFontWeightTrait,
    };
    use pm_code3d::Letters;
    use pm_geom3d::extrusion::Outline;
    use std::{ffi::c_void, ptr::NonNull};

    /// CoreText's weight for a CSS one.
    fn weight(css: f32) -> f64 {
        const AT: [(f32, f64); 9] = [
            (100., -0.8), (200., -0.6), (300., -0.4), (400., 0.), (500., 0.23), (600., 0.3), (700., 0.4), (800., 0.56), (900., 0.62),
        ];
        AT.iter().min_by(|a, b| (a.0 - css).abs().total_cmp(&(b.0 - css).abs())).map_or(0., |a| a.1)
    }
    fn traits(css: f32) -> CFRetained<CFDictionary> {
        let value = CFNumber::new_f64(weight(css));
        // SAFETY: an immutable CoreText string constant.
        let key = unsafe { kCTFontWeightTrait };
        let map = CFDictionary::<CFString, CFNumber>::from_slices(&[key], &[&value]);
        // SAFETY: only the static key and value types are forgotten.
        unsafe { CFRetained::cast_unchecked(map) }
    }
    fn font(ask: &Letters, size: f64) -> Result<CFRetained<CTFont>, String> {
        let traits = traits(ask.weight);
        // SAFETY: attribute values have the types CoreText documents for
        // their keys, and a null matrix means none.
        unsafe {
            let system = || CTFont::new_ui_font_for_language(CTFontUIFontType::System, size, None).ok_or_else(|| "The system font is missing".to_string());
            let Some(family) = ask.font.as_deref().map(str::trim).filter(|f| !f.is_empty()) else {
                let map = CFDictionary::<CFString, CFType>::from_slices(&[kCTFontTraitsAttribute], &[&traits]);
                let map: CFRetained<CFDictionary> = CFRetained::cast_unchecked(map);
                let wanted = CTFontDescriptor::with_attributes(&map);
                return Ok(system()?.copy_with_attributes(size, std::ptr::null(), Some(&wanted)));
            };
            let name = CFString::from_str(family);
            let map = CFDictionary::<CFString, CFType>::from_slices(&[kCTFontFamilyNameAttribute, kCTFontTraitsAttribute], &[&name, &traits]);
            let map: CFRetained<CFDictionary> = CFRetained::cast_unchecked(map);
            let found = CTFont::with_font_descriptor(&CTFontDescriptor::with_attributes(&map), size, std::ptr::null());
            if found.family_name().to_string().eq_ignore_ascii_case(family) {
                return Ok(found);
            }
            // A face's own name, such as "Futura-Bold", or a font this Mac
            // lacks: the picture still draws, in the system font.
            let named = CTFont::with_name(&name, size, std::ptr::null());
            let own = named.post_script_name().to_string().eq_ignore_ascii_case(family) || named.family_name().to_string().eq_ignore_ascii_case(family);
            if own { Ok(named) } else { font(&Letters { font: None, ..ask.clone() }, size) }
        }
    }
    unsafe extern "C-unwind" fn collect(info: *mut c_void, element: NonNull<CGPathElement>) {
        // SAFETY: `info` is the list `rings` passes, and a flattened path's
        // move and line elements carry one point.
        unsafe {
            let rings = &mut *info.cast::<Vec<Vec<[f64; 2]>>>();
            let e = element.as_ref();
            match e.r#type {
                CGPathElementType::MoveToPoint => rings.push(vec![[e.points.as_ref().x, e.points.as_ref().y]]),
                CGPathElementType::AddLineToPoint => {
                    if let Some(ring) = rings.last_mut() {
                        ring.push([e.points.as_ref().x, e.points.as_ref().y]);
                    }
                }
                _ => {}
            }
        }
    }
    /// Closed rings, overlaps joined.
    fn rings(path: &CGPath) -> Vec<Vec<[f64; 2]>> {
        let joined = CGPath::new_copy_by_normalizing(Some(path), false);
        let flat = CGPath::new_copy_by_flattening(Some(joined.as_deref().unwrap_or(path)), 0.03);
        let mut out: Vec<Vec<[f64; 2]>> = vec![];
        // SAFETY: the call returns before `out` is read again.
        unsafe { CGPath::apply(flat.as_deref(), (&raw mut out).cast(), Some(collect)) };
        for ring in &mut out {
            while ring.len() > 1 && near(ring[0], ring[ring.len() - 1]) {
                ring.pop();
            }
        }
        out.retain(|r| r.len() > 2 && area(r).abs() > 1e-3);
        out
    }
    fn near(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-4
    }
    fn area(r: &[[f64; 2]]) -> f64 {
        r.iter().zip(r.iter().cycle().skip(1)).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f64>() / 2.
    }
    fn within(p: [f64; 2], ring: &[[f64; 2]]) -> bool {
        ring.iter().zip(ring.iter().cycle().skip(1)).filter(|(a, b)| (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]).count() % 2 == 1
    }
    /// Rings nested an even number of times are solid; the rest are holes in
    /// the smallest one around them.
    fn shapes(rings: &[Vec<[f64; 2]>], x: f64, y: f64) -> Vec<Outline> {
        let depth: Vec<usize> = (0..rings.len()).map(|i| (0..rings.len()).filter(|j| *j != i && within(rings[i][0], &rings[*j])).count()).collect();
        // The builder reads y downward.
        let place = |r: &[[f64; 2]]| r.iter().map(|p| [p[0] + x, -(p[1] + y)]).collect();
        (0..rings.len()).filter(|i| depth[*i] % 2 == 0).map(|i| Outline {
            outer: place(&rings[i]),
            holes: (0..rings.len()).filter(|j| depth[*j] == depth[i] + 1 && within(rings[*j][0], &rings[i])).map(|j| place(&rings[j])).collect(),
            color: [1.; 4],
        }).collect()
    }
    /// Every visible glyph from the first line's left to the last's right,
    /// with capitals `high` units high.
    pub fn of(ask: &Letters, high: f64) -> Result<Vec<Vec<Outline>>, String> {
        let probe = font(ask, 1000.)?;
        // SAFETY: plain reads of a font this function owns.
        let cap = unsafe { probe.cap_height() }.max(100.) / 1000.;
        let em = high / cap;
        let font = font(ask, em)?;
        let step = f64::from(ask.spacing) * em;
        let mut out = vec![];
        let rows = ask.text.split('\n').count();
        for (row, words) in ask.text.split('\n').enumerate() {
            let y = (rows - 1 - row) as f64 * f64::from(ask.line) * high;
            let mut line = vec![];
            let mut n = 0.;
            // SAFETY: the attribute's value is a CTFont, runs of a line are
            // CTRuns, and each buffer holds the run's whole glyph count.
            let width = unsafe {
                let map = CFDictionary::<CFString, CTFont>::from_slices(&[kCTFontAttributeName], &[&font]);
                let map: CFRetained<CFDictionary> = CFRetained::cast_unchecked(map);
                let Some(text) = CFAttributedString::new(None, Some(&CFString::from_str(words)), Some(&map)) else { continue };
                let shaped = CTLine::with_attributed_string(&text);
                let runs: CFRetained<CFArray<CTRun>> = CFRetained::cast_unchecked(shaped.glyph_runs());
                for run in runs.iter() {
                    let count = run.glyph_count().max(0) as usize;
                    let all = objc2_core_foundation::CFRange { location: 0, length: 0 };
                    let mut glyphs = vec![0u16; count];
                    let mut at = vec![CGPoint { x: 0., y: 0. }; count];
                    if count == 0 {
                        continue;
                    }
                    run.glyphs(all, NonNull::new_unchecked(glyphs.as_mut_ptr()));
                    run.positions(all, NonNull::new_unchecked(at.as_mut_ptr()));
                    let map: CFRetained<CFDictionary<CFString, CTFont>> = CFRetained::cast_unchecked(run.attributes());
                    let own = map.get(kCTFontAttributeName).unwrap_or_else(|| font.clone());
                    for (glyph, at) in glyphs.iter().zip(&at) {
                        let shift = CGAffineTransform { a: 1., b: 0., c: 0., d: 1., tx: at.x + n * step, ty: at.y };
                        n += 1.;
                        if let Some(path) = own.path_for_glyph(*glyph, &shift) {
                            let rings = rings(&path);
                            if !rings.is_empty() {
                                line.push(rings);
                            }
                        }
                    }
                }
                shaped.typographic_bounds(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) + (n - 1.).max(0.) * step
            };
            out.extend(line.iter().map(|rings| shapes(rings, -width / 2., y)));
            if out.len() > 2000 {
                return Err("That is too much text for one shape".into());
            }
        }
        Ok(out)
    }
}

#[cfg(all(test, any(target_vendor = "apple", target_os = "linux")))]
mod tests {
    fn made(code: &str) -> pm_code3d::Scene {
        super::install();
        pm_code3d::build(code, &pm_code3d::Inputs::default()).unwrap_or_else(|e| panic!("{e}: {code}"))
    }
    #[test]
    fn letters_have_their_size_and_stand_on_the_ground() {
        for (code, lines) in [
            ("text('HILE', {size: 2, depth: .5, bevel: 0})", 1.),
            ("text('HILE', {size: 2, depth: .5, bevel: 0, font: 'Helvetica Neue', weight: 300})", 1.),
            ("text('HI\\nLE', {size: 2, depth: .5, bevel: 0, line: 1.5})", 2.),
        ] {
            let scene = made(code);
            let (lo, hi) = scene.bounds().expect(code);
            let high = 2. + (lines - 1.) * 3.;
            assert!(lo[1].abs() < 0.03 && (hi[1] - high).abs() < 0.05, "{code}: {lo:?} {hi:?}");
            assert!((lo[2] + 0.25).abs() < 1e-3 && (hi[2] - 0.25).abs() < 1e-3, "{code}: {lo:?} {hi:?}");
            assert!((lo[0] + hi[0]).abs() < 0.3 && hi[0] > 0.5, "{code}: {lo:?} {hi:?}");
            assert_eq!(scene.parts[0].geo.item.iter().fold(0f32, |a, b| a.max(*b)), 3., "{code}");
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn spacing_adds_one_em_fraction_per_gap() {
        let width = |code| {
            let (lo, hi) = made(code).bounds().unwrap();
            hi[0] - lo[0]
        };
        let plain = width("text('HHH', {bevel: 0})");
        let spaced = width("text('HHH', {bevel: 0, spacing: .2})");
        let pair = width("text('HH', {bevel: 0, spacing: .2})") - width("text('HH', {bevel: 0})");
        assert!(pair > 0.2 && pair < 0.4 && (spaced - plain - 2. * pair).abs() < 0.001);
        assert_eq!(plain, width("text('HHH', {bevel: 0, font: 'Inter'})"));
        assert_eq!(plain, width("text('HHH', {bevel: 0, font: 'Missing Face 54'})"));
        assert_ne!(plain, width("text('HHH', {bevel: 0, font: 'JetBrains Mono'})"));
    }
    #[test]
    fn a_letter_keeps_its_hole_and_its_weight() {
        // Signed volume: right only when every face points out.
        let volume = |code: &str| {
            let s = made(code);
            let g = &s.parts[0].geo;
            g.triangles.iter().map(|t| {
                let [a, b, c] = t.map(|i| g.positions[i as usize].map(f64::from));
                (a[0] * (b[1] * c[2] - b[2] * c[1]) + a[1] * (b[2] * c[0] - b[0] * c[2]) + a[2] * (b[0] * c[1] - b[1] * c[0])) / 6.
            }).sum::<f64>()
        };
        let (thin, bold) = (volume("text('O', {weight: 200, depth: 1, bevel: 0})"), volume("text('O', {weight: 900, depth: 1, bevel: 0})"));
        assert!(thin > 0.1 && bold > thin * 1.7 && bold < 0.75, "{thin} {bold}");
        // A font this Mac lacks still draws.
        assert!(volume("text('O', {font: 'No Such Font 9'})") > 0.05);
    }
    #[test]
    fn letters_can_be_coloured_bent_and_covered_one_by_one() {
        let s = made("t = text('ABC', {color: (p, n, uv, i) => hsv(i / 3, 1, 1)})\nwarp(t, (p, n, uv, i) => p + [0, i, 0])\nfur(text('X'), {n: 500})");
        assert!(s.parts.len() >= 2, "{}", s.parts.len());
        let e = |c: &str| pm_code3d::build(c, &pm_code3d::Inputs::default()).unwrap_err().0;
        super::install();
        assert!(e("text(5)").contains("takes the words"), "{}", e("text(5)"));
        assert!(e("text('  ')").contains("no letters"), "{}", e("text('  ')"));
        assert!(e("text('A', {colour: 1})").contains("weight"), "{}", e("text('A', {colour: 1})"));
    }
}
