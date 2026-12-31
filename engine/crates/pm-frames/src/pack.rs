//! The Mac's side: an export, as it was when its button was pressed, into the
//! folder another machine draws from (`docs/engine/sent-folder.md`).
//!
//! [`Locked::new`] is quick: it looks at every file and reads none, and what
//! it holds can wait for days and through a restart. [`Locked::pack`] does the
//! work and writes the manifest and every file that only exists because of it.
//! The person's own files stay where they are until [`Packed::send`] reads
//! them.

mod media;
mod project;
mod refuse;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pm_export::Overwrite;
use pm_export::render::{
    ExportJob, MediaPaths, lay_out_text, offline_media_with_audio, plan_export_for,
};
use pm_media::image::sequence;
use pm_model::Document;
use pm_protocol::definitions::DefinitionSnapshot;
use pm_protocol::priority::ExportSettings;
use pm_render::Renderer;
use pm_render::compat::CompatRasters;
use pm_render::text::lines::Tape;
use pm_studio_scene::Fonts;
use pm_text::file_version::FileVersion;
use serde::{Deserialize, Serialize};

use crate::contract::{ENGINE, FILES, Hash, Hasher, MANIFEST, Manifest, Solid, VERSION, part, write_new};
use crate::{Stop, layers, without_a_file};
pub use refuse::Refusal;

/// What the person asked for.
pub struct Export<'a> {
    /// The document, at its commit.
    pub document: &'a Document,
    pub composition: String,
    pub settings: ExportSettings,
    pub solid: Solid,
    /// What the project's extensions contribute.
    pub definitions: Vec<DefinitionSnapshot>,
    /// Where the originals are, by asset.
    pub media: &'a BTreeMap<String, PathBuf>,
    /// The person chose to go without the clips that are offline.
    pub without_offline: bool,
}

/// An export that no longer changes: not with the document, which goes on,
/// and not with its files, which stop it when they do.
#[derive(Serialize, Deserialize)]
pub struct Locked {
    version: u32,
    /// Canonical JSON of what the composition is drawn from.
    project: String,
    saving_app_version: Option<String>,
    composition: String,
    settings: ExportSettings,
    solid: Solid,
    definitions: Vec<DefinitionSnapshot>,
    media: BTreeMap<String, Media>,
    left_out: BTreeSet<String>,
    /// Fields of the project that no version of the app writes.
    unknown: Vec<String>,
    files: BTreeMap<PathBuf, File>,
}

/// An asset's media on this Mac.
#[derive(Clone, Serialize, Deserialize)]
enum Media {
    File(PathBuf),
    /// The file that describes it, and the frames there were.
    Sequence(PathBuf, Vec<(i64, PathBuf)>),
}

#[derive(Clone, Serialize, Deserialize)]
struct File {
    version: FileVersion,
    /// Of its content, once it was read.
    hash: Option<Hash>,
}

/// What the app gives a pack that isn't in the document.
pub struct Mac<'a> {
    /// The fonts the project is drawn with here.
    pub fonts: Fonts,
    /// The extensions that draw layers themselves, for an export whose
    /// settings name them (`DeliveryOptions::compat`).
    pub layers: Option<Arc<dyn CompatRasters>>,
    pub cancel: &'a AtomicBool,
}

impl Locked {
    pub fn new(export: Export<'_>) -> Result<Locked, Stop> {
        let failed = |e: String| Stop::Failed(format!("the project: {e}"));
        let whole = export.document.to_value();
        let whole = whole.ok_or_else(|| failed("it is empty".into()))?;
        let (project, unknown) = project::drawn(&whole, &export.composition).map_err(failed)?;
        let project = pm_model::json::to_canonical_string(&project);
        let used = |id: &str| project.contains(&serde_json::Value::from(id).to_string());
        let definitions = export.definitions.into_iter();
        let definitions = definitions.filter(|d| used(d.id.as_str())).collect();
        let mut locked = Locked {
            version: VERSION,
            saving_app_version: export.document.saving_app_version().map(str::to_owned),
            composition: export.composition,
            settings: export.settings,
            solid: export.solid,
            definitions,
            media: BTreeMap::new(),
            left_out: BTreeSet::new(),
            unknown,
            files: BTreeMap::new(),
            project,
        };
        // Nobody watches this one being made.
        locked.settings.delivery.preview = false;
        let document = locked.document()?;
        for id in pm_export::render::asset_ids(&document) {
            // A file that isn't there is no file.
            if let Some(path) = export.media.get(&id).filter(|path| path.is_file()) {
                locked.keep(id, path)?;
            }
        }
        if export.without_offline {
            let job = locked.job()?;
            let sound = job.settings.audio && !job.settings.format.is_image();
            let offline =
                offline_media_with_audio(&job.document, &job.composition, &job.media, sound);
            locked.left_out = offline.into_iter().map(|clip| clip.asset).collect();
        }
        Ok(locked)
    }

    fn keep(&mut self, asset: String, path: &Path) -> Result<(), Stop> {
        let failed = |e: String| Stop::Failed(format!("{}: {e}", name(path)));
        let sequence = sequence::Manifest::read(path).map_err(|e| failed(e.to_string()))?;
        let media = match sequence {
            Some(sequence) => {
                let numbers = sequence.present_numbers(&AtomicBool::new(false));
                let numbers = numbers.map_err(|e| failed(e.to_string()))?.unwrap_or_default();
                let frames = numbers.into_iter().map(|n| (n, sequence.file(n)));
                Media::Sequence(path.to_owned(), frames.collect())
            }
            None => Media::File(path.to_owned()),
        };
        for path in media.files() {
            let version = FileVersion::of(path).ok_or_else(|| Stop::Changed(name(path)))?;
            self.files.insert(path.to_owned(), File { version, hash: None });
        }
        self.media.insert(asset, media);
        Ok(())
    }

    /// Writes it to `path`, for this person only: it names their files.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let part = path.with_extension("part");
        let _ = std::fs::remove_file(&part);
        let mut file =
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        std::fs::rename(part, path)
    }

    /// One that [`Locked::save`] wrote.
    pub fn load(path: &Path) -> Result<Locked, Stop> {
        let failed = |e: String| Stop::Failed(format!("the export that was started: {e}"));
        let bytes = std::fs::read(path).map_err(|e| failed(e.to_string()))?;
        let locked: Locked = serde_json::from_slice(&bytes).map_err(|e| failed(e.to_string()))?;
        if locked.version != VERSION {
            return Err(failed("it is another version's".into()));
        }
        Ok(locked)
    }

    fn document(&self) -> Result<Document, Stop> {
        let project = pm_model::json::parse(&self.project)
            .map_err(|e| Stop::Failed(format!("the project: {e}")))?;
        let mut document = Document::new(Some(project), 1);
        document.set_saving_app_version(self.saving_app_version.clone());
        Ok(document)
    }

    /// The export as this Mac would run it, from the person's own files.
    pub fn job(&self) -> Result<ExportJob, Stop> {
        let mut media = MediaPaths::default();
        for (id, asset) in &self.media {
            let (Media::File(path) | Media::Sequence(path, _)) = asset;
            media.insert(id, path.clone());
        }
        Ok(ExportJob {
            document: Arc::new(self.document()?),
            composition: self.composition.clone(),
            settings: self.settings.clone(),
            media: Arc::new(media),
            destination: "export".into(),
            overwrite: Overwrite::Fail,
            mode: None,
            seed: 1,
        })
    }

    /// The definitions it is drawn with.
    pub fn definitions(&self) -> &[DefinitionSnapshot] {
        &self.definitions
    }

    /// Everything that keeps it from being sent. Makes what it has to in
    /// `folder` to find out, which [`Locked::pack`] won't make again.
    pub fn refusals(&mut self, folder: &Path, mac: &Mac<'_>) -> Result<Vec<Refusal>, Stop> {
        Ok(self.look(folder, mac)?.refused)
    }

    fn look(&mut self, folder: &Path, mac: &Mac<'_>) -> Result<Look, Stop> {
        let files = folder.join(FILES);
        std::fs::create_dir_all(&files)
            .map_err(|e| Stop::Failed(format!("{}: {e}", files.display())))?;
        self.hash(mac.cancel)?;
        let job = self.job()?;
        let mut refused: Vec<_> = refuse::settings(&self.settings).collect();
        refused.extend(self.unknown.iter().cloned().map(Refusal::Field));
        let missing = without_a_file(&job, &self.left_out).into_iter();
        refused.extend(missing.map(|p| Refusal::Engine(p.text)));
        let media = media::ready(self, &job, &files, mac.cancel)?;
        refused.extend(media.refused.iter().cloned());

        // A renderer like the other machine's, but for its fonts, whose every
        // answer is kept.
        let tape = Tape::default();
        let gpu = pm_gpu::Gpu::without_msl("pack").map_err(|e| Stop::Failed(e.to_string()))?;
        let mut renderer = Renderer::new(gpu.device, gpu.queue);
        let fonts = mac.fonts.clone().recorded(&tape);
        renderer.set_text_fonts(Some(fonts.make()));
        let effects = crate::give_effects(&mut renderer, &job, &self.definitions)?;
        crate::give_3d(&mut renderer, &job, &self.solid, fonts)?;
        refused.extend(effects.into_iter().map(|p| Refusal::Engine(p.text)));
        refused.extend(refuse::project(&job, &renderer));
        refused.sort();
        refused.dedup();
        Ok(Look {
            refused,
            job,
            media,
            renderer,
            tape,
        })
    }

    /// Writes `folder`'s manifest and every file in it that isn't one of the
    /// person's own, or says all that keeps it from being drawn elsewhere.
    pub fn pack(&mut self, folder: &Path, mac: &Mac<'_>) -> Result<Packed, Stop> {
        let look = self.look(folder, mac)?;
        crate::all_drawn(look.refused.iter().map(crate::problem).collect())?;
        let (files, job, mut renderer) = (folder.join(FILES), look.job, look.renderer);
        let failed = |e: String| Stop::Failed(format!("{}: {e}", folder.display()));
        let mut lengths = look.media.lengths;
        let write = |bytes: &[u8]| write_new(&files, bytes).map_err(|e| failed(e.to_string()));

        let drawing = !self.settings.delivery.compat.is_empty();
        let recorder = drawing.then(|| {
            let from = mac.layers.clone();
            let from = from.ok_or_else(|| Stop::Failed("no extensions to draw layers".into()));
            Ok::<_, Stop>(Arc::new(layers::Recorder::new(from?, files.clone())))
        });
        let recorder = recorder.transpose()?;
        if let Some(recorder) = &recorder {
            renderer.set_compat_rasters(Some(recorder.clone()));
        }
        let plan = plan_export_for(&job, &renderer)?;
        let text = lay_out_text(&mut renderer, &look.tape, &job, &plan, mac.cancel)?;
        let text = write(&text)?;
        let mut made = BTreeSet::from([text.clone()]);
        let layers = match recorder {
            Some(recorder) => {
                let list = recorder.list().map_err(|e| Stop::CannotDraw(vec![crate::problem(e)]))?;
                made.extend(list.iter().filter_map(|e| Some(e.picture.as_ref()?.file.clone())));
                Some(write(&serde_json::to_vec(&list).expect("a list is JSON"))?)
            }
            None => None,
        };
        let project = write(self.project.as_bytes())?;
        let definitions = match self.definitions.as_slice() {
            [] => None,
            list => Some(write(&serde_json::to_vec(list).expect("definitions are JSON"))?),
        };
        made.extend([Some(project.clone()), definitions.clone(), layers.clone()].into_iter().flatten());
        for hash in made {
            let file = std::fs::metadata(files.join(hash.as_str()));
            let length = file.map_err(|e| failed(e.to_string()))?.len();
            lengths.insert(hash, length);
        }
        let manifest = Manifest {
            version: VERSION,
            engine: ENGINE.to_owned(),
            composition: self.composition.clone(),
            saving_app_version: self.saving_app_version.clone(),
            settings: self.settings.clone(),
            solid: self.solid.clone(),
            project,
            definitions,
            text,
            layers,
            assets: look.media.assets,
            left_out: self.left_out.clone(),
            files: lengths,
        };
        let bytes = manifest.to_bytes();
        // What the other side would say of it.
        Manifest::read(&bytes)?;
        // Everything above was read from the files as they were.
        self.files.iter().try_for_each(|(path, file)| file.is_still(path))?;
        std::fs::write(folder.join(MANIFEST), bytes).map_err(|e| failed(e.to_string()))?;
        Ok(Packed {
            folder: folder.to_owned(),
            manifest,
            originals: look.media.originals,
        })
    }

    /// Reads every file that wasn't read yet.
    fn hash(&mut self, cancel: &AtomicBool) -> Result<(), Stop> {
        let files: Vec<_> = self.files.iter_mut().filter(|(_, f)| f.hash.is_none()).collect();
        let hashes = pm_model::parallel::map(files.len(), |i| {
            let (path, file) = &files[i];
            file.read(path, cancel, &mut std::io::sink())
        });
        for ((_, file), hash) in files.into_iter().zip(hashes) {
            file.hash = Some(hash?);
        }
        self.files.iter().try_for_each(|(path, file)| file.is_still(path))
    }
}

/// What a look at the export found.
struct Look {
    refused: Vec<Refusal>,
    job: ExportJob,
    media: media::Ready,
    renderer: Renderer,
    tape: Tape,
}

impl Media {
    fn files(&self) -> Vec<&Path> {
        match self {
            Media::File(path) => vec![path],
            Media::Sequence(path, frames) => {
                let frames = frames.iter().map(|(_, path)| path.as_path());
                std::iter::once(path.as_path()).chain(frames).collect()
            }
        }
    }
}

impl File {
    /// `Err` when the file at `path` isn't the one that was locked. A disk
    /// that was away has another number, and the same files.
    fn is_still(&self, path: &Path) -> Result<(), Stop> {
        let any = |version: FileVersion| FileVersion { device: 0, ..version };
        match FileVersion::of(path) {
            Some(now) if any(now) == any(self.version) => Ok(()),
            _ => Err(Stop::Changed(name(path))),
        }
    }

    /// Copies the file at `path` into `to` and hashes what it reads. What it
    /// returns is the hash of the file that was locked, or it returns `Err`.
    fn read(&self, path: &Path, cancel: &AtomicBool, to: &mut dyn Write) -> Result<Hash, Stop> {
        self.is_still(path)?;
        let failed = |e: std::io::Error| Stop::Failed(format!("{}: {e}", name(path)));
        let mut from = std::fs::File::open(path).map_err(failed)?;
        let mut hasher = Hasher::default();
        let mut buffer = vec![0; 1 << 20];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Stop::Cancelled);
            }
            let n = from.read(&mut buffer).map_err(failed)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            to.write_all(&buffer[..n]).map_err(failed)?;
        }
        self.is_still(path)?;
        let hash = hasher.finish();
        match &self.hash {
            Some(known) if *known != hash => Err(Stop::Changed(name(path))),
            _ => Ok(hash),
        }
    }
}

/// What a person calls the file.
fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// A folder whose manifest is written, with the person's own files still where
/// they were.
pub struct Packed {
    folder: PathBuf,
    pub manifest: Manifest,
    originals: BTreeMap<Hash, (PathBuf, File)>,
}

impl Packed {
    /// Writes the file named `hash` into `to`. It is sent when this returns
    /// `Ok`, and not before: a file that changed while it was read stops with
    /// its name.
    pub fn send(&self, hash: &Hash, cancel: &AtomicBool, to: &mut dyn Write) -> Result<(), Stop> {
        if let Some((path, file)) = self.originals.get(hash) {
            return file.read(path, cancel, to).map(drop);
        }
        let failed = |e: std::io::Error| Stop::Failed(format!("{hash}: {e}"));
        let mut file = std::fs::File::open(hash.path(&self.folder)).map_err(failed)?;
        std::io::copy(&mut file, to).map_err(failed).map(drop)
    }

    /// Brings the person's own files into the folder too, and says which it
    /// didn't have.
    pub fn complete(&self, cancel: &AtomicBool) -> Result<Vec<Hash>, Stop> {
        let mut brought = vec![];
        for hash in self.originals.keys() {
            let path = hash.path(&self.folder);
            if path.exists() {
                continue;
            }
            let failed = |e: std::io::Error| Stop::Failed(format!("{}: {e}", path.display()));
            let part = part(&self.folder.join(FILES));
            let mut file = std::fs::File::create(&part).map_err(failed)?;
            let sent = self.send(hash, cancel, &mut file);
            if let Err(stop) = sent {
                let _ = std::fs::remove_file(part);
                return Err(stop);
            }
            std::fs::rename(part, &path).map_err(failed)?;
            brought.push(hash.clone());
        }
        Ok(brought)
    }
}
