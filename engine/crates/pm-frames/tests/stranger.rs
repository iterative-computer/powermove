//! A folder is a stranger's: whatever is wrong with it is a stop that says
//! so, before a file is opened as what it claims to be.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use pm_frames::contract::{Asset, ENGINE, Folder, Hash, MANIFEST, Manifest, Sequence, VERSION, limits};
use pm_frames::layers::{self, Entry, Picture};
use pm_frames::reading::Reading;
use pm_frames::{Sent, Stop};
use pm_protocol::color::{OutputColor, Precision};
use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
use pm_protocol::priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier};
use pm_render::compat::{CompatAnswer, CompatFormat, CompatRasters, CompatSource};
use serde_json::{Value, json};

const PROJECT: &str = r#"{"assets":{},"compId":"main","comps":{"main":{"layers":[]}}}"#;

fn settings() -> ExportSettings {
    ExportSettings {
        format: ExportFormat::PngSequence { sixteen_bit: false },
        alpha: AlphaOutput::None,
        quality: QualityTier::High,
        size: Size::new(64, 36),
        frame_rate: FrameRate::new(30, 1),
        range: TickRange {
            start: Ticks::ZERO,
            end: Ticks::new(TICKS_PER_SECOND).unwrap(),
        },
        audio: false,
        audio_index_playhead: None,
        motion_blur: true,
        color: OutputColor::SrgbImage,
        precision: Precision::Float16,
        dither: false,
        draft_from_proxies: false,
        delivery: Default::default(),
    }
}

/// A folder of its own for the test named `name`.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("pm-stranger-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("files")).unwrap();
        Dir(dir)
    }

    fn put(&self, bytes: &[u8]) -> Hash {
        let hash = Hash::of(bytes);
        std::fs::write(hash.path(&self.0), bytes).unwrap();
        hash
    }

    /// An empty project, and what `with` puts in it.
    fn manifest(&self, with: &[&[u8]]) -> Manifest {
        let mut files = BTreeMap::new();
        for bytes in [PROJECT.as_bytes(), b"text"].iter().chain(with) {
            files.insert(self.put(bytes), bytes.len() as u64);
        }
        Manifest {
            version: VERSION,
            engine: ENGINE.into(),
            composition: "main".into(),
            saving_app_version: None,
            settings: settings(),
            solid: Default::default(),
            project: Hash::of(PROJECT.as_bytes()),
            definitions: None,
            text: Hash::of(b"text"),
            layers: None,
            assets: BTreeMap::new(),
            left_out: BTreeSet::new(),
            files,
        }
    }

    fn open(&self, manifest: &[u8]) -> Result<Folder, Stop> {
        std::fs::write(self.0.join(MANIFEST), manifest).unwrap();
        Folder::open(&self.0, &AtomicBool::new(false))
    }

    #[track_caller]
    fn refuses(&self, manifest: &[u8], why: &str) {
        match self.open(manifest) {
            Err(Stop::Folder(said)) => assert!(said.contains(why), "{said:?} doesn't say {why:?}"),
            other => panic!("{why}: {other:?}"),
        }
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name)
}

#[test]
fn a_manifest_is_written_one_way() {
    let dir = Dir::new("manifest");
    let good = dir.manifest(&[]).to_bytes();
    dir.open(&good).unwrap();
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut value: Value = serde_json::from_slice(&good).unwrap();
        change(&mut value);
        serde_json::to_vec(&value).unwrap()
    };
    // Another version is named whatever else it holds.
    dir.refuses(br#"{"version":3,"frames":7}"#, "format 3, and this reads 2");
    dir.refuses(&edit(&|m| m["quality3d"] = json!(1)), "unknown field `quality3d`");
    let mut other = dir.manifest(&[]);
    other.engine = "another".into();
    dir.refuses(&other.to_bytes(), "from engine another");
    let text = String::from_utf8(good.clone()).unwrap();
    let nested = text.replacen(r#""settings":{"#, r#""settings":{"look":1,"#, 1);
    dir.refuses(nested.as_bytes(), "not as it is written");
    dir.refuses(text.replacen('{', "{ ", 1).as_bytes(), "not as it is written");
    let missing = text.replacen(r#""layers":null,"#, "", 1);
    dir.refuses(missing.as_bytes(), "not as it is written");
    dir.refuses(&"[".repeat(100_000).into_bytes(), MANIFEST);
    dir.refuses(b"", MANIFEST);
}

#[test]
fn what_it_counts_and_names_has_limits() {
    let dir = Dir::new("limits");
    let manifest = || dir.manifest(&[]);
    let no = |change: &dyn Fn(&mut Manifest), why: &str| {
        let mut manifest = manifest();
        change(&mut manifest);
        dir.refuses(&manifest.to_bytes(), why);
    };
    let there = |m: &Manifest| m.text.clone();
    let sequence = |m: &Manifest, first, last, n: i64| {
        let frames = BTreeMap::from([(n, there(m))]);
        Asset::Sequence(Sequence { first, last, rate: [30, 1], frames })
    };
    no(&|m| m.composition = "a\0b".into(), "an id that can't be one");
    no(&|m| m.composition = "a".repeat(limits::NAME_BYTES + 1), "an id that can't be one");
    no(&|m| m.left_out.extend([String::new()]), "an id that can't be one");
    no(&|m| m.settings.size = Size::new(limits::SIDE + 1, 36), "8193 pixels");
    no(&|m| *m.files.values_mut().next().unwrap() = u64::MAX, "more than this machine holds");
    let project = |m: &Manifest| m.project.clone();
    no(&|m| m.files.extend([(project(m), limits::PART_BYTES + 1)]), "is too large");
    for (first, last, n) in [(0, i64::MAX, 0), (-1, 5, 0), (5, 4, 5), (0, 3, 9)] {
        let add = |m: &mut Manifest| drop(m.assets.insert("s".into(), sequence(m, first, last, n)));
        no(&add, "a sequence with impossible numbers");
    }
    no(&|m| m.layers = Some(there(m)), "layers of extensions that aren't listed");
    let both = |m: &mut Manifest| {
        m.assets.insert("s".into(), sequence(m, 0, 3, 1));
        m.left_out.insert("s".into());
    };
    no(&both, "s is there and left out");
}

#[test]
fn a_file_is_what_its_name_says() {
    let dir = Dir::new("files");
    let manifest = dir.manifest(&[]);
    let (bytes, text) = (manifest.to_bytes(), manifest.text.path(&dir.0));
    std::fs::write(&text, b"text!").unwrap();
    dir.refuses(&bytes, "isn't the file it should be");
    std::fs::write(&text, b"tExt").unwrap();
    dir.refuses(&bytes, "holds something else than its name says");
    std::fs::remove_file(&text).unwrap();
    dir.refuses(&bytes, "isn't there");
    // The right bytes, somewhere else.
    let elsewhere = dir.0.join("elsewhere");
    std::fs::write(&elsewhere, b"text").unwrap();
    std::os::unix::fs::symlink(&elsewhere, &text).unwrap();
    dir.refuses(&bytes, "isn't the file it should be");

    let mut unlisted = dir.manifest(&[]);
    unlisted.definitions = Some(dir.put(b"[]"));
    dir.refuses(&unlisted.to_bytes(), "is asked for and not listed");
    // A name is a hash and never a path.
    let written = String::from_utf8(bytes).unwrap();
    for name in ["../../../../etc/hosts", "/etc/hosts", &"A".repeat(64)] {
        let named = written.replace(manifest.text.as_str(), name);
        dir.refuses(named.as_bytes(), "a name that isn't a SHA-256");
    }
}

/// A list of numbered frames names a folder of its own, anywhere.
#[test]
fn no_file_leads_to_others() {
    let dir = Dir::new("leads");
    let list = pm_media::image::sequence::Manifest {
        powermove_image_sequence: 1,
        dir: "/etc".into(),
        prefix: "frame".into(),
        suffix: ".png".into(),
        padding: 0,
        first: 1,
        last: 2,
        rate: [30, 1],
    };
    dir.refuses(&dir.manifest(&[&list.to_bytes()]).to_bytes(), "leads to other files");
}

/// The Mac's facts of a file have to be this machine's.
#[test]
fn a_file_that_reads_differently_stops_by_name() {
    let dir = Dir::new("reads");
    let picture = std::fs::read(fixture("still-red.png")).unwrap();
    let mut manifest = dir.manifest(&[&picture]);
    let reads = Reading::of(&fixture("still-red.png")).unwrap();
    let mut other = serde_json::to_value(&reads).unwrap();
    other["bits"] = json!(16);
    let work = Dir::new("reads-work");
    std::fs::write(dir.0.join(MANIFEST), manifest.to_bytes()).unwrap();
    let stopped = Sent::open(&dir.0, &work.0, &AtomicBool::new(true));
    assert!(matches!(stopped, Err(Stop::Cancelled)));
    for (reads, differs) in [(reads, false), (serde_json::from_value(other).unwrap(), true)] {
        let asset = Asset::File { file: Hash::of(&picture), reads };
        manifest.assets.insert("photo".into(), asset);
        std::fs::write(dir.0.join(MANIFEST), manifest.to_bytes()).unwrap();
        match Sent::open(&dir.0, &work.0, &AtomicBool::new(false)) {
            Ok(_) => assert!(!differs),
            Err(Stop::CannotDraw(what)) => {
                let [what] = what.as_slice() else { panic!("{what:?}") };
                assert_eq!(what.text, "asset photo reads differently here: bits");
                assert_eq!(what.asset.as_deref(), Some("photo"));
            }
            Err(other) => panic!("{other}"),
        }
    }
}

/// A layer that unpacks to more than its size stops there, and one that isn't
/// in the list isn't drawn as something else.
#[test]
fn a_layer_is_as_large_as_it_says() {
    use std::io::Write;
    let dir = Dir::new("layers");
    let packed = |bytes: &[u8]| {
        let mut out = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::best());
        out.write_all(bytes).unwrap();
        out.finish().unwrap()
    };
    let (right, bomb) = (packed(&[7; 16]), packed(&vec![0; 50 << 20]));
    let entry = |layer: &str, side, bytes: &[u8]| Entry {
        composition: "main".into(),
        layer: layer.into(),
        time: 0.5,
        scale: 1.0,
        picture: Some(Picture {
            width: side,
            height: side,
            format: CompatFormat::Rgba8Premultiplied,
            anchor: [0.0, 0.0],
            size: [2.0, 2.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            window: None,
            file: Hash::of(bytes),
        }),
    };
    let open = |entries: &[Entry]| {
        let list = serde_json::to_vec(entries).unwrap();
        let mut manifest = dir.manifest(&[&right, &bomb, &list]);
        manifest.layers = Some(Hash::of(&list));
        manifest.settings.delivery.compat = vec![CompatSource::RasterOverride];
        let folder = dir.open(&manifest.to_bytes()).unwrap();
        layers::Sent::open(&folder, &Hash::of(&list))
    };
    let sent = open(&[entry("bomb", 2, &bomb), entry("right", 2, &right)]).unwrap();
    let ask = |layer: &str, time: f64| {
        sent.answer("main", layer, time, 1.0, CompatSource::RasterOverride, None)
    };
    assert!(matches!(ask("right", 0.5), CompatAnswer::Raster(r) if *r.data == vec![7; 16]));
    assert!(matches!(ask("bomb", 0.5), CompatAnswer::Failed(_)));
    assert!(matches!(ask("right", 0.6), CompatAnswer::Failed(_)));
    assert!(matches!(ask("other", 0.5), CompatAnswer::Failed(_)));
    for bad in [
        vec![entry("huge", 1 << 20, &right)],
        vec![entry("twice", 2, &right), entry("twice", 2, &right)],
        vec![entry("nowhere", 2, b"unlisted")],
    ] {
        assert!(matches!(open(&bad), Err(Stop::Folder(_))));
    }
}
