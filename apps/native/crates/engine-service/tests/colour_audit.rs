//! Colour audit (w154): known code values carried through the whole chain a
//! colourist uses — source decode, grade, scopes, export and viewer — and
//! measured against values computed here from the published formulas, never
//! from the engine's own maths.
//!
//! Every case records one row (case, expected, measured, tolerance, pass)
//! and a test fails when any of its rows does. With
//! `PM_COLOUR_AUDIT_DIR=<dir>` each test also writes its rows to
//! `<dir>/<test>.tsv`, the table the audit report is made from.
//!
//! Tolerances, of full scale, at patch means (the middle half of each patch):
//! lossless sources and 16-bit files 0.0006 (half-float working storage is
//! 11 bits of mantissa: 0.00049 just under white); lossy 10-bit 0.003 (three
//! 10-bit codes); lossy 8-bit and 8-bit files 0.006 (one and a half 8-bit
//! codes). A wrong range is 0.07 off, a wrong matrix up to 0.1, a gamma shift
//! up to 0.1, so none of these hides inside a tolerance.
use pm_engine_service::{jobs::*, *};
use pm_protocol::{
    clock::{SeekMode, TransportCommand as C},
    color::{OutputColor, Precision, QuickTimeTag},
    common::{FrameRate, SessionId, Size, TICKS_PER_SECOND, TickRange, Ticks},
    priority::{
        AlphaOutput, Container, ExportFormat, ExportSettings, JobSpec, JobState, ProResProfile,
        WebmCodec,
    },
};
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const W: usize = 1280;
const H: usize = 720;
const COLS: usize = 8;
const ROWS: usize = 3;
/// Where every reading is taken: one frame in at 30 fps.
const AT: i64 = TICKS_PER_SECOND / 30;
const MAC: bool = cfg!(target_os = "macos");
/// How far a 10-bit HEVC export's patches may be from what they show. A
/// graphics card's encoder (measured on AMD: 0.0036) is half a code of chroma
/// coarser than the Mac's.
const HEVC: f64 = if MAC { 0.003 } else { 0.004 };


struct Row {
    case: String,
    expected: String,
    measured: String,
    tolerance: String,
    pass: bool,
}

#[derive(Default)]
struct Audit {
    rows: Vec<Row>,
}

fn rgb(v: &[f64; 3]) -> String {
    format!("{:.4} {:.4} {:.4}", v[0], v[1], v[2])
}

impl Audit {
    /// Patch by patch: the worst channel difference of `measured` against
    /// `expected`, as one row per patch.
    fn patches(&mut self, case: &str, expected: &[[f64; 3]], measured: &[[f64; 3]], tol: f64) {
        for (i, (e, m)) in expected.iter().zip(measured).enumerate() {
            let worst = (0..3).map(|c| (e[c] - m[c]).abs()).fold(0., f64::max);
            self.rows.push(Row {
                case: format!("{case} · patch {i}"),
                expected: rgb(e),
                measured: format!("{} (Δ {worst:.4})", rgb(m)),
                tolerance: format!("{tol}"),
                pass: worst <= tol,
            });
        }
    }

    fn row(&mut self, case: &str, expected: impl ToString, measured: impl ToString, pass: bool) {
        self.rows.push(Row {
            case: case.into(),
            expected: expected.to_string(),
            measured: measured.to_string(),
            tolerance: String::new(),
            pass,
        });
    }

    fn finish(self, name: &str) {
        let mut text = String::from("case\texpected\tmeasured\ttolerance\tresult\n");
        for r in &self.rows {
            let _ = writeln!(
                text,
                "{}\t{}\t{}\t{}\t{}",
                r.case,
                r.expected,
                r.measured,
                r.tolerance,
                if r.pass { "pass" } else { "FAIL" }
            );
        }
        if let Some(dir) = std::env::var_os("PM_COLOUR_AUDIT_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(Path::new(&dir).join(format!("{name}.tsv")), &text).unwrap();
        }
        let failed: Vec<&Row> = self.rows.iter().filter(|r| !r.pass).collect();
        assert!(
            failed.is_empty(),
            "{} of {} rows failed:\n{}",
            failed.len(),
            self.rows.len(),
            failed
                .iter()
                .map(|r| format!(
                    "{}: expected {}, measured {}",
                    r.case, r.expected, r.measured
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}


/// The chart's R′G′B′ (display-encoded) values: a grey ramp, 75 % bars, and
/// skin, sky, near black, near white, the primaries and a purple.
fn chart() -> Vec<[f64; 3]> {
    let mut v: Vec<[f64; 3]> = [0., 0.1, 0.2, 0.35, 0.5, 0.65, 0.8, 1.]
        .iter()
        .map(|g| [*g; 3])
        .collect();
    let s = 0.75;
    v.extend([
        [s, s, s],
        [s, s, 0.],
        [0., s, s],
        [0., s, 0.],
        [s, 0., s],
        [s, 0., 0.],
        [0., 0., s],
        [0., 0., 0.],
    ]);
    v.extend([
        [0.78, 0.56, 0.43],
        [0.36, 0.48, 0.61],
        [0.02, 0.02, 0.02],
        [0.98, 0.98, 0.98],
        [1., 0., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [0.5, 0.3, 0.7],
    ]);
    v
}

/// The chart as 8-bit hex solids hold it.
fn chart8() -> Vec<[f64; 3]> {
    chart()
        .iter()
        .map(|p| p.map(|v| (v * 255.).round() / 255.))
        .collect()
}

/// Which patch a pixel is in.
fn patch_of(x: usize, y: usize, w: usize, h: usize) -> usize {
    (y * ROWS / h) * COLS + x * COLS / w
}

/// The mean of the middle half of every patch.
fn patch_means(px: &[[f64; 3]], w: usize, h: usize) -> Vec<[f64; 3]> {
    (0..COLS * ROWS)
        .map(|i| {
            let (col, row) = (i % COLS, i / COLS);
            let (pw, ph) = (w / COLS, h / ROWS);
            let (x0, y0) = (col * pw + pw / 4, row * ph + ph / 4);
            let mut sum = [0.; 3];
            let mut n = 0.;
            for y in y0..y0 + ph / 2 {
                for x in x0..x0 + pw / 2 {
                    for c in 0..3 {
                        sum[c] += px[y * w + x][c];
                    }
                    n += 1.;
                }
            }
            sum.map(|s| s / n)
        })
        .collect()
}

// Y′CbCr, as H.273 defines it

#[derive(Clone, Copy)]
struct Ycc {
    kr: f64,
    kb: f64,
    bits: u32,
    full: bool,
}

const BT709: (f64, f64) = (0.2126, 0.0722);
const BT601: (f64, f64) = (0.299, 0.114);
const BT2020: (f64, f64) = (0.2627, 0.0593);

impl Ycc {
    fn new(m: (f64, f64), bits: u32, full: bool) -> Ycc {
        Ycc {
            kr: m.0,
            kb: m.1,
            bits,
            full,
        }
    }
    /// (Y scale, Y offset, C scale, C offset, max code).
    fn scales(self) -> (f64, f64, f64, f64, f64) {
        let n = f64::from(1u32 << (self.bits - 8));
        let max = f64::from((1u32 << self.bits) - 1);
        if self.full {
            (max, 0., max, f64::from(1u32 << (self.bits - 1)), max)
        } else {
            (219. * n, 16. * n, 224. * n, 128. * n, max)
        }
    }
    fn encode(self, p: [f64; 3]) -> [u16; 3] {
        let kg = 1. - self.kr - self.kb;
        let y = self.kr * p[0] + kg * p[1] + self.kb * p[2];
        let cb = (p[2] - y) / (2. * (1. - self.kb));
        let cr = (p[0] - y) / (2. * (1. - self.kr));
        let (ys, yo, cs, co, max) = self.scales();
        [y * ys + yo, cb * cs + co, cr * cs + co].map(|v| v.round().clamp(0., max) as u16)
    }
    fn decode(self, c: [f64; 3]) -> [f64; 3] {
        let (ys, yo, cs, co, _) = self.scales();
        let y = (c[0] - yo) / ys;
        let (cb, cr) = ((c[1] - co) / cs, (c[2] - co) / cs);
        let kg = 1. - self.kr - self.kb;
        let r = y + 2. * (1. - self.kr) * cr;
        let b = y + 2. * (1. - self.kb) * cb;
        let g = (y - self.kr * r - self.kb * b) / kg;
        [r, g, b]
    }
}


fn ffmpeg_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("PM_FFMPEG_DIR").expect("source engine/env.sh before this test"))
}

fn run(bin: &str, args: &[&str]) -> Vec<u8> {
    let out = std::process::Command::new(ffmpeg_dir().join("bin").join(bin))
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{bin} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// `stream=<keys>` of the first video stream, as `key=value` pairs.
fn probe(path: &Path) -> std::collections::BTreeMap<String, String> {
    let text = run(
        "ffprobe",
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=pix_fmt,color_range,color_space,color_transfer,color_primaries,bits_per_raw_sample,codec_name,profile",
            "-of",
            "default=nw=1",
            path.to_str().unwrap(),
        ],
    );
    String::from_utf8(text)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// A planar Y′CbCr (or R′G′B′) source file, written by FFmpeg from codes
/// made here: `chroma` "420", "422" or "444"; `tags` (primaries, transfer,
/// matrix) as FFmpeg names them, or none for an untagged file.
struct Source<'a> {
    name: &'a str,
    codec: &'a [&'a str],
    chroma: &'a str,
    ycc: Ycc,
    tags: Option<(&'a str, &'a str, &'a str)>,
    /// R′G′B′ per patch.
    patches: &'a [[f64; 3]],
}

impl Source<'_> {
    /// The file, and the R′G′B′ its codes decode to (what the engine must
    /// read).
    fn write(&self, dir: &Path) -> (PathBuf, Vec<[f64; 3]>) {
        let codes: Vec<[u16; 3]> = self.patches.iter().map(|p| self.ycc.encode(*p)).collect();
        let (cx, cy) = match self.chroma {
            "420" => (2, 2),
            "422" => (2, 1),
            _ => (1, 1),
        };
        let wide = self.ycc.bits > 8;
        let mut raw = Vec::new();
        let mut put = |v: u16| {
            if wide {
                raw.extend(v.to_le_bytes());
            } else {
                raw.push(v as u8);
            }
        };
        let frames = 6;
        for _ in 0..frames {
            for (plane, _) in codes[0].iter().enumerate() {
                let (pw, ph) = if plane == 0 { (W, H) } else { (W / cx, H / cy) };
                for y in 0..ph {
                    for x in 0..pw {
                        let (fx, fy) = if plane == 0 { (x, y) } else { (x * cx, y * cy) };
                        put(codes[patch_of(fx, fy, W, H)][plane]);
                    }
                }
            }
        }
        let input = dir.join(format!("{}.yuv", self.name));
        std::fs::write(&input, raw).unwrap();
        let pix = format!("yuv{}p{}", self.chroma, if wide { "10le" } else { "" });
        let pix = if self.ycc.bits == 12 {
            format!("yuv{}p12le", self.chroma)
        } else {
            pix
        };
        let out = dir.join(self.name);
        let size = format!("{W}x{H}");
        // The tags go on the input: tags on the output alone make FFmpeg
        // convert the codes (an untagged input counts as BT.601, limited).
        let mut args: Vec<&str> = vec!["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", &pix];
        args.extend(["-color_range", if self.ycc.full { "pc" } else { "tv" }]);
        if let Some((p, t, m)) = self.tags {
            args.extend(["-color_primaries", p, "-color_trc", t, "-colorspace", m]);
        }
        args.extend(["-s", &size, "-r", "30", "-i", input.to_str().unwrap()]);
        args.extend(self.codec);
        args.extend(["-color_range", if self.ycc.full { "pc" } else { "tv" }]);
        if let Some((p, t, m)) = self.tags {
            args.extend(["-color_primaries", p, "-color_trc", t, "-colorspace", m]);
        }
        args.push(out.to_str().unwrap());
        run("ffmpeg", &args);
        let expected = codes
            .iter()
            .map(|c| self.ycc.decode(c.map(f64::from)))
            .collect();
        (out, expected)
    }

    /// The same where FFmpeg has no H.264 or HEVC encoder: the chart as the
    /// app exports it, then tagged anew without touching a code. What those
    /// codes decode to under the new tags is read back by FFmpeg.
    fn export(&self, dir: &Path) -> (PathBuf, Vec<[f64; 3]>) {
        let hevc = self.codec[1].starts_with("hevc");
        // The chart whose limited Rec.709 codes are this source's, where
        // there is one.
        let held = Ycc::new(BT709, self.ycc.bits, false);
        let chart: Vec<[f64; 3]> = self
            .patches
            .iter()
            .map(|p| held.decode(self.ycc.encode(*p).map(f64::from)).map(|v| v.clamp(0., 1.)))
            .collect();
        let format = if hevc {
            ExportFormat::Hevc {
                ten_bit: self.ycc.bits == 10,
                container: Container::Mp4,
            }
        } else {
            ExportFormat::H264
        };
        let mut settings = settings(format, OutputColor::Rec709Broadcast, AlphaOutput::None);
        settings.range.end = Ticks::new(AT + TICKS_PER_SECOND / 5).unwrap();
        let plain = dir.join(format!("{}.plain.mp4", self.name));
        let doc = document(chart_layers(&chart, 100.), vec![], json!({}), json!({}));
        export_with(&doc, &MediaCatalog::default(), &plain, settings);

        // H.273's numbers; 2 says nothing.
        let number = |name: &str| match name {
            "bt709" => 1,
            "smpte170m" => 6,
            _ => unreachable!("{name}"),
        };
        let (p, t, m) = self.tags.map_or((2, 2, 2), |(p, t, m)| (number(p), number(t), number(m)));
        let tag = format!(
            "{}_metadata=colour_primaries={p}:transfer_characteristics={t}:matrix_coefficients={m}:video_full_range_flag={}",
            if hevc { "hevc" } else { "h264" },
            u8::from(self.ycc.full),
        );
        let (stream, out) = (dir.join(format!("{}.stream.mp4", self.name)), dir.join(self.name));
        let copy = ["-c", "copy"];
        // First the stream's tags, without a box that still says the old
        // ones; then a box that says what the stream does.
        for (from, to, more) in [
            (&plain, &stream, &["-bsf:v", &tag, "-movflags", "-write_colr"][..]),
            (&stream, &out, &[][..]),
        ] {
            let mut args = vec!["-v", "error", "-y", "-i", from.to_str().unwrap()];
            args.extend(copy);
            args.extend(more);
            args.push(to.to_str().unwrap());
            run("ffmpeg", &args);
        }
        let held = patch_means(&decode(&out, 1, self.ycc).0, W, H);
        (out, held)
    }
}

/// One decoded frame of a video or image file, as straight R′G′B′ 0..1 from
/// its own codes: Y′CbCr through `ycc` (the matrix and range its tags say),
/// R′G′B′ formats as they are. Also the alpha plane, when there is one.
fn decode(path: &Path, frame: usize, ycc: Ycc) -> (Vec<[f64; 3]>, Option<Vec<f64>>, String) {
    let info = probe(path);
    let pix = info["pix_fmt"].clone();
    let dir = path.parent().unwrap();
    let raw_path = dir.join(format!(
        "{}.decoded.raw",
        path.file_name().unwrap().to_string_lossy()
    ));
    let select = format!("select=eq(n\\,{frame})");
    let rgb = pix.starts_with("rgb") || pix.starts_with("gbr") || pix.starts_with("pal");
    // 8-bit R′G′B′ is read as 8-bit: FFmpeg widens 8 bits to 16 by a shift,
    // so 255 would read as 65280.
    let narrow = rgb && !pix.contains("48") && !pix.contains("64");
    let target = if narrow {
        "rgba".to_owned()
    } else if rgb {
        "rgba64le".to_owned()
    } else {
        pix.clone()
    };
    run(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-y",
            "-i",
            path.to_str().unwrap(),
            "-vf",
            &select,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            &target,
            raw_path.to_str().unwrap(),
        ],
    );
    let raw = std::fs::read(&raw_path).unwrap();
    if narrow {
        let px = raw
            .chunks_exact(4)
            .map(|p| [0, 1, 2].map(|c| f64::from(p[c]) / 255.))
            .collect::<Vec<_>>();
        let alpha = pix.contains('a').then(|| {
            raw.chunks_exact(4)
                .map(|p| f64::from(p[3]) / 255.)
                .collect()
        });
        assert_eq!(px.len(), W * H, "{pix}");
        return (px, alpha, pix);
    }
    if rgb {
        let code = |b: &[u8]| f64::from(u16::from_le_bytes([b[0], b[1]])) / 65535.;
        let px = raw
            .chunks_exact(8)
            .map(|p| [code(p), code(&p[2..]), code(&p[4..])])
            .collect::<Vec<_>>();
        let alpha = pix
            .contains('a')
            .then(|| raw.chunks_exact(8).map(|p| code(&p[6..])).collect());
        assert_eq!(px.len(), W * H, "{pix}");
        return (px, alpha, pix);
    }
    let wide = pix.ends_with("le");
    let (cx, cy) = if pix.contains("420") {
        (2, 2)
    } else if pix.contains("422") {
        (2, 1)
    } else {
        (1, 1)
    };
    let bps = if wide { 2 } else { 1 };
    let sample = |offset: usize| -> f64 {
        if wide {
            f64::from(u16::from_le_bytes([raw[offset], raw[offset + 1]]))
        } else {
            f64::from(raw[offset])
        }
    };
    let (cw, ch) = (W / cx, H / cy);
    let (yp, cp) = (W * H * bps, cw * ch * bps);
    let px = (0..W * H)
        .map(|i| {
            let (x, y) = (i % W, i / W);
            let c = (y / cy) * cw + x / cx;
            ycc.decode([
                sample(i * bps),
                sample(yp + c * bps),
                sample(yp + cp + c * bps),
            ])
        })
        .collect();
    let max = f64::from((1u32 << ycc.bits) - 1);
    let alpha = pix.starts_with("yuva").then(|| {
        (0..W * H)
            .map(|i| sample(yp + 2 * cp + i * bps) / max)
            .collect()
    });
    (px, alpha, pix)
}

/// The bits of a video file's Y′CbCr, from its pixel format.
fn bits_of(pix: &str) -> u32 {
    if pix.contains("p12") {
        12
    } else if pix.contains("p10") {
        10
    } else if pix.contains("p16") {
        16
    } else {
        8
    }
}


fn channel(v: Value) -> Value {
    json!({"v": v, "kf": [], "expr": null})
}

fn layer(id: &str, ty: &str, d: Value, x: f64, y: f64, opacity: f64) -> Value {
    let mut p = serde_json::Map::new();
    for (key, value) in [
        ("position.x", x),
        ("position.y", y),
        ("position.z", 0.),
        ("anchor.x", 0.),
        ("anchor.y", 0.),
        ("anchor.z", 0.),
        ("scale.x", 100.),
        ("scale.y", 100.),
        ("scale.z", 100.),
        ("rotation", 0.),
        ("rotation.x", 0.),
        ("rotation.y", 0.),
        ("orientation.x", 0.),
        ("orientation.y", 0.),
        ("orientation.z", 0.),
        ("opacity", opacity),
        ("skew", 0.),
        ("perspective", 50.),
    ] {
        p.insert(key.into(), channel(json!(value)));
    }
    json!({"id": id, "type": ty, "name": id, "from": 0, "dur": 3, "on": true,
        "blend": "normal", "masks": [], "fx": [], "p": p, "d": d})
}

fn hex(p: [f64; 3]) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        (p[0] * 255.).round() as u8,
        (p[1] * 255.).round() as u8,
        (p[2] * 255.).round() as u8
    )
}

/// One effect with numeric parameters.
fn fx(id: &str, ty: &str, version: u32, params: &[(&str, f64)]) -> Value {
    let p: serde_json::Map<String, Value> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), channel(json!(v))))
        .collect();
    json!({"id": id, "type": ty, "version": version, "on": true, "p": p, "inputs": {}})
}

fn lut_fx(asset: &str) -> Value {
    json!({"id": "lut", "type": "applyColorLut", "version": 2, "on": true,
        "p": {"amount": channel(json!(100)), "inputSpace": channel(json!(0)),
              "outputSpace": channel(json!(0))},
        "inputs": {"lut": {"kind": "asset", "assetId": asset}}})
}

/// The chart drawn as solids, with `grade` on an adjustment layer above it.
fn chart_layers(patches: &[[f64; 3]], opacity: f64) -> Vec<Value> {
    let (pw, ph) = (W / COLS, H / ROWS);
    patches
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let (col, row) = (i % COLS, i / COLS);
            layer(
                &format!("patch{i}"),
                "solid",
                json!({"color": hex(*p), "w": pw, "h": ph}),
                // Anchor 0, 0: the position is the top-left corner.
                (col * pw) as f64,
                (row * ph) as f64,
                opacity,
            )
        })
        .collect()
}

fn document(mut layers: Vec<Value>, grade: Vec<Value>, assets: Value, root: Value) -> Snapshot {
    if !grade.is_empty() {
        let mut adjustment = layer("grade", "adjustment", json!({}), 0., 0., 100.);
        adjustment["fx"] = Value::Array(grade);
        layers.insert(0, adjustment);
    }
    let mut value = json!({
        "id": "P", "name": "P", "compId": "root", "compName": "P", "w": W, "h": H,
        "fps": 30, "dur": 3, "bg": "#000000", "work": [0, 3], "requiresEngine": "native",
        "layers": layers, "assets": assets, "comps": {}
    });
    for (k, v) in root.as_object().into_iter().flatten() {
        value[k] = v.clone();
    }
    pm_kernel::document::DocumentStore::new_untitled(
        pm_model::json::parse(&value.to_string()).unwrap(),
    )
    .snapshot()
}

fn video_asset(id: &str, name: &str, interpret: Option<Value>) -> Value {
    let format = name.rsplit('.').next().unwrap();
    let mut a = json!({"id": id, "name": name, "kind": "video", "format": format,
        "w": W, "h": H, "dur": 0.2, "fps": 30, "timing": 2, "persisted": true});
    if let Some(i) = interpret {
        a["interpret"] = i;
    }
    a
}

fn clip_layer(asset: &str, fx: Vec<Value>) -> Value {
    let mut l = layer(
        "clip",
        "video",
        json!({"asset": asset, "fit": "stretch", "w": W, "h": H, "trim": 0, "speed": 1}),
        (W / 2) as f64,
        (H / 2) as f64,
        100.,
    );
    l["fx"] = Value::Array(fx);
    l
}

fn image_asset(id: &str, name: &str) -> Value {
    let format = name.rsplit('.').next().unwrap();
    json!({"id": id, "name": name, "kind": "image", "format": format, "w": W, "h": H, "persisted": true})
}

fn image_layer(asset: &str) -> Value {
    layer(
        "still",
        "image",
        json!({"asset": asset, "fit": "stretch", "w": W, "h": H}),
        (W / 2) as f64,
        (H / 2) as f64,
        100.,
    )
}


fn settings(format: ExportFormat, color: OutputColor, alpha: AlphaOutput) -> ExportSettings {
    let end = AT
        + if format.is_image() {
            1
        } else {
            TICKS_PER_SECOND / 10
        };
    ExportSettings {
        format,
        alpha,
        quality: pm_protocol::priority::QualityTier::Max,
        size: Size::new(W as u32, H as u32),
        frame_rate: FrameRate::new(30, 1),
        range: TickRange {
            start: Ticks::new(AT).unwrap(),
            end: Ticks::new(end).unwrap(),
        },
        audio: false,
        audio_index_playhead: None,
        motion_blur: false,
        color,
        precision: Precision::Float16,
        dither: false,
        draft_from_proxies: false,
        delivery: Default::default(),
    }
}

fn export_with(snapshot: &Snapshot, media: &MediaCatalog, to: &Path, settings: ExportSettings) {
    let status = try_export(snapshot, media, to, settings);
    assert_eq!(status.state, JobState::Done, "{status:?}");
}

/// Away from a Mac ProRes is refused by name, and nothing is written.
fn refuses_prores(snapshot: &Snapshot, to: &Path, color: OutputColor) {
    let prores = ExportFormat::ProRes {
        profile: ProResProfile::Hq,
    };
    let settings = settings(prores, color, AlphaOutput::None);
    let status = try_export(snapshot, &MediaCatalog::default(), to, settings);
    assert_eq!(status.state, JobState::Failed, "{status:?}");
    let error = status.error.unwrap().message;
    assert!(error.contains("ProRes is made on a Mac only"), "{error}");
    assert!(!to.exists());
}

fn try_export(
    snapshot: &Snapshot,
    media: &MediaCatalog,
    to: &Path,
    settings: ExportSettings,
) -> pm_protocol::priority::JobStatus {
    // Each case reuses its scratch name; the exporter refuses to overwrite.
    let _ = std::fs::remove_file(to);
    let _ = std::fs::remove_dir_all(to);
    let request = ExportRequest::new(
        "colour-audit".into(),
        snapshot,
        JobSpec::Export {
            session: SessionId::new(1).unwrap(),
            composition: snapshot.open_comp().unwrap().as_str().into(),
            settings,
        },
        media.clone(),
        to.to_owned(),
    )
    .unwrap();
    ExportHandle::start(Path::new(env!("CARGO_BIN_EXE_pm-engine-service")), request)
        .unwrap()
        .wait()
        .unwrap()
}

/// The 16-bit sRGB PNG still of the frame at [`AT`]: what the project holds,
/// as the most exact file it writes.
fn png16(snapshot: &Snapshot, media: &MediaCatalog, dir: &Path, name: &str) -> Vec<[f64; 3]> {
    let png = dir.join(format!("{name}.png"));
    export_with(
        snapshot,
        media,
        &png,
        settings(
            ExportFormat::PngStill { sixteen_bit: true },
            OutputColor::SrgbImage,
            AlphaOutput::None,
        ),
    );
    decode(&png, 0, Ycc::new(BT709, 8, true)).0
}

fn media(entries: &[(&str, &Path)]) -> MediaCatalog {
    let mut m = MediaCatalog::default();
    for (id, path) in entries {
        m.originals.insert((*id).into(), path.to_path_buf());
    }
    m
}


/// The viewer's linear Display P3 pixels as display-encoded Rec.709.
fn encoded_rec709(pixels: &[[f64; 3]]) -> Vec<[f64; 3]> {
    use pm_protocol::color::{Primaries, Transfer};
    let to_709 = pm_color::primaries::conversion(Primaries::DisplayP3, Primaries::Bt709).unwrap();
    pixels
        .iter()
        .map(|p| {
            pm_color::primaries::apply(&to_709, *p)
                .map(|v| pm_color::transfer::from_linear(Transfer::DisplayE, v).unwrap())
        })
        .collect()
}

fn wait(viewer: &Viewer, why: &str, done: impl Fn(&FrameReport) -> bool) -> FrameReport {
    let start = Instant::now();
    loop {
        let status = viewer.status();
        assert!(status.error.is_none(), "{why}: {:?}", status.error);
        if let Some(frame) = status.frame
            && done(&frame)
        {
            return frame;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{why}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The paused viewer's frame at [`AT`] (display-encoded Rec.709), and the
/// scope counts of it when asked for.
fn viewer_frame(
    service: &EngineService,
    snapshot: &Snapshot,
    media: &MediaCatalog,
    headroom: f64,
    scopes: Option<pm_render::scopes::ScopeConfig>,
) -> (Vec<[f64; 3]>, Option<pm_render::scopes::ScopeFrame>) {
    let viewer = service
        .viewer(ViewerConfig {
            composition: snapshot.open_comp().unwrap(),
            snapshot: snapshot.clone(),
            media: media.clone(),
            output: Output {
                width: W as u32,
                height: H as u32,
                display: 0,
                headroom,
                crop: None,
            },
            #[cfg(target_os = "macos")]
            layer: None,
            rate: pm_time::Rate::FPS_30,
            end: Some(3 * TICKS_PER_SECOND),
            audio: false,
        })
        .unwrap();
    viewer.quality(Quality::Full).unwrap();
    let at = Ticks::new(AT).unwrap();
    viewer
        .command(C::Seek {
            time: at,
            mode: SeekMode::Exact,
        })
        .unwrap();
    wait(&viewer, "the playhead", |f| f.time == at);
    let counted = scopes.map(|config| {
        let (taps, counted) = async_channel::bounded(1);
        viewer.scopes(Some((config, taps))).unwrap();
        counted
    });
    viewer.capture_next().unwrap();
    let frame = wait(&viewer, "a paused frame", |f| {
        f.time == at && f.moment == Moment::Paused && f.pixels.is_some() && f.scale >= 1.
    });
    let scope = counted.map(|counted| {
        let start = Instant::now();
        loop {
            match counted.try_recv() {
                Ok(frame) => break frame.unwrap(),
                Err(_) => {
                    assert!(start.elapsed() < Duration::from_secs(20), "no scope frame");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    });
    viewer.retire();
    (encoded_rec709(&frame.pixels.unwrap()), scope)
}

// published camera formulas

/// RGB to XYZ from chromaticities and a D65 white.
fn to_xyz(p: [[f64; 2]; 3]) -> [[f64; 3]; 3] {
    let w = [0.3127, 0.3290];
    let col = |xy: [f64; 2]| [xy[0] / xy[1], 1., (1. - xy[0] - xy[1]) / xy[1]];
    let m = [col(p[0]), col(p[1]), col(p[2])];
    let m = [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ];
    let white = col(w);
    let s = apply(&invert(&m), white);
    std::array::from_fn(|r| std::array::from_fn(|c| m[r][c] * s[c]))
}

fn apply(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

fn mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn invert(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    [
        [
            (e * i - f * h) / det,
            (c * h - b * i) / det,
            (b * f - c * e) / det,
        ],
        [
            (f * g - d * i) / det,
            (a * i - c * g) / det,
            (c * d - a * f) / det,
        ],
        [
            (d * h - e * g) / det,
            (b * g - a * h) / det,
            (a * e - b * d) / det,
        ],
    ]
}

const REC709: [[f64; 2]; 3] = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]];
const SMPTE_C: [[f64; 2]; 3] = [[0.630, 0.340], [0.310, 0.595], [0.155, 0.070]];
const P3_D65: [[f64; 2]; 3] = [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]];
const REC2020: [[f64; 2]; 3] = [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]];
const S_GAMUT3_CINE: [[f64; 2]; 3] = [[0.766, 0.275], [0.225, 0.800], [0.089, -0.087]];
const V_GAMUT: [[f64; 2]; 3] = [[0.730, 0.280], [0.165, 0.840], [0.100, -0.030]];
const AWG3: [[f64; 2]; 3] = [[0.6840, 0.3130], [0.2210, 0.8480], [0.0861, -0.1020]];
const AWG4: [[f64; 2]; 3] = [[0.7347, 0.2653], [0.1424, 0.8576], [0.0991, -0.0308]];
/// Apple Wide Gamut (Apple Log 2 white paper, 2025, as quoted).
const APPLE_WIDE_GAMUT: [[f64; 2]; 3] = [[0.725, 0.301], [0.221, 0.814], [0.068, -0.076]];

/// Apple Log Profile White Paper (2023).
fn apple_log(v: f64) -> f64 {
    let (r0, rt, c, b, g, d) = (
        -0.05641088,
        0.01,
        47.28711236,
        0.00964052,
        0.08550479,
        0.69336945,
    );
    if v >= c * (rt - r0) * (rt - r0) {
        2f64.powf((v - d) / g) - b
    } else if v >= 0. {
        (v / c).sqrt() + r0
    } else {
        r0
    }
}

/// Sony S-Log3 technical summary.
fn s_log3(v: f64) -> f64 {
    if v >= 171.2102946929 / 1023. {
        10f64.powf((v * 1023. - 420.) / 261.5) * (0.18 + 0.01) - 0.01
    } else {
        (v * 1023. - 95.) * 0.01125 / (171.2102946929 - 95.)
    }
}

/// Panasonic V-Log/V-Gamut reference manual.
fn v_log(v: f64) -> f64 {
    let (b, c, d) = (0.00873, 0.241514, 0.598206);
    if v < 0.181 {
        (v - 0.125) / 5.6
    } else {
        10f64.powf((v - d) / c) - b
    }
}

/// ARRI LogC3 (EI 800) specification.
fn log_c3(v: f64) -> f64 {
    let (cut, a, b, c, d, e, f) = (
        0.010591, 5.555556, 0.052272, 0.247190, 0.385537, 5.367655, 0.092809,
    );
    if v > e * cut + f {
        (10f64.powf((v - d) / c) - b) / a
    } else {
        (v - f) / e
    }
}

/// ARRI LogC4 specification.
fn log_c4(v: f64) -> f64 {
    let a = (2f64.powi(18) - 16.) / 117.45;
    let b = (1023. - 95.) / 1023.;
    let c = 95. / 1023.;
    let s = (7. * 2f64.ln() * 2f64.powf(7. - 14. * c / b)) / (a * b);
    let t = (2f64.powf(14. * (-c / b) + 6.) - 64.) / a;
    if v >= 0. {
        (2f64.powf(14. * (v - c) / b + 6.) - 64.) / a
    } else {
        v * s + t
    }
}

/// `v` as half float stores it (round to nearest, 11 significant bits).
fn half(v: f64) -> f64 {
    if v == 0. {
        return 0.;
    }
    let step = 2f64.powi(v.abs().log2().floor() as i32 - 10);
    (v / step).round() * step
}

fn srgb_encode(l: f64) -> f64 {
    if l <= 0.0031308 {
        12.92 * l
    } else {
        1.055 * l.powf(1. / 2.4) - 0.055
    }
}

fn srgb_decode(e: f64) -> f64 {
    if e <= 0.04045 {
        e / 12.92
    } else {
        ((e + 0.055) / 1.055).powf(2.4)
    }
}


/// Sources (brief item 1): every SDR codec, depth and range a colourist brings, tagged
/// and untagged, read to the R′G′B′ its codes hold.
#[test]
fn sdr_sources_read_the_codes_they_hold() {
    let dir = tempfile::tempdir().unwrap();
    let mut audit = Audit::default();
    let p = chart();
    let tagged = Some(("bt709", "bt709", "bt709"));
    let vt = ["-c:v", "h264_videotoolbox", "-b:v", "60M"];
    let hevc = ["-c:v", "hevc_videotoolbox", "-b:v", "60M"];
    let hevc10 = [
        "-c:v",
        "hevc_videotoolbox",
        "-profile:v",
        "main10",
        "-b:v",
        "60M",
    ];
    let prores_hq = ["-c:v", "prores_videotoolbox", "-profile:v", "hq"];
    let prores_4444 = ["-c:v", "prores_videotoolbox", "-profile:v", "4444"];
    let ffv1 = ["-c:v", "ffv1", "-level", "3"];
    let vp9 = [
        "-c:v",
        "libvpx-vp9",
        "-crf",
        "4",
        "-b:v",
        "0",
        "-row-mt",
        "1",
    ];
    let cases: Vec<(Source, f64)> = vec![
        // (source, tolerance)
        (
            Source {
                name: "h264-8bit-limited-tagged.mp4",
                codec: &vt,
                chroma: "420",
                ycc: Ycc::new(BT709, 8, false),
                tags: tagged,
                patches: &p,
            },
            0.006,
        ),
        (
            Source {
                name: "h264-8bit-limited-untagged.mp4",
                codec: &vt,
                chroma: "420",
                ycc: Ycc::new(BT709, 8, false),
                tags: None,
                patches: &p,
            },
            0.006,
        ),
        (
            Source {
                name: "h264-8bit-full-tagged.mp4",
                codec: &vt,
                chroma: "420",
                ycc: Ycc::new(BT709, 8, true),
                tags: tagged,
                patches: &p,
            },
            0.006,
        ),
        (
            Source {
                name: "h264-8bit-limited-601-tagged.mov",
                codec: &vt,
                chroma: "420",
                ycc: Ycc::new(BT601, 8, false),
                tags: Some(("smpte170m", "bt709", "smpte170m")),
                patches: &p,
            },
            0.006,
        ),
        (
            Source {
                name: "hevc-8bit-limited-tagged.mov",
                codec: &hevc,
                chroma: "420",
                ycc: Ycc::new(BT709, 8, false),
                tags: tagged,
                patches: &p,
            },
            0.006,
        ),
        (
            Source {
                name: "hevc-10bit-limited-tagged.mov",
                codec: &hevc10,
                chroma: "420",
                ycc: Ycc::new(BT709, 10, false),
                tags: tagged,
                patches: &p,
            },
            0.003,
        ),
        (
            Source {
                name: "hevc-10bit-full-tagged.mp4",
                codec: &hevc10,
                chroma: "420",
                ycc: Ycc::new(BT709, 10, true),
                tags: tagged,
                patches: &p,
            },
            0.003,
        ),
        (
            Source {
                name: "hevc-10bit-limited-untagged.mp4",
                codec: &hevc10,
                chroma: "420",
                ycc: Ycc::new(BT709, 10, false),
                tags: None,
                patches: &p,
            },
            0.003,
        ),
        (
            Source {
                name: "prores-422hq-10bit-tagged.mov",
                codec: &prores_hq,
                chroma: "422",
                ycc: Ycc::new(BT709, 10, false),
                tags: tagged,
                patches: &p,
            },
            0.003,
        ),
        (
            Source {
                name: "prores-422hq-10bit-untagged.mov",
                codec: &prores_hq,
                chroma: "422",
                ycc: Ycc::new(BT709, 10, false),
                tags: None,
                patches: &p,
            },
            0.003,
        ),
        (
            Source {
                name: "prores-4444-10bit-tagged.mov",
                codec: &prores_4444,
                chroma: "444",
                ycc: Ycc::new(BT709, 10, false),
                tags: tagged,
                patches: &p,
            },
            0.003,
        ),
        (
            Source {
                name: "ffv1-10bit-444-limited-tagged.mkv",
                codec: &ffv1,
                chroma: "444",
                ycc: Ycc::new(BT709, 10, false),
                tags: tagged,
                patches: &p,
            },
            0.0006,
        ),
        (
            Source {
                name: "ffv1-8bit-420-limited-untagged.mkv",
                codec: &ffv1,
                chroma: "420",
                ycc: Ycc::new(BT709, 8, false),
                tags: None,
                patches: &p,
            },
            0.0006,
        ),
        (
            Source {
                name: "vp9-8bit-limited-tagged.webm",
                codec: &vp9,
                chroma: "420",
                ycc: Ycc::new(BT709, 8, false),
                tags: tagged,
                patches: &p,
            },
            0.006,
        ),
    ];
    let p3_video = Source {
        name: "ffv1-10bit-444-p3-tagged.mkv",
        codec: &ffv1,
        chroma: "444",
        ycc: Ycc::new(BT709, 10, false),
        tags: Some(("smpte432", "bt709", "bt709")),
        patches: &p,
    };
    let mut cases = cases;
    cases.push((p3_video, 0.0006));
    if !MAC {
        // Nothing here writes ProRes; pm-media's `prores_linux` reads the fixtures'.
        cases.retain(|(source, _)| !source.codec.contains(&"prores_videotoolbox"));
    }
    for (source, tol) in &cases {
        let (path, expected) = if !MAC && source.codec[1].ends_with("_videotoolbox") {
            source.export(dir.path())
        } else {
            source.write(dir.path())
        };
        let info = probe(&path);
        let doc = document(
            vec![clip_layer("clip", vec![])],
            vec![],
            json!({"clip": video_asset("clip", source.name, None)}),
            json!({}),
        );
        let m = media(&[("clip", &path)]);
        let got = patch_means(&png16(&doc, &m, dir.path(), source.name), W, H);
        let case = format!(
            "source {} ({} {} {}/{}/{}/{})",
            source.name,
            info.get("codec_name").map_or("?", |s| s),
            info.get("pix_fmt").map_or("?", |s| s),
            info.get("color_primaries").map_or("?", |s| s),
            info.get("color_transfer").map_or("?", |s| s),
            info.get("color_space").map_or("?", |s| s),
            info.get("color_range").map_or("?", |s| s),
        );
        // SMPTE 170M primaries are not Rec.709's: a colour-managed reading
        // converts them in linear light (as AVFoundation does).
        let gamut = if source.name.contains("601") {
            Some(SMPTE_C)
        } else if source.name.contains("p3") {
            Some(P3_D65)
        } else {
            None
        };
        let expected: Vec<[f64; 3]> = if let Some(gamut) = gamut {
            let m = mul(&invert(&to_xyz(REC709)), &to_xyz(gamut));
            expected
                .iter()
                .map(|p| apply(&m, p.map(srgb_decode)).map(|l| srgb_encode(l.clamp(0., 1.))))
                .collect()
        } else {
            expected
        };
        // What a 16-bit file can hold.
        let expected: Vec<[f64; 3]> = expected
            .iter()
            .map(|p| p.map(|v| v.clamp(0., 1.)))
            .collect();
        audit.patches(&case, &expected, &got, *tol);
    }

    // Stills: 8 and 16-bit PNG (no profile: sRGB by rule) and a JPEG.
    for (name, pix, tol) in [
        ("still-8bit.png", "rgb24", 0.0006),
        ("still-16bit.png", "rgb48le", 0.0006),
        ("still.jpg", "rgb24", 0.012),
    ] {
        let raw: Vec<u8> = (0..W * H)
            .flat_map(|i| {
                let v = p[patch_of(i % W, i / W, W, H)];
                if pix == "rgb24" {
                    v.map(|c| (c * 255.).round() as u8).to_vec()
                } else {
                    v.iter()
                        .flat_map(|c| ((c * 65535.).round() as u16).to_le_bytes())
                        .collect()
                }
            })
            .collect();
        let input = dir.path().join(format!("{name}.rgb"));
        std::fs::write(&input, raw).unwrap();
        let out = dir.path().join(name);
        let size = format!("{W}x{H}");
        let mut args = vec!["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", pix];
        args.extend(["-s", &size, "-i", input.to_str().unwrap(), "-frames:v", "1"]);
        if name.ends_with(".jpg") {
            args.extend(["-c:v", "mjpeg", "-q:v", "1", "-pix_fmt", "yuvj444p"]);
        }
        args.push(out.to_str().unwrap());
        run("ffmpeg", &args);
        let expected: Vec<[f64; 3]> = if pix == "rgb24" {
            chart8()
        } else {
            p.iter()
                .map(|v| v.map(|c| (c * 65535.).round() / 65535.))
                .collect()
        };
        let doc = document(
            vec![image_layer("still")],
            vec![],
            json!({"still": image_asset("still", name)}),
            json!({}),
        );
        let m = media(&[("still", &out)]);
        let got = patch_means(&png16(&doc, &m, dir.path(), name), W, H);
        audit.patches(&format!("still {name}"), &expected, &got, tol);
    }
    // Display P3 stills, as iPhone photos carry: the codes are P3, read
    // through the profile into Rec.709 (linear-light conversion, clipped).
    let profile = "/System/Library/ColorSync/Profiles/Display P3.icc";
    let to709 = mul(&invert(&to_xyz(REC709)), &to_xyz(P3_D65));
    let expected: Vec<[f64; 3]> = chart8()
        .iter()
        .map(|v| apply(&to709, v.map(srgb_decode)).map(|l| srgb_encode(l.clamp(0., 1.))))
        .collect();
    for (name, format, tol) in [("p3.png", "png", 0.0015), ("p3.heic", "heic", 0.012)] {
        let plain = dir.path().join("still-8bit.png");
        let out = dir.path().join(name);
        if MAC {
            let status = std::process::Command::new("sips")
                .args(["-e", profile, "-s", "format", format])
                .arg(&plain)
                .arg("--out")
                .arg(&out)
                .output()
                .unwrap();
            assert!(status.status.success(), "sips wrote {name}");
        } else if format == "png" {
            with_p3_profile(&plain, &out);
        } else {
            // Nothing here writes HEIC; pm-media reads the fixtures'.
            continue;
        }
        let doc = document(
            vec![image_layer("still")],
            vec![],
            json!({"still": image_asset("still", name)}),
            json!({}),
        );
        let m = media(&[("still", &out)]);
        let got = patch_means(&png16(&doc, &m, dir.path(), name), W, H);
        audit.patches(
            &format!("still {name} (Display P3 profile)"),
            &expected,
            &got,
            tol,
        );
    }
    audit.finish("sources");
}

/// The 8-bit PNG `plain` again, its codes as they are, with the Display P3
/// profile a fixture carries.
fn with_p3_profile(plain: &Path, out: &Path) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../engine/fixtures/still-avif-icc-p3-alpha.avif");
    let bytes = std::fs::read(fixture).unwrap();
    let at = bytes.windows(8).position(|w| w == b"colrprof").unwrap() + 8;
    let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let mut reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(plain).unwrap()))
        .read_info()
        .unwrap();
    let mut codes = vec![0; reader.output_buffer_size().unwrap()];
    let read = reader.next_frame(&mut codes).unwrap();
    let mut info = png::Info::with_size(read.width, read.height);
    info.color_type = read.color_type;
    info.bit_depth = read.bit_depth;
    info.icc_profile = Some(bytes[at..at + len].to_vec().into());
    png::Encoder::with_info(std::fs::File::create(out).unwrap(), info)
        .unwrap()
        .write_header()
        .unwrap()
        .write_image_data(&codes[..read.buffer_size()])
        .unwrap();
}

/// A camera's name, its Color Space Transform gamut and transfer, its
/// Interpret Footage primaries and transfer, its curve and gamut.
type Camera = (
    &'static str,
    f64,
    f64,
    &'static str,
    &'static str,
    fn(f64) -> f64,
    [[f64; 2]; 3],
);

/// A 10-bit 4:4:4 lossless clip of log codes, tagged Rec.709 as many camera
/// files are: grey steps and colours, each channel a code value 0..1.
fn log_patches() -> Vec<[f64; 3]> {
    let mut v: Vec<[f64; 3]> = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8]
        .iter()
        .map(|g| [*g; 3])
        .collect();
    v.extend([
        [0.55, 0.45, 0.40],
        [0.40, 0.48, 0.55],
        [0.60, 0.35, 0.35],
        [0.35, 0.55, 0.35],
        [0.35, 0.35, 0.60],
        [0.50, 0.50, 0.35],
        [0.45, 0.38, 0.55],
        [0.42, 0.42, 0.42],
    ]);
    v.extend([
        [0.30, 0.32, 0.34],
        [0.62, 0.58, 0.52],
        [0.25, 0.25, 0.25],
        [0.65, 0.65, 0.65],
        [0.52, 0.41, 0.37],
        [0.38, 0.44, 0.50],
        [0.33, 0.30, 0.28],
        [0.47, 0.47, 0.47],
    ]);
    v
}

/// Camera log (item 1): camera log through Color Space Transform and through Interpret
/// Footage, against each vendor's published curve and gamut.
#[test]
fn camera_log_converts_as_each_vendor_publishes() {
    let dir = tempfile::tempdir().unwrap();
    let mut audit = Audit::default();
    let p = log_patches();
    let source = Source {
        name: "log.mkv",
        codec: &["-c:v", "ffv1", "-level", "3"],
        chroma: "444",
        ycc: Ycc::new(BT709, 10, false),
        tags: Some(("bt709", "bt709", "bt709")),
        patches: &p,
    };
    let (path, codes) = source.write(dir.path());
    let m = media(&[("clip", &path)]);
    let to709 = |g: [[f64; 2]; 3]| mul(&invert(&to_xyz(REC709)), &to_xyz(g));
    // (name, CST gamut, CST transfer, interpret primaries, transfer, curve, gamut)
    let cameras: [Camera; 6] = [
        (
            "Apple Log / Rec.2020",
            2.,
            9.,
            "bt2020",
            "appleLog",
            apple_log,
            REC2020,
        ),
        (
            "Apple Log 2 / Apple Wide Gamut",
            12.,
            9.,
            "appleWideGamut",
            "appleLog",
            apple_log,
            APPLE_WIDE_GAMUT,
        ),
        (
            "S-Log3 / S-Gamut3.Cine",
            6.,
            10.,
            "sGamut3Cine",
            "sLog3",
            s_log3,
            S_GAMUT3_CINE,
        ),
        ("V-Log / V-Gamut", 7., 11., "vGamut", "vLog", v_log, V_GAMUT),
        (
            "LogC3 EI800 / AWG3",
            8.,
            12.,
            "awgGen3",
            "logC3",
            log_c3,
            AWG3,
        ),
        ("LogC4 / AWG4", 9., 13., "awgGen4", "logC4", log_c4, AWG4),
    ];
    for (name, gamut, transfer, prim, trc, curve, primaries) in cameras {
        let matrix = to709(primaries);
        let expected: Vec<[f64; 3]> = codes
            .iter()
            .map(|c| {
                let linear = apply(&matrix, c.map(curve));
                linear.map(|l| srgb_encode(l.clamp(0., 1.)))
            })
            .collect();
        // Tone Mapping None: the curve as published (the effect's default,
        // Perceptual, tone maps a log for an SDR display; checked below).
        let cst = fx(
            "cst",
            "colorSpaceTransform",
            1,
            &[
                ("inputGamut", gamut),
                ("inputTransfer", transfer),
                ("toneMapping", 0.),
            ],
        );
        // The effect reads the layer from working storage: half float in a
        // 16-bit project (the codes rounded to 11 significant bits, under
        // half a 10-bit code), float in a 32-bit one.
        for (depth, round) in [(16, half as fn(f64) -> f64), (32, |v| v)] {
            let expected: Vec<[f64; 3]> = codes
                .iter()
                .map(|c| {
                    let linear = apply(&matrix, c.map(|v| curve(round(v))));
                    linear.map(|l| srgb_encode(l.clamp(0., 1.)))
                })
                .collect();
            let doc = document(
                vec![clip_layer("clip", vec![cst.clone()])],
                vec![],
                json!({"clip": video_asset("clip", "log.mkv", None)}),
                json!({"colorDepth": depth}),
            );
            let got = patch_means(
                &png16(&doc, &m, dir.path(), &format!("cst-{prim}-{depth}")),
                W,
                H,
            );
            audit.patches(
                &format!("CST {name} → Rec.709 sRGB ({depth}-bit project)"),
                &expected,
                &got,
                0.0008,
            );
        }

        // The curve as published: Tone Mapping None (an Apple Log source in
        // an SDR project otherwise takes Apple's Rec.709 look, pinned in
        // pm-color's apple_log tests and pm-render's footage test).
        let doc = document(
            vec![clip_layer("clip", vec![])],
            vec![],
            json!({"clip": video_asset("clip", "log.mkv",
                Some(json!({"primaries": prim, "transfer": trc, "toneMapping": "none"})))}),
            json!({}),
        );
        let got = patch_means(
            &png16(&doc, &m, dir.path(), &format!("interp-{prim}")),
            W,
            H,
        );
        audit.patches(&format!("Interpret {name}"), &expected, &got, 0.0008);

        // Tone mapped for an SDR project, the two ways a colourist reaches it
        // (Interpret Footage's default; the transform's Perceptual, or its
        // Apple Log look for Apple Log): one picture.
        let (tone, label) = if trc == "appleLog" {
            (7., "Apple Log look")
        } else {
            (6., "Perceptual")
        };
        let tone_doc = |effects: Vec<Value>, interpret: Option<Value>| {
            document(
                vec![clip_layer("clip", effects)],
                vec![],
                json!({"clip": video_asset("clip", "log.mkv", interpret)}),
                json!({"colorDepth": 32}),
            )
        };
        let by_effect = tone_doc(
            vec![fx(
                "cst",
                "colorSpaceTransform",
                1,
                &[
                    ("inputGamut", gamut),
                    ("inputTransfer", transfer),
                    ("toneMapping", tone),
                ],
            )],
            None,
        );
        let by_interpret = tone_doc(vec![], Some(json!({"primaries": prim, "transfer": trc})));
        let effect = patch_means(
            &png16(&by_effect, &m, dir.path(), &format!("cst-tone-{prim}")),
            W,
            H,
        );
        let footage = patch_means(
            &png16(
                &by_interpret,
                &m,
                dir.path(),
                &format!("interp-tone-{prim}"),
            ),
            W,
            H,
        );
        audit.patches(
            &format!("CST {label} = Interpret Footage default, {name}"),
            &footage,
            &effect,
            0.0008,
        );
    }
    // A camera LUT on interpreted footage: Input Space LogC3 (AWG3) turns
    // the working picture back into LogC3 codes for a table made for them
    // (LogC3 → Rec.709 display, built here from ARRI's formula), Output
    // Space the project's display encoding. Same picture as the formula,
    // within a 33-point table's interpolation.
    let n = 33;
    let matrix = to709(AWG3);
    let mut text = format!("LUT_3D_SIZE {n}\n");
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let code = [r, g, b].map(|i| i as f64 / (n - 1) as f64);
                let v = apply(&matrix, code.map(log_c3)).map(|l| srgb_encode(l.clamp(0., 1.)));
                let _ = writeln!(text, "{:.7} {:.7} {:.7}", v[0], v[1], v[2]);
            }
        }
    }
    let lut = dir.path().join("LogC3-to-Rec709.cube");
    std::fs::write(&lut, text).unwrap();
    let m = media(&[("clip", &path), ("lut", &lut)]);
    let mut camera = lut_fx("lut");
    camera["p"]["inputSpace"] = channel(json!(6));
    let doc = document(
        vec![clip_layer("clip", vec![camera])],
        vec![],
        json!({
            // Tone Mapping None: the LUT reads scene light (an SDR project
            // otherwise tone maps the log first).
            "clip": video_asset("clip", "log.mkv", Some(json!({"primaries": "awgGen3", "transfer": "logC3", "toneMapping": "none"}))),
            "lut": {"id": "lut", "name": "LogC3-to-Rec709.cube", "kind": "lut", "format": "cube"},
        }),
        json!({}),
    );
    // The reference: FFmpeg's lut3d on the file's own log codes (a 16-bit
    // PNG of them), so the table's interpolation is the same on both sides.
    let raw: Vec<u8> = (0..W * H)
        .flat_map(|i| {
            codes[patch_of(i % W, i / W, W, H)]
                .iter()
                .flat_map(|c| ((c * 65535.).round() as u16).to_le_bytes())
                .collect::<Vec<_>>()
        })
        .collect();
    let input = dir.path().join("log-codes.rgb");
    std::fs::write(&input, raw).unwrap();
    let reference = dir.path().join("log-codes-lut.png");
    let size = format!("{W}x{H}");
    let filter = format!("lut3d=file={}:interp=tetrahedral", lut.to_str().unwrap());
    run(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb48le",
            "-s",
            &size,
            "-i",
            input.to_str().unwrap(),
            "-vf",
            &filter,
            "-pix_fmt",
            "rgb48be",
            reference.to_str().unwrap(),
        ],
    );
    let expected = patch_means(&decode(&reference, 0, Ycc::new(BT709, 8, true)).0, W, H);
    let got = patch_means(&png16(&doc, &m, dir.path(), "lut-logc3"), W, H);
    audit.patches(
        "LUT in LogC3 space on LogC3-interpreted footage vs ffmpeg lut3d on the log codes",
        &expected,
        &got,
        0.002,
    );
    mid_grey_lands_on_the_bt709_code(dir.path(), &mut audit);
    audit.finish("camera_log");
}

/// The BT.709 OETF.
fn bt709_oetf(l: f64) -> f64 {
    if l < 0.018 {
        4.5 * l
    } else {
        1.099 * l.powf(0.45) - 0.099
    }
}

/// The code a camera curve gives scene light `y` (bisection on the curve).
fn log_code(curve: fn(f64) -> f64, y: f64) -> f64 {
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..60 {
        let mid = (lo + hi) / 2.;
        if curve(mid) < y { lo = mid } else { hi = mid }
    }
    lo
}

/// Mid grey where the standard puts it: 18 % scene grey through each camera
/// log's default in an SDR project (Interpret Footage, Perceptual) lands on
/// the BT.709 OETF's code 0.409 (104 of 255), as the camera's own Rec.709
/// output and the makers' LUTs place it (ARRI 102, Panasonic 108), not on
/// 0.18 light (code 118). The SDR system OOTF, `pm_color::perceptual`.
fn mid_grey_lands_on_the_bt709_code(dir: &Path, audit: &mut Audit) {
    let cameras: [(&str, &str, &str, fn(f64) -> f64); 4] = [
        ("S-Log3", "sGamut3Cine", "sLog3", s_log3),
        ("V-Log", "vGamut", "vLog", v_log),
        ("LogC3 EI800", "awgGen3", "logC3", log_c3),
        ("LogC4", "awgGen4", "logC4", log_c4),
    ];
    let mut p: Vec<[f64; 3]> = cameras.iter().map(|c| [log_code(c.3, 0.18); 3]).collect();
    p.resize(COLS * ROWS, [0.5; 3]);
    let source = Source {
        name: "grey.mkv",
        codec: &["-c:v", "ffv1", "-level", "3"],
        chroma: "444",
        ycc: Ycc::new(BT709, 10, false),
        tags: Some(("bt709", "bt709", "bt709")),
        patches: &p,
    };
    let (path, codes) = source.write(dir);
    let m = media(&[("clip", &path)]);
    for (i, (name, prim, trc, curve)) in cameras.into_iter().enumerate() {
        let doc = document(
            vec![clip_layer("clip", vec![])],
            vec![],
            json!({"clip": video_asset("clip", "grey.mkv", Some(json!({"primaries": prim, "transfer": trc})))}),
            json!({"colorDepth": 32}),
        );
        let got = patch_means(&png16(&doc, &m, dir, &format!("grey-{trc}")), W, H)[i];
        // Neutral, below the shoulder's knee: the OETF of the file's grey.
        let want = bt709_oetf(curve(codes[i][1]));
        audit.patches(&format!("{name} 18 % grey, Interpret default = BT.709 OETF"), &[[want; 3]], &[got], 0.0008);
        let code = (got[1] * 255.).round();
        audit.row(
            &format!("{name} 18 % grey, 8-bit code"),
            "104 ± 2 (BT.709 OETF of 0.18)",
            code,
            (102. ..=106.).contains(&code),
        );
    }
}


/// The look a .cube and a .3dl hold: bends and mixes the channels.
fn look(r: f64, g: f64, b: f64) -> [f64; 3] {
    let curve = |v: f64| v * v * (3. - 2. * v);
    [
        (0.85 * curve(r) + 0.1 * g + 0.03).min(1.),
        0.9 * curve(g) + 0.06 * b,
        (0.8 * b.powf(1.1) + 0.12 * r + 0.02).min(1.),
    ]
}

const LUT_SIZE: usize = 17;

fn cube() -> String {
    let at = |i: usize| i as f64 / (LUT_SIZE - 1) as f64;
    let mut text = format!("TITLE \"audit\"\nLUT_3D_SIZE {LUT_SIZE}\n");
    // Red changes fastest.
    for b in 0..LUT_SIZE {
        for g in 0..LUT_SIZE {
            for r in 0..LUT_SIZE {
                let v = look(at(r), at(g), at(b));
                let _ = writeln!(text, "{:.7} {:.7} {:.7}", v[0], v[1], v[2]);
            }
        }
    }
    text
}

/// The same look as an Autodesk .3dl: a 10-bit input mesh, 12-bit outputs,
/// blue changing fastest.
fn three_dl() -> String {
    let mesh: Vec<String> = (0..LUT_SIZE)
        .map(|i| (i * 1023 / (LUT_SIZE - 1)).to_string())
        .collect();
    let at = |i: usize| (i * 1023 / (LUT_SIZE - 1)) as f64 / 1023.;
    let mut text = mesh.join(" ") + "\n";
    for r in 0..LUT_SIZE {
        for g in 0..LUT_SIZE {
            for b in 0..LUT_SIZE {
                let v = look(at(r), at(g), at(b)).map(|c| (c * 4095.).round() as u32);
                let _ = writeln!(text, "{} {} {}", v[0], v[1], v[2]);
            }
        }
    }
    text
}

/// The wheels' published model (`grade.rs`, design/surfaces/colour.md): lift,
/// gain and offset as a CDL slope and offset, gamma as power 2^−gamma, then
/// saturation about Rec.709 luma.
fn wheels(
    x: [f64; 3],
    lift: [f64; 3],
    gamma: [f64; 3],
    gain: [f64; 3],
    offset: [f64; 3],
    sat: f64,
) -> [f64; 3] {
    let y: [f64; 3] = std::array::from_fn(|c| {
        let v = x[c] * gain[c] * (1. - lift[c]) + gain[c] * lift[c] + offset[c];
        if v > 0. {
            v.powf(2f64.powf(-gamma[c]))
        } else {
            v
        }
    });
    let l = 0.2126 * y[0] + 0.7152 * y[1] + 0.0722 * y[2];
    y.map(|v| l + (v - l) * sat)
}

/// Monotone cubic (Fritsch–Carlson) through points, straight beyond them.
fn curve(points: &[(f64, f64)], v: f64) -> f64 {
    let n = points.len();
    let slope = |i: usize| (points[i + 1].1 - points[i].1) / (points[i + 1].0 - points[i].0);
    let tangent = |i: usize| {
        if i == 0 {
            return slope(0);
        }
        if i == n - 1 {
            return slope(n - 2);
        }
        let (a, b) = (slope(i - 1), slope(i));
        if a * b <= 0. {
            return 0.;
        }
        let (ha, hb) = (points[i].0 - points[i - 1].0, points[i + 1].0 - points[i].0);
        3. * (ha + hb) / ((2. * hb + ha) / a + (hb + 2. * ha) / b)
    };
    if v <= points[0].0 {
        return points[0].1 + tangent(0) * (v - points[0].0);
    }
    if v >= points[n - 1].0 {
        return points[n - 1].1 + tangent(n - 1) * (v - points[n - 1].0);
    }
    let i = (0..n - 1).rev().find(|&i| v >= points[i].0).unwrap();
    let h = points[i + 1].0 - points[i].0;
    let t = (v - points[i].0) / h;
    let (t2, t3) = (t * t, t * t * t);
    (2. * t3 - 3. * t2 + 1.) * points[i].1
        + (t3 - 2. * t2 + t) * h * tangent(i)
        + (-2. * t3 + 3. * t2) * points[i + 1].1
        + (t3 - t2) * h * tangent(i + 1)
}

fn curve_fx(id: &str, channel: f64, points: &[(f64, f64)]) -> Value {
    let mut params = vec![
        ("channel".to_owned(), channel),
        ("count".to_owned(), points.len() as f64),
    ];
    for (i, (x, y)) in points.iter().enumerate() {
        params.push((format!("x{i}"), *x));
        params.push((format!("y{i}"), *y));
    }
    let p: Vec<(&str, f64)> = params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    fx(id, "colorCurves", 1, &p)
}

/// Grading (item 2): wheels, curves, LUTs, CDL and their order, on the chart.
#[test]
fn grades_match_their_published_formulas() {
    let dir = tempfile::tempdir().unwrap();
    let mut audit = Audit::default();
    let p = chart8();
    let none = MediaCatalog::default();
    let render = |grade: Vec<Value>, assets: Value, m: &MediaCatalog, name: &str| {
        let doc = document(chart_layers(&p, 100.), grade, assets, json!({}));
        patch_means(&png16(&doc, m, dir.path(), name), W, H)
    };
    let held = |v: Vec<[f64; 3]>| -> Vec<[f64; 3]> {
        v.into_iter().map(|p| p.map(|c| c.clamp(0., 1.))).collect()
    };
    let plain = render(vec![], json!({}), &none, "plain");
    audit.patches("ungraded chart", &p, &plain, 0.0006);
    // Reset: every control at its neutral, as a double-click leaves it,
    // changes no bit of the picture.
    let mut neutral: Vec<(String, f64)> = vec![
        ("temperature".into(), 0.),
        ("tint".into(), 0.),
        ("exposure".into(), 0.),
        ("contrast".into(), 0.),
        ("pivot".into(), 0.435),
        ("saturation".into(), 100.),
    ];
    for (wheel, value) in [("lift", 0.), ("gamma", 0.), ("gain", 1.), ("offset", 0.)] {
        for channel in ["Master", "Red", "Green", "Blue"] {
            neutral.push((format!("{wheel}{channel}"), value));
        }
    }
    let neutral: Vec<(&str, f64)> = neutral.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let reset = render(
        vec![
            fx("w", "colorWheels", 1, &neutral),
            curve_fx("c", 0., &[(0., 0.), (1., 1.)]),
        ],
        json!({}),
        &none,
        "reset",
    );
    audit.patches(
        "Color Wheels and Curves at neutral (reset) vs ungraded, bit for bit",
        &plain,
        &reset,
        0.,
    );

    // Wheels, one control at a time, then all of them.
    let zero = [0.; 3];
    let one = [1.; 3];
    for (name, params, lift, gamma, gain, offset, sat) in [
        (
            "Lift master 0.1",
            vec![("liftMaster", 0.1)],
            [0.1; 3],
            zero,
            one,
            zero,
            1.,
        ),
        (
            "Gamma master 0.5",
            vec![("gammaMaster", 0.5)],
            zero,
            [0.5; 3],
            one,
            zero,
            1.,
        ),
        (
            "Gain master 1.25",
            vec![("gainMaster", 1.25)],
            zero,
            zero,
            [1.25; 3],
            zero,
            1.,
        ),
        (
            "Offset master -0.05",
            vec![("offsetMaster", -0.05)],
            zero,
            zero,
            one,
            [-0.05; 3],
            1.,
        ),
        (
            "Saturation 40 %",
            vec![("saturation", 40.)],
            zero,
            zero,
            one,
            zero,
            0.4,
        ),
        (
            "Lift R 0.05, Gamma B -0.3, Gain G 0.9, Offset R 0.02, Sat 120 %",
            vec![
                ("liftRed", 0.05),
                ("gammaBlue", -0.3),
                ("gainGreen", 0.9),
                ("offsetRed", 0.02),
                ("saturation", 120.),
            ],
            [0.05, 0., 0.],
            [0., 0., -0.3],
            [1., 0.9, 1.],
            [0.02, 0., 0.],
            1.2,
        ),
    ] {
        let got = render(
            vec![fx("w", "colorWheels", 1, &params)],
            json!({}),
            &none,
            "wheels",
        );
        let expected = held(
            p.iter()
                .map(|x| wheels(*x, lift, gamma, gain, offset, sat))
                .collect(),
        );
        audit.patches(&format!("Color Wheels {name}"), &expected, &got, 0.0008);
    }

    // Curves: a master S and a red lift.
    let s = [(0., 0.), (0.25, 0.18), (0.5, 0.5), (0.75, 0.82), (1., 1.)];
    let got = render(vec![curve_fx("c", 0., &s)], json!({}), &none, "curves");
    let expected = held(p.iter().map(|x| x.map(|v| curve(&s, v))).collect());
    audit.patches("Color Curves master S", &expected, &got, 0.0008);
    let red = [(0., 0.05), (0.6, 0.7), (1., 1.)];
    let got = render(
        vec![curve_fx("c", 1., &red)],
        json!({}),
        &none,
        "curves-red",
    );
    let expected = held(p.iter().map(|x| [curve(&red, x[0]), x[1], x[2]]).collect());
    audit.patches("Color Curves red", &expected, &got, 0.0008);

    // Order on a layer: curve then gain is not gain then curve.
    let gamma_up = [(0., 0.), (0.5, 0.7), (1., 1.)];
    let got = render(
        vec![
            curve_fx("c", 0., &gamma_up),
            fx("w", "colorWheels", 1, &[("gainMaster", 0.8)]),
        ],
        json!({}),
        &none,
        "order",
    );
    let expected = held(
        p.iter()
            .map(|x| x.map(|v| curve(&gamma_up, v) * 0.8))
            .collect(),
    );
    audit.patches(
        "Order: Curves then Wheels gain 0.8",
        &expected,
        &got,
        0.0008,
    );

    // LUTs against FFmpeg's lut3d (tetrahedral) on the same frame.
    let cube_path = dir.path().join("Look.cube");
    std::fs::write(&cube_path, cube()).unwrap();
    let tdl_path = dir.path().join("Look.3dl");
    std::fs::write(&tdl_path, three_dl()).unwrap();
    let plain_png = dir.path().join("plain.png");
    for (asset, path, format) in [("cube", &cube_path, "cube"), ("tdl", &tdl_path, "3dl")] {
        let reference = dir.path().join(format!("ffmpeg-{format}.png"));
        let filter = format!("lut3d=file={}:interp=tetrahedral", path.to_str().unwrap());
        run(
            "ffmpeg",
            &[
                "-v",
                "error",
                "-y",
                "-i",
                plain_png.to_str().unwrap(),
                "-vf",
                &filter,
                "-pix_fmt",
                "rgb48be",
                reference.to_str().unwrap(),
            ],
        );
        let expected = patch_means(&decode(&reference, 0, Ycc::new(BT709, 8, true)).0, W, H);
        let m = media(&[(asset, path)]);
        let got = render(
            vec![lut_fx(asset)],
            json!({asset: {"id": asset, "name": format!("Look.{format}"), "kind": "lut", "format": format}}),
            &m,
            &format!("lut-{format}"),
        );
        // FFmpeg divides 12-bit .3dl codes by 4096, not 4095: 0.00025 at white.
        audit.patches(
            &format!("LUT .{format} vs ffmpeg lut3d"),
            &expected,
            &got,
            0.001,
        );
        // And against the look itself (the table's own interpolation error
        // of a 17-point table).
        let exact: Vec<[f64; 3]> = p.iter().map(|x| look(x[0], x[1], x[2])).collect();
        audit.patches(
            &format!("LUT .{format} vs the look's formula"),
            &exact,
            &got,
            0.004,
        );
    }

    // ASC CDL imported onto Color Wheels.
    let cc = r#"<?xml version="1.0" encoding="UTF-8"?>
<ColorCorrection id="audit">
  <SOPNode><Slope>1.1 0.95 0.9</Slope><Offset>0.02 -0.01 0.03</Offset><Power>0.9 1.1 1.2</Power></SOPNode>
  <SatNode><Saturation>0.8</Saturation></SatNode>
</ColorCorrection>"#;
    let cdl = pm_color::cdl::parse(cc).unwrap();
    let params = pm_color::cdl::to_wheels(&cdl).unwrap();
    let params: Vec<(&str, f64)> = params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let got = render(
        vec![fx("w", "colorWheels", 1, &params)],
        json!({}),
        &none,
        "cdl",
    );
    let (slope, offset, power, sat) = ([1.1, 0.95, 0.9], [0.02, -0.01, 0.03], [0.9, 1.1, 1.2], 0.8);
    // ASC v1.2 clamps the SOP result to 0..1 before power; the wheels (as
    // OCIO's no-clamp CDL style) keep it. The two agree wherever the SOP
    // stays in 0..1; elsewhere the unclamped form is the reference and the
    // difference from the clamped one is recorded.
    let cdl = |x: &[f64; 3], clamp: bool| -> [f64; 3] {
        let sop: [f64; 3] = std::array::from_fn(|c| {
            let v = x[c] * slope[c] + offset[c];
            let v = if clamp { v.clamp(0., 1.) } else { v };
            if v > 0. { v.powf(power[c]) } else { v }
        });
        let l = 0.2126 * sop[0] + 0.7152 * sop[1] + 0.0722 * sop[2];
        sop.map(|v| (l + (v - l) * sat).clamp(0., 1.))
    };
    for (i, x) in p.iter().enumerate() {
        let inside = (0..3).all(|c| (0. ..=1.).contains(&(x[c] * slope[c] + offset[c])));
        let case = if inside {
            "ASC CDL (.cc) on Color Wheels vs ASC v1.2"
        } else {
            "ASC CDL (.cc) on Color Wheels, SOP outside 0–1, vs the unclamped CDL"
        };
        let expected = cdl(x, inside);
        audit.patches(
            &format!("{case} (patch {i})"),
            &[expected],
            &got[i..=i],
            0.0008,
        );
        if !inside {
            let clamped = cdl(x, true);
            let worst = (0..3)
                .map(|c| (clamped[c] - got[i][c]).abs())
                .fold(0., f64::max);
            audit.row(
                &format!("ASC CDL patch {i}: difference from ASC v1.2's clamped form (recorded)"),
                rgb(&clamped),
                format!("{} (Δ {worst:.4})", rgb(&got[i])),
                true,
            );
        }
    }
    // The same grades in a linear-blending project: grading works on the
    // display-encoded picture there too (pm-fx-defs grade.rs), so the
    // formulas are the same.
    let linear = |grade: Vec<Value>, assets: Value, m: &MediaCatalog, name: &str| {
        let doc = document(
            chart_layers(&p, 100.),
            grade,
            assets,
            json!({"color": {"linearBlending": true}}),
        );
        patch_means(&png16(&doc, m, dir.path(), name), W, H)
    };
    let got = linear(vec![], json!({}), &none, "linear-plain");
    audit.patches("linear blending: ungraded chart", &p, &got, 0.0006);
    let got = linear(
        vec![fx(
            "w",
            "colorWheels",
            1,
            &[
                ("liftMaster", 0.1),
                ("gammaMaster", 0.5),
                ("saturation", 40.),
            ],
        )],
        json!({}),
        &none,
        "linear-wheels",
    );
    let expected = held(
        p.iter()
            .map(|x| wheels(*x, [0.1; 3], [0.5; 3], one, zero, 0.4))
            .collect(),
    );
    audit.patches(
        "linear blending: Color Wheels lift 0.1, gamma 0.5, sat 40 %",
        &expected,
        &got,
        0.0008,
    );
    let got = linear(
        vec![curve_fx("c", 0., &s)],
        json!({}),
        &none,
        "linear-curves",
    );
    let expected = held(p.iter().map(|x| x.map(|v| curve(&s, v))).collect());
    audit.patches(
        "linear blending: Color Curves master S",
        &expected,
        &got,
        0.0008,
    );
    let m = media(&[("cube", &cube_path)]);
    let got = linear(
        vec![lut_fx("cube")],
        json!({"cube": {"id": "cube", "name": "Look.cube", "kind": "lut", "format": "cube"}}),
        &m,
        "linear-lut",
    );
    let reference = dir.path().join("ffmpeg-cube.png");
    let expected = patch_means(&decode(&reference, 0, Ycc::new(BT709, 8, true)).0, W, H);
    audit.patches(
        "linear blending: LUT .cube vs ffmpeg lut3d",
        &expected,
        &got,
        0.001,
    );
    audit.finish("grading");
}


/// Scopes (item 3) read the shown frame: levels where the patch values put them,
/// 75 % bars on the vectorscope's targets, legal and full-range clips alike.
#[test]
fn scopes_put_patches_at_their_levels_and_targets() {
    let dir = tempfile::tempdir().unwrap();
    let mut audit = Audit::default();
    let service = EngineService::start(pm_gpu::Gpu::new("colour-audit-scopes").unwrap()).unwrap();
    let config = pm_render::scopes::ScopeConfig::PANEL;
    let (columns, levels, bins) = (
        config.columns as usize,
        config.levels as usize,
        config.vector_bins as usize,
    );
    let level = |v: f64| (v.clamp(0., 1.) * (levels - 1) as f64).round() as usize;
    // The densest waveform level in the columns at a patch's middle.
    let waveform_level = |counts: &[u32], i: usize| -> usize {
        let col = i % COLS;
        let c0 = col * columns / COLS + columns / COLS / 2;
        (0..levels)
            .max_by_key(|l| counts[l * columns + c0])
            .unwrap()
    };
    let p = chart8();
    let doc = document(chart_layers(&p, 100.), vec![], json!({}), json!({}));
    let (_, scope) = viewer_frame(&service, &doc, &MediaCatalog::default(), 1., Some(config));
    let scope = scope.unwrap();
    // Waveform and parade: the top row of each column is the grey ramp, but
    // a column also holds the bars and colours below it, so each patch is
    // read alone in a chart of only that row.
    for row in 0..ROWS {
        let solo: Vec<[f64; 3]> = (0..COLS * ROWS).map(|i| p[row * COLS + i % COLS]).collect();
        let doc = document(chart_layers(&solo, 100.), vec![], json!({}), json!({}));
        let (_, s) = viewer_frame(&service, &doc, &MediaCatalog::default(), 1., Some(config));
        let s = s.unwrap();
        for col in 0..COLS {
            let v = p[row * COLS + col];
            let luma = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
            let got = waveform_level(&s.waveform, col);
            audit.row(
                &format!("Waveform patch {} (luma {:.3})", row * COLS + col, luma),
                format!("level {} of {}", level(luma), levels - 1),
                format!("level {got}"),
                got.abs_diff(level(luma)) <= 1,
            );
            for (c, name) in ["R", "G", "B"].iter().enumerate() {
                let got = waveform_level(&s.parade[c], col);
                audit.row(
                    &format!("Parade {name} patch {}", row * COLS + col),
                    format!("level {}", level(v[c])),
                    format!("level {got}"),
                    got.abs_diff(level(v[c])) <= 1,
                );
            }
        }
    }
    // Vectorscope: each 75 % bar's bin against the target box the panel
    // draws (pm-shell scopes.rs `vector_lines`: (cb + 0.5)(n − 1), (cr + 0.5)(n − 1)).
    let (kr, kb) = BT709;
    for (i, &v) in p.iter().enumerate().take(15).skip(9) {
        let y = kr * v[0] + (1. - kr - kb) * v[1] + kb * v[2];
        let cb = (v[2] - y) / (2. * (1. - kb));
        let cr = (v[0] - y) / (2. * (1. - kr));
        let target = (
            ((cb + 0.5) * (bins - 1) as f64) as usize,
            ((cr + 0.5) * (bins - 1) as f64) as usize,
        );
        let (mut best, mut at) = (0, (0, 0));
        for r in 0..bins {
            for c in 0..bins {
                let n = scope.vectorscope[r * bins + c];
                if n > best {
                    best = n;
                    at = (c, r);
                }
            }
        }
        // The bar's own bin: the densest one near the target.
        let mut near = (0, (0, 0));
        for r in target.1.saturating_sub(4)..(target.1 + 5).min(bins) {
            for c in target.0.saturating_sub(4)..(target.0 + 5).min(bins) {
                let n = scope.vectorscope[r * bins + c];
                if n > near.0 {
                    near = (n, (c, r));
                }
            }
        }
        let patch_pixels = (W / COLS * H / ROWS) as u32;
        let _ = (best, at);
        audit.row(
            &format!("Vectorscope 75 % bar patch {i} (Cb {cb:.3}, Cr {cr:.3})"),
            format!("bin {:?} ± 1, {patch_pixels} px", target),
            format!("bin {:?}, {} px", near.1, near.0),
            near.0 >= patch_pixels * 9 / 10
                && near.1.0.abs_diff(target.0) <= 1
                && near.1.1.abs_diff(target.1) <= 1,
        );
    }
    // Legal and full-range clips: black at 0, white at 100.
    let greys = [
        [0.; 3], [1.; 3], [0.5; 3], [0.25; 3], [0.75; 3], [0.1; 3], [0.9; 3], [0.6; 3],
    ];
    let solo: Vec<[f64; 3]> = (0..COLS * ROWS).map(|i| greys[i % COLS]).collect();
    for full in [false, true] {
        let name = if full { "full.mkv" } else { "legal.mkv" };
        let (path, _) = Source {
            name,
            codec: &["-c:v", "ffv1", "-level", "3"],
            chroma: "444",
            ycc: Ycc::new(BT709, 10, full),
            tags: Some(("bt709", "bt709", "bt709")),
            patches: &solo,
        }
        .write(dir.path());
        let doc = document(
            vec![clip_layer("clip", vec![])],
            vec![],
            json!({"clip": video_asset("clip", name, None)}),
            json!({}),
        );
        let (_, s) = viewer_frame(&service, &doc, &media(&[("clip", &path)]), 1., Some(config));
        let s = s.unwrap();
        for (col, g) in greys.iter().enumerate() {
            let got = waveform_level(&s.waveform, col);
            audit.row(
                &format!(
                    "Waveform {} range clip, grey {}",
                    if full { "full" } else { "legal" },
                    g[0]
                ),
                format!("level {} ({} %)", level(g[0]), (g[0] * 100.).round()),
                format!("level {got}"),
                got.abs_diff(level(g[0])) <= 1,
            );
        }
    }
    // A linear-blending project reads the same display levels.
    let doc = document(
        chart_layers(
            &(0..COLS * ROWS).map(|i| p[i % COLS]).collect::<Vec<_>>(),
            100.,
        ),
        vec![],
        json!({}),
        json!({"color": {"linearBlending": true}}),
    );
    let (_, s) = viewer_frame(&service, &doc, &MediaCatalog::default(), 1., Some(config));
    let s = s.unwrap();
    for (col, patch) in p.iter().enumerate().take(COLS) {
        let g = patch[0];
        let got = waveform_level(&s.waveform, col);
        audit.row(
            &format!("Waveform linear-blending project, grey {g:.3}"),
            format!("level {}", level(g)),
            format!("level {got}"),
            got.abs_diff(level(g)) <= 1,
        );
    }
    audit.finish("scopes");
}


/// A file name, its format and colour, the tolerance, and the tags
/// (primaries, transfer, matrix, range) FFprobe must read.
type ExportCase = (
    &'static str,
    ExportFormat,
    OutputColor,
    f64,
    (&'static str, &'static str, &'static str, &'static str),
);

/// Output (item 4): every export codec: the frame against the source, the tags, no gamma
/// atom, 10-bit stays 10-bit, ProRes 4444 alpha.
#[test]
fn exports_hold_the_frame_and_say_what_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut audit = Audit::default();
    let p = chart8();
    let doc = document(chart_layers(&p, 100.), vec![], json!({}), json!({}));
    let none = MediaCatalog::default();
    let qt = OutputColor::Rec709QuickTime {
        candidate: QuickTimeTag::Cicp1_13_1,
    };
    let prores = |profile| ExportFormat::ProRes { profile };
    let cases: Vec<ExportCase> = vec![
        (
            "ProRes 422 Proxy.mov",
            prores(ProResProfile::Proxy),
            qt,
            0.006,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "ProRes 422 LT.mov",
            prores(ProResProfile::Lt),
            qt,
            0.003,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "ProRes 422.mov",
            prores(ProResProfile::Standard),
            qt,
            0.003,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "ProRes 422 HQ.mov",
            prores(ProResProfile::Hq),
            qt,
            0.003,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "ProRes 4444.mov",
            prores(ProResProfile::P4444),
            qt,
            0.003,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "ProRes 4444 XQ.mov",
            prores(ProResProfile::P4444Xq),
            qt,
            0.003,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "ProRes 422 HQ broadcast.mov",
            prores(ProResProfile::Hq),
            OutputColor::Rec709Broadcast,
            0.003,
            ("bt709", "bt709", "bt709", "tv"),
        ),
        (
            "H.264.mp4",
            ExportFormat::H264,
            qt,
            0.006,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "H.264 broadcast.mp4",
            ExportFormat::H264,
            OutputColor::Rec709Broadcast,
            0.006,
            ("bt709", "bt709", "bt709", "tv"),
        ),
        (
            "HEVC 10-bit.mp4",
            ExportFormat::Hevc {
                ten_bit: true,
                container: Container::Mp4,
            },
            qt,
            0.003,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "HEVC 10-bit.mov",
            ExportFormat::Hevc {
                ten_bit: true,
                container: Container::Mov,
            },
            qt,
            0.003,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "VP9.webm",
            ExportFormat::Webm {
                codec: WebmCodec::Vp9,
            },
            qt,
            0.006,
            ("bt709", "iec61966-2-1", "bt709", "tv"),
        ),
        (
            "PNG 16.png",
            ExportFormat::PngStill { sixteen_bit: true },
            OutputColor::SrgbImage,
            0.0006,
            ("", "", "", ""),
        ),
        (
            "PNG 8.png",
            ExportFormat::PngStill { sixteen_bit: false },
            OutputColor::SrgbImage,
            0.0025,
            ("", "", "", ""),
        ),
        (
            "PNG sequence 16",
            ExportFormat::PngSequence { sixteen_bit: true },
            OutputColor::SrgbImage,
            0.0006,
            ("", "", "", ""),
        ),
    ];
    let made = |format: &ExportFormat| MAC || !matches!(format, ExportFormat::ProRes { .. });
    if !MAC {
        refuses_prores(&doc, &dir.path().join("refused.mov"), qt);
    }
    for (name, format, color, tol, tags) in cases.into_iter().filter(|case| made(&case.1)) {
        let out = dir.path().join(name);
        export_with(
            &doc,
            &none,
            &out,
            settings(format, color, AlphaOutput::None),
        );
        let file = if out.is_dir() {
            let mut frames: Vec<PathBuf> = std::fs::read_dir(&out)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            frames.sort();
            frames[0].clone()
        } else {
            out.clone()
        };
        let info = probe(&file);
        let pix = info["pix_fmt"].clone();
        let full = info.get("color_range").is_some_and(|r| r == "pc");
        let ycc = Ycc::new(BT709, bits_of(&pix), full);
        let (px, _, _) = decode(&file, 0, ycc);
        let got = patch_means(&px, W, H);
        let tol = if matches!(format, ExportFormat::Hevc { .. }) { HEVC } else { tol };
        audit.patches(&format!("export {name} ({pix})"), &p, &got, tol);
        if !tags.0.is_empty() {
            let said = (
                info["color_primaries"].as_str(),
                info["color_transfer"].as_str(),
                info["color_space"].as_str(),
                info["color_range"].as_str(),
            );
            audit.row(
                &format!("export {name} tags (primaries/transfer/matrix/range)"),
                format!("{tags:?}"),
                format!("{said:?}"),
                said == tags,
            );
        }
        if name.ends_with(".mov") || name.ends_with(".mp4") {
            let bytes = std::fs::read(&file).unwrap();
            let colr = bytes.windows(4).position(|w| w == b"colr");
            let nclx = colr.map(|i| {
                let kind = String::from_utf8_lossy(&bytes[i + 4..i + 8]).into_owned();
                let n = |o: usize| u16::from_be_bytes([bytes[i + o], bytes[i + o + 1]]);
                let full = (kind == "nclx").then(|| bytes[i + 14] >> 7);
                (kind, n(8), n(10), n(12), full)
            });
            let want_transfer = if tags.1 == "bt709" { 1 } else { 13 };
            let ok = nclx.as_ref().is_some_and(|(k, p, t, m, f)| {
                (k == "nclx" || (k == "nclc" && name.ends_with(".mov")))
                    && *p == 1
                    && *t == want_transfer
                    && *m == 1
                    && f.is_none_or(|f| f == 0)
            });
            audit.row(
                &format!("export {name} colr atom"),
                format!("nclx 1-{want_transfer}-1 limited"),
                format!("{nclx:?}"),
                ok,
            );
            let gama = bytes.windows(4).any(|w| w == b"gama");
            audit.row(
                &format!("export {name} has no gama atom"),
                "no gama",
                if gama { "gama present" } else { "none" },
                !gama,
            );
        }
    }

    // 10-bit holds a ramp's steps; 8-bit is the control.
    let ramp = document(
        vec![],
        vec![],
        json!({}),
        json!({"backgroundFill": {"type": "linear", "angle": 0, "stops": [
            {"id": "a", "color": "#000000", "position": 0},
            {"id": "b", "color": "#FFFFFF", "position": 100}]}}),
    );
    for (name, format, at_least) in [
        ("ramp ProRes 422 HQ.mov", prores(ProResProfile::Hq), 700),
        (
            "ramp HEVC 10-bit.mp4",
            ExportFormat::Hevc {
                ten_bit: true,
                container: Container::Mp4,
            },
            700,
        ),
        ("ramp ProRes 4444.mov", prores(ProResProfile::P4444), 700),
        ("ramp H.264.mp4", ExportFormat::H264, 200),
    ]
    .into_iter()
    .filter(|case| made(&case.1))
    {
        let out = dir.path().join(name);
        export_with(&ramp, &none, &out, settings(format, qt, AlphaOutput::None));
        let info = probe(&out);
        let pix = info["pix_fmt"].clone();
        let bits = bits_of(&pix);
        // The middle row's Y′ codes, at the file's depth.
        let (px, _, _) = decode(&out, 0, Ycc::new(BT709, bits, false));
        let kr_kb = BT709;
        let row: Vec<u32> = (0..W)
            .map(|x| {
                let v = px[(H / 2) * W + x];
                let y = kr_kb.0 * v[0] + (1. - kr_kb.0 - kr_kb.1) * v[1] + kr_kb.1 * v[2];
                // At 10-bit resolution (8-bit files at 8), whatever the file's depth.
                let (ys, yo, ..) = Ycc::new(BT709, bits.min(10), false).scales();
                (y * ys + yo).round() as u32
            })
            .collect();
        let mut distinct = row.clone();
        distinct.dedup();
        let steps = distinct.len();
        let biggest = row.windows(2).map(|w| w[1].abs_diff(w[0])).max().unwrap();
        let largest = if !MAC && bits == 10 { 3 } else { 2 };
        // A lossy codec may step back a code; more is a fault.
        let backwards = row.windows(2).filter(|w| w[1] + 1 < w[0]).count();
        audit.row(
            &format!("{name}: distinct Y′ codes across a 0–1 ramp, {W} px ({pix})"),
            format!("≥ {at_least}, steps ≤ {largest} codes, monotonic"),
            format!("{steps} codes, largest step {biggest}, {backwards} reversals"),
            steps >= at_least && biggest <= largest && backwards == 0,
        );
    }

    // ProRes 4444 alpha: half-transparent patches over nothing, straight.
    let doc = document(chart_layers(&p, 50.), vec![], json!({}), json!({}));
    for (name, profile) in [
        ("alpha 4444.mov", ProResProfile::P4444),
        ("alpha 4444 XQ.mov", ProResProfile::P4444Xq),
    ]
    .into_iter()
    .filter(|_| MAC)
    {
        let out = dir.path().join(name);
        export_with(
            &doc,
            &none,
            &out,
            settings(prores(profile), qt, AlphaOutput::Straight),
        );
        let info = probe(&out);
        let pix = info["pix_fmt"].clone();
        let (px, alpha, _) = decode(&out, 0, Ycc::new(BT709, bits_of(&pix), false));
        let got = patch_means(&px, W, H);
        audit.patches(
            &format!("export {name} straight colour ({pix})"),
            &p,
            &got,
            0.004,
        );
        let a = alpha.map(|a| {
            let three: Vec<[f64; 3]> = a.iter().map(|v| [*v; 3]).collect();
            patch_means(&three, W, H)
        });
        match a {
            Some(a) => audit.patches(
                &format!("export {name} alpha"),
                &vec![[0.5; 3]; COLS * ROWS],
                &a,
                0.002,
            ),
            None => audit.row(
                &format!("export {name} alpha"),
                "an alpha plane",
                format!("{pix}: none"),
                false,
            ),
        }
    }
    // HDR delivery: SDR white (#FFFFFF) is 203 cd/m² (BT.2408), PQ 0.5807
    // and HLG 0.75; every patch as BT.2100 defines it, in Rec.2020 Y′CbCr.
    let to2020 = mul(&invert(&to_xyz(REC2020)), &to_xyz(REC709));
    let pq = |nits: f64| {
        let (m1, m2) = (2610. / 16384., 2523. / 4096. * 128.);
        let (c1, c2, c3) = (3424. / 4096., 2413. / 4096. * 32., 2392. / 4096. * 32.);
        let y = (nits / 10000.).max(0.).powf(m1);
        ((c1 + c2 * y) / (1. + c3 * y)).powf(m2)
    };
    let hlg = |rgb: [f64; 3]| -> [f64; 3] {
        // Display light on the 1,000 cd/m² reference display, system gamma
        // 1.2, back to scene light, then the OETF.
        let d = rgb.map(|v| v * 203. / 1000.);
        let y = 0.2627 * d[0] + 0.6780 * d[1] + 0.0593 * d[2];
        let s = if y > 0. {
            d.map(|v| v * y.powf(-1. / 6.))
        } else {
            [0.; 3]
        };
        let (a, b, c) = (0.17883277, 0.28466892, 0.55991073);
        s.map(|e| {
            if e <= 1. / 12. {
                (3. * e).sqrt()
            } else {
                a * (12. * e - b).ln() + c
            }
        })
    };
    // In ProRes, and where that isn't made in HEVC 10-bit.
    let (format, pq_name, hlg_name) = if MAC {
        (
            prores(ProResProfile::Hq),
            "HDR PQ ProRes 422 HQ.mov",
            "HDR HLG ProRes 422 HQ.mov",
        )
    } else {
        let hevc = ExportFormat::Hevc {
            ten_bit: true,
            container: Container::Mov,
        };
        (hevc, "HDR PQ HEVC 10-bit.mov", "HDR HLG HEVC 10-bit.mov")
    };
    for (name, transfer, color, tags) in [
        (
            pq_name,
            "pq",
            OutputColor::Rec2100Pq,
            ("bt2020", "smpte2084", "bt2020nc", "tv"),
        ),
        (
            hlg_name,
            "hlg",
            OutputColor::Rec2100Hlg,
            ("bt2020", "arib-std-b67", "bt2020nc", "tv"),
        ),
    ] {
        let doc = document(
            chart_layers(&p, 100.),
            vec![],
            json!({}),
            json!({"colorDepth": 32, "color": {"mode": "hdr", "hdrTransfer": transfer}}),
        );
        let out = dir.path().join(name);
        let mut settings = settings(format.clone(), color, AlphaOutput::None);
        // A Mac's encoder alone writes it.
        settings.delivery.without_dolby_vision = !MAC;
        export_with(&doc, &none, &out, settings);
        let info = probe(&out);
        let pix = info["pix_fmt"].clone();
        let (px, _, _) = decode(&out, 0, Ycc::new(BT2020, bits_of(&pix), false));
        let got = patch_means(&px, W, H);
        let expected: Vec<[f64; 3]> = p
            .iter()
            .map(|x| {
                let light = apply(&to2020, x.map(srgb_decode));
                if transfer == "pq" {
                    light.map(|v| pq(v * 203.))
                } else {
                    hlg(light)
                }
            })
            .collect();
        audit.patches(
            &format!("export {name} ({pix}) vs BT.2100"),
            &expected,
            &got,
            HEVC,
        );
        let said = (
            info["color_primaries"].as_str(),
            info["color_transfer"].as_str(),
            info["color_space"].as_str(),
            info["color_range"].as_str(),
        );
        audit.row(
            &format!("export {name} tags"),
            format!("{tags:?}"),
            format!("{said:?}"),
            said == tags,
        );
    }
    audit.finish("output");
}


/// Viewer (item 5): the viewer, SDR and EDR, against the export; and the project's working
/// space settings.
#[test]
fn the_viewer_matches_the_export_and_working_space_settings_do_what_they_say() {
    let dir = tempfile::tempdir().unwrap();
    let mut audit = Audit::default();
    let service = EngineService::start(pm_gpu::Gpu::new("colour-audit-viewer").unwrap()).unwrap();
    let p = chart8();
    let none = MediaCatalog::default();
    let grade = vec![
        fx(
            "w",
            "colorWheels",
            1,
            &[
                ("liftMaster", 0.03),
                ("gammaMaster", 0.2),
                ("saturation", 115.),
            ],
        ),
        curve_fx("c", 0., &[(0., 0.), (0.3, 0.25), (0.7, 0.78), (1., 1.)]),
    ];
    for (name, root) in [
        ("standard 16-bit", json!({})),
        ("standard 8-bit", json!({"colorDepth": 8})),
        ("standard 32-bit", json!({"colorDepth": 32})),
        (
            "linear blending",
            json!({"color": {"linearBlending": true}}),
        ),
    ] {
        let doc = document(chart_layers(&p, 100.), grade.clone(), json!({}), root);
        let exported = patch_means(&png16(&doc, &none, dir.path(), "viewer"), W, H);
        for headroom in [1., 2.] {
            let (shown, _) = viewer_frame(&service, &doc, &none, headroom, None);
            let shown: Vec<[f64; 3]> = shown.iter().map(|p| p.map(|v| v.clamp(0., 1.))).collect();
            let got = patch_means(&shown, W, H);
            audit.patches(
                &format!(
                    "viewer ({name}, {}) vs PNG export",
                    if headroom > 1. {
                        "EDR headroom 2"
                    } else {
                        "SDR"
                    }
                ),
                &exported,
                &got,
                0.0008,
            );
        }
    }

    // Linear blending: 50 % white over black is half the light, not half the code.
    let half = vec![[1.; 3]; COLS * ROWS];
    for (linear, expected) in [(false, 0.5), (true, srgb_encode(0.5))] {
        let doc = document(
            chart_layers(&half, 50.),
            vec![],
            json!({}),
            json!({"color": {"linearBlending": linear}}),
        );
        let got = patch_means(&png16(&doc, &none, dir.path(), "blend"), W, H);
        audit.patches(
            &format!(
                "50 % white over black, linear blending {}",
                if linear { "on" } else { "off" }
            ),
            &vec![[expected; 3]; COLS * ROWS],
            &got,
            0.001,
        );
    }

    // Depth: light above white survives a gain up and back down in float
    // projects; an 8-bit project stops at white.
    let up_down = vec![
        fx("up", "colorWheels", 1, &[("gainMaster", 2.)]),
        fx("down", "colorWheels", 1, &[("gainMaster", 0.5)]),
    ];
    // An 8-bit project keeps floating intermediates, as Powermove 1's
    // compositor did (pm-render `storage_precision`); only delivery is 8-bit.
    for (name, root, keeps) in [
        ("8-bit", json!({"colorDepth": 8}), true),
        ("16-bit", json!({"colorDepth": 16}), true),
        ("32-bit", json!({"colorDepth": 32}), true),
    ] {
        let doc = document(chart_layers(&p, 100.), up_down.clone(), json!({}), root);
        let got = patch_means(&png16(&doc, &none, dir.path(), "depth"), W, H);
        let expected: Vec<[f64; 3]> = if keeps {
            p.clone()
        } else {
            p.iter()
                .map(|x| x.map(|v| (v * 2.).min(1.) * 0.5))
                .collect()
        };
        audit.patches(
            &format!("{name} project: gain 2 then 0.5"),
            &expected,
            &got,
            if keeps { 0.0008 } else { 0.004 },
        );
    }
    audit.finish("viewer");
}
