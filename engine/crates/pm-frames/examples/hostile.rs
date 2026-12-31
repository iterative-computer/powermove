//! `hostile <out>`: folders nobody means well with, one a kind, to draw behind
//! the walls (`docs/engine/walls.md`; `pm-fetch`'s test
//! `what_a_hostile_project_does_ends_in_a_code` takes them). Each is a folder
//! as a Mac would write it (`pm-frames`' `stranger` tests have the others), so
//! that what is in it is really opened, compiled and drawn.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use pm_frames::contract::{Asset, ENGINE, FILES, Hash, MANIFEST, Manifest, VERSION};
use pm_frames::reading::Reading;
use pm_protocol::color::{OutputColor, Precision};
use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
use pm_protocol::priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier};
use serde_json::{Value, json};

#[path = "../../pm-export/tests/support/doc.rs"]
mod doc;

/// What a file is said to be.
enum Said {
    /// What this machine reads it as, so that it is opened.
    So,
    /// What another file is.
    As(PathBuf),
}

struct Out(PathBuf);

impl Out {
    fn write(&self, name: &str, layers: Vec<Value>, asset: Option<(Vec<u8>, Said)>, shader: Option<&str>) {
        let folder = self.0.join(name);
        std::fs::create_dir_all(folder.join(FILES)).unwrap();
        let mut files = BTreeMap::new();
        let mut put = |bytes: &[u8]| {
            let hash = Hash::of(bytes);
            std::fs::write(hash.path(&folder), bytes).unwrap();
            files.insert(hash.clone(), bytes.len() as u64);
            hash
        };
        let mut document = doc::project(320, 180, 1.0, doc::solid_fill("#203040"), layers);
        let mut assets = BTreeMap::new();
        if let Some((bytes, said)) = asset {
            let file = put(&bytes);
            let of = match said {
                Said::So => file.path(&folder),
                Said::As(other) => other,
            };
            let Ok(reads) = Reading::of(&of) else {
                println!("{name}: refused before it is sent");
                std::fs::remove_dir_all(&folder).unwrap();
                return;
            };
            let kind = document["layers"][0]["type"].clone();
            doc::asset(&mut document, "x", kind.as_str().unwrap(), "", 160, 90, 1.0);
            assets.insert("x".to_owned(), Asset::File { file, reads });
        }
        let project = put(document.to_string().as_bytes());
        let text = put(&pm_text::render::lines::TextLines::new().to_bytes());
        let definitions = shader.map(|source| {
            let definition = json!([{
                "id": "acme.x", "kind": "effect", "version": 0, "origin": "local", "renderer": null,
                "glsl": { "source": source, "bodyLineOffset": 0,
                    "bodyUtf16Len": source.encode_utf16().count(), "bodyUtf8Len": source.len() },
                "params": [],
                "flags": { "passes": 1, "keepOrig": false, "backdrop": false, "rawShader": true,
                    "viewportSafe": false, "viewportPadding": [], "clamp": false }
            }]);
            put(definition.to_string().as_bytes())
        });
        let manifest = Manifest {
            version: VERSION,
            engine: ENGINE.into(),
            composition: "Ptest-root".into(),
            saving_app_version: None,
            settings: ExportSettings {
                format: ExportFormat::H264,
                alpha: AlphaOutput::None,
                quality: QualityTier::High,
                size: Size::new(320, 180),
                frame_rate: FrameRate::new(30, 1),
                range: TickRange { start: Ticks::ZERO, end: Ticks::new(TICKS_PER_SECOND).unwrap() },
                audio: true,
                audio_index_playhead: None,
                motion_blur: true,
                color: OutputColor::Rec709Broadcast,
                precision: Precision::Float16,
                dither: false,
                draft_from_proxies: false,
                delivery: Default::default(),
            },
            solid: Default::default(),
            project,
            definitions,
            text,
            layers: None,
            assets,
            left_out: Default::default(),
            files,
        };
        std::fs::write(folder.join(MANIFEST), manifest.to_bytes()).unwrap();
    }

    fn picture(&self, name: &str, bytes: Vec<u8>, said: Said) {
        let layer = doc::layer("x", "image", json!({ "asset": "x", "fit": "contain", "w": 160, "h": 90 }), 160.0, 90.0, 1.0);
        self.write(name, vec![layer], Some((bytes, said)), None);
    }

    fn movie(&self, name: &str, bytes: Vec<u8>, said: Said) {
        let d = json!({ "asset": "x", "fit": "contain", "w": 160, "h": 90, "trim": 0, "gain": 1 });
        let layer = doc::layer("x", "video", d, 160.0, 90.0, 1.0);
        self.write(name, vec![layer], Some((bytes, said)), None);
    }

    /// An effect with `body` for its shader.
    fn shader(&self, name: &str, body: &str) {
        let source = format!(
            "#version 300 es\nprecision highp float;\nin vec2 v_st;\nuniform sampler2D u_tex;\nout vec4 o;\n{body}"
        );
        let mut layer = doc::layer("x", "solid", json!({ "color": "#FF8000", "w": 160, "h": 90 }), 160.0, 90.0, 1.0);
        layer["fx"] = json!([{ "id": "f", "type": "acme.x", "on": true, "p": {} }]);
        self.write(name, vec![layer], None, Some(&source));
    }
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_be_bytes());
    let from = out.len();
    out.extend(kind);
    out.extend(bytes);
    let mut sum = flate2::Crc::new();
    sum.update(&out[from..]);
    out.extend(sum.sum().to_be_bytes());
}

/// A grey PNG of `side`², with as many rows as `rows` of it.
fn png(side: u32, rows: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = [side.to_be_bytes(), side.to_be_bytes()].concat();
    head.extend([8, 0, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    let mut packed = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    let row = vec![0; side as usize + 1];
    (0..rows).for_each(|_| packed.write_all(&row).unwrap());
    chunk(&mut out, b"IDAT", &packed.finish().unwrap());
    chunk(&mut out, b"IEND", b"");
    out
}

/// Writes `value` over what is `after` bytes behind the first `name`.
fn over(mut bytes: Vec<u8>, name: &[u8; 4], after: usize, value: u32) -> Vec<u8> {
    let at = bytes.windows(4).position(|w| w == name).expect("a box") + 4 + after;
    bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
    bytes
}

fn main() {
    let out = Out(std::env::args().nth(1).expect("hostile <out>").into());
    let read = |name: &str| std::fs::read(fixture(name)).unwrap();
    let mp4 = read("h264-aac.mp4");
    let good = || Said::As(fixture("h264-aac.mp4"));

    // What nothing is wrong with is drawn, so that the others stop for what
    // is wrong with them.
    out.movie("good movie", mp4.clone(), Said::So);
    out.picture("good picture", read("still-red.png"), Said::So);
    out.shader("good shader", "void main(){ o = texture(u_tex, v_st) * .5; }");

    // Larger than it looks: 1 GB of numbers out of 1 MB, and a size alone.
    out.picture("bomb", png(32_000, 32_000), Said::So);
    out.picture("large in name", png(32_768, 1), Said::So);
    out.picture("larger than can be", png(1 << 31, 1), Said::As(fixture("still-red.png")));
    // Cut off, and damaged.
    out.movie("cut", read("seek/h264-fragmented.mp4")[..12_000].to_vec(), Said::So);
    let mut damaged = mp4.clone();
    let data = damaged.windows(4).position(|w| w == b"mdat").unwrap();
    let length = u32::from_be_bytes(damaged[data - 4..data].try_into().unwrap()) as usize;
    let mut n = 1u32;
    for at in (data + 64..data + length - 4).step_by(37) {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        damaged[at] ^= (n >> 16) as u8;
    }
    out.movie("damaged", damaged, Said::So);
    // Without an end: four billion frames, or sizes, that take no room.
    for table in [b"stts", b"stsz", b"ctts", b"stsc", b"stco"] {
        let count = if table == b"stsz" { 8 } else { 4 };
        let name = String::from_utf8_lossy(table).into_owned();
        if mp4.windows(4).any(|w| w == table) {
            out.movie(&format!("endless {name}"), over(mp4.clone(), table, count, u32::MAX), good());
            out.movie(&format!("long {name}"), over(mp4.clone(), table, count + 4, 1 << 30), good());
        }
    }
    out.movie("a box around itself", [b"\0\0\0\x08moov".repeat(200_000), mp4.clone()].concat(), good());
    // Another kind than it is said to be: lists of other files, and each as
    // the other.
    let list = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\nfile:///etc/passwd\n#EXT-X-ENDLIST\n";
    out.movie("a list", list.into(), good());
    out.movie("another list", "ffconcat version 1.0\nfile '/etc/passwd'\n".into(), good());
    out.movie("a list for what it is", list.into(), Said::So);
    out.movie("a picture for a movie", read("still-red.png"), good());
    out.picture("a movie for a picture", mp4, Said::As(fixture("still-red.png")));
    // Drawings that name files, grow, and don't end.
    let svg = |body: &str| {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="96" height="54">{body}</svg>"#)
            .into_bytes()
    };
    let named = r#"<image href="file:///etc/passwd" width="96" height="54"/><image href="http://127.0.0.1/x.png" width="9" height="9"/>"#;
    out.picture("svg names files", svg(named), Said::So);
    let grown: String = (1..24).map(|n| format!(r##"<g id="a{n}"><use href="#a{0}"/><use href="#a{0}"/></g>"##, n - 1)).collect();
    out.picture("svg grows", svg(&format!(r##"<defs><rect id="a0" width="9" height="9"/>{grown}</defs><use href="#a23"/>"##)), Said::So);
    out.picture("svg is deep", svg(&format!("{}{}", "<g>".repeat(60_000), "</g>".repeat(60_000))), Said::So);
    let entities: String = (1..12).map(|n| format!(r#"<!ENTITY e{n} "{}">"#, format!("&e{};", n - 1).repeat(10))).collect();
    let billion = format!(r#"<!DOCTYPE svg [<!ENTITY e0 "ha">{entities}]>"#).into_bytes();
    out.picture("svg of entities", [billion, svg("<text>&e11;</text>")].concat(), Said::So);

    out.shader("shader never ends", "void main(){ float x = 0.; while (x < 1.) { x *= .5; } o = vec4(x); }");
    out.shader("shader takes long", "void main(){ float x = v_st.x; for (int i = 0; i < 2000000000; i++) { x = fract(sin(x) * 43.5); } o = vec4(x); }");
    out.shader("shader looks elsewhere", "void main(){ float a[4]; for (int i = 0; i < 4; i++) a[i] = 0.; int n = int(v_st.x * 4e8) - 200000000; a[n] = 1.; o = vec4(a[n * 7]) + texelFetch(u_tex, ivec2(n, -n), 0); }");
    out.shader("shader is deep", &format!("void main(){{ o = vec4({}1.{}); }}", "(".repeat(30_000), ")".repeat(30_000)));
    let doubles: String = (1..40).map(|n| format!("#define A{n} A{0} A{0}\n", n - 1)).collect();
    out.shader("shader grows", &format!("#define A0 x += 1.;\n{doubles}void main(){{ float x = 0.; A39 o = vec4(x); }}"));
    out.shader("shader is large", &format!("void main(){{ float x = v_st.x; {} o = vec4(x); }}", "x = sin(x) + cos(x * 3.);\n".repeat(2_300)));
    out.shader("shader asks for files", "#include \"/etc/passwd\"\nvoid main(){ o = vec4(1.); }");
    out.shader("shader takes room", "void main(){ float a[100000000]; a[int(v_st.x * 9e7)] = 1.; o = vec4(a[int(v_st.y * 9e7)]); }");
    out.shader("shader isn't one", "}}}}{{{{ main void ;; \u{202e}");

    // Layers of many more pixels, and many of them.
    let huge = |n: usize| doc::layer(&format!("x{n}"), "solid", json!({ "color": "#FF8000", "w": 1e9, "h": 1e9 }), 0.0, 0.0, 1.0);
    out.write("large layers", (0..2_000).map(huge).collect(), None, None);
}
