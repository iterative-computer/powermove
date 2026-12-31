//! The layers extensions draw. An extension of api 1 to 3 may draw a layer
//! itself, with code that runs only in the Mac's app: the Mac asks it for
//! every picture the export needs ([`Recorder`]) and the other machine finds
//! them by composition, layer, time and scale ([`Sent`]), or stops.
//!
//! The list is JSON, sorted, one [`Entry`] for each picture. Its samples are a
//! file of their own, a raw deflate stream of tightly packed rows, so a layer
//! that stands still is sent once.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use pm_protocol::common::PixelRect;
use pm_render::compat::{CompatAnswer, CompatFormat, CompatRaster, CompatRasters, CompatSource};
use serde::{Deserialize, Serialize};

use crate::Stop;
use crate::contract::{Folder, Hash, write_new};

/// What the extension answered for one layer at one frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    pub composition: String,
    pub layer: String,
    /// The composition's time, in seconds.
    pub time: f64,
    /// Output pixels for each of the layer's.
    pub scale: f64,
    /// `None`: it left the layer to the engine.
    pub picture: Option<Picture>,
}

/// A layer's picture (`pm_render::compat::CompatRaster`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub format: CompatFormat,
    pub anchor: [f64; 2],
    pub size: [f64; 2],
    pub uv: [f64; 4],
    pub window: Option<[u32; 4]>,
    pub file: Hash,
}

impl Picture {
    /// The bytes its file unpacks to; `None` when no picture is that size.
    fn bytes(&self) -> Option<usize> {
        const SIDE: u32 = 16_384;
        let [x, y, w, h] = self.window.unwrap_or([0, 0, self.width, self.height]);
        let inside = |at: u32, len: u32, whole: u32| at.checked_add(len).is_some_and(|e| e <= whole);
        let pixel = match self.format {
            CompatFormat::Rgba8Premultiplied | CompatFormat::Rgba8Straight => 4,
            CompatFormat::Rgba16fPremultiplied => 8,
            CompatFormat::Png => return None,
        };
        let fits = self.width <= SIDE
            && self.height <= SIDE
            && inside(x, w, self.width)
            && inside(y, h, self.height);
        fits.then(|| w as usize * h as usize * pixel)
    }
}

/// Composition, layer, time and scale, to the bit.
type Key = (String, String, u64, u64);

fn key(composition: &str, layer: &str, time: f64, scale: f64) -> Key {
    let (time, scale) = (time.to_bits(), scale.to_bits());
    (composition.to_owned(), layer.to_owned(), time, scale)
}

type Kept = Result<(Option<Picture>, CompatAnswer), String>;

/// The app's extensions, with everything they answered kept in a folder.
pub struct Recorder {
    from: Arc<dyn CompatRasters>,
    files: PathBuf,
    kept: Mutex<BTreeMap<Key, Kept>>,
}

impl Recorder {
    /// `files` is where the pictures are written, by hash.
    pub fn new(from: Arc<dyn CompatRasters>, files: PathBuf) -> Recorder {
        Recorder {
            from,
            files,
            kept: Mutex::default(),
        }
    }

    /// The list of all that was asked for, and the files it names.
    pub fn list(&self) -> Result<Vec<Entry>, String> {
        let kept = self.kept.lock().unwrap();
        let entry = |((composition, layer, time, scale), kept): (&Key, &Kept)| {
            let (picture, _) = kept.as_ref().map_err(Clone::clone)?;
            Ok(Entry {
                composition: composition.clone(),
                layer: layer.clone(),
                time: f64::from_bits(*time),
                scale: f64::from_bits(*scale),
                picture: picture.clone(),
            })
        };
        kept.iter().map(entry).collect()
    }

    fn keep(&self, answer: &CompatAnswer) -> Result<Option<Picture>, String> {
        let raster = match answer {
            CompatAnswer::Raster(raster) => raster,
            CompatAnswer::Native => return Ok(None),
            CompatAnswer::Failed(why) => return Err(why.clone()),
            CompatAnswer::Missing => return Err("the app sent no picture".into()),
        };
        let mut packed =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        let bytes = packed.write_all(&raster.data).and_then(|()| packed.finish());
        let bytes = bytes.map_err(|e| e.to_string())?;
        let picture = Picture {
            width: raster.width,
            height: raster.height,
            format: raster.format,
            anchor: raster.anchor,
            size: raster.size,
            uv: raster.uv,
            window: raster.window,
            file: write_new(&self.files, &bytes).map_err(|e| e.to_string())?,
        };
        let numbers = picture.anchor.iter().chain(&picture.size).chain(&picture.uv);
        if picture.bytes() != Some(raster.data.len()) || !numbers.into_iter().all(|n| n.is_finite())
        {
            return Err("the extension's picture isn't one".into());
        }
        Ok(Some(picture))
    }
}

impl CompatRasters for Recorder {
    fn producing(&self, source: CompatSource) -> bool {
        source == CompatSource::RasterOverride && self.from.producing(source)
    }

    fn answer(
        &self,
        composition: &str,
        layer: &str,
        time: f64,
        scale: f64,
        source: CompatSource,
        _: Option<PixelRect>,
    ) -> CompatAnswer {
        if !self.producing(source) {
            return CompatAnswer::Native;
        }
        let key = key(composition, layer, time, scale);
        if let Some(Ok((_, answer))) = self.kept.lock().unwrap().get(&key) {
            return answer.clone();
        }
        let answer = self.from.answer(composition, layer, time, scale, source, None);
        // Its samples are in the file now, and a frame that is only planned
        // needs none.
        let (kept, answer) = match self.keep(&answer) {
            Ok(picture) => {
                let answer = match answer {
                    CompatAnswer::Raster(r) => CompatAnswer::Raster(Arc::new(CompatRaster {
                        data: Arc::default(),
                        width: r.width,
                        height: r.height,
                        format: r.format,
                        anchor: r.anchor,
                        size: r.size,
                        uv: r.uv,
                        window: r.window,
                    })),
                    other => other,
                };
                (Ok((picture, answer.clone())), answer)
            }
            Err(why) => (Err(format!("layer {layer} in {composition}: {why}")), answer),
        };
        self.kept.lock().unwrap().insert(key, kept);
        answer
    }
}

/// The pictures of a folder.
pub struct Sent {
    entries: HashMap<Key, Option<(Picture, PathBuf, usize)>>,
    /// The last frame's, which its bands and passes ask for again.
    open: Mutex<HashMap<Key, CompatAnswer>>,
}

impl Sent {
    pub fn open(folder: &Folder, list: &Hash) -> Result<Sent, Stop> {
        let list: Vec<Entry> = serde_json::from_slice(&folder.read(list)?)
            .map_err(|e| Stop::Folder(format!("the layers' list: {e}")))?;
        let mut entries = HashMap::with_capacity(list.len());
        for entry in list {
            let at = key(&entry.composition, &entry.layer, entry.time, entry.scale);
            let picture = match entry.picture {
                None => None,
                Some(picture) => {
                    let bytes = picture
                        .bytes()
                        .ok_or_else(|| Stop::Folder("a layer of an impossible size".into()))?;
                    let path = folder.path(&picture.file)?;
                    Some((picture, path, bytes))
                }
            };
            if entries.insert(at, picture).is_some() {
                return Err(Stop::Folder("the layers' list says a picture twice".into()));
            }
        }
        Ok(Sent {
            entries,
            open: Mutex::default(),
        })
    }
}

impl CompatRasters for Sent {
    fn producing(&self, source: CompatSource) -> bool {
        source == CompatSource::RasterOverride
    }

    fn answer(
        &self,
        composition: &str,
        layer: &str,
        time: f64,
        scale: f64,
        source: CompatSource,
        _: Option<PixelRect>,
    ) -> CompatAnswer {
        if !self.producing(source) {
            return CompatAnswer::Native;
        }
        let key = key(composition, layer, time, scale);
        let Some(entry) = self.entries.get(&key) else {
            return CompatAnswer::Failed("its picture didn't come with the project".into());
        };
        let Some((picture, path, bytes)) = entry else {
            return CompatAnswer::Native;
        };
        let mut open = self.open.lock().unwrap();
        if let Some(answer) = open.get(&key) {
            return answer.clone();
        }
        let mut data = Vec::new();
        let unpacked = std::fs::File::open(path).and_then(|file| {
            let packed = flate2::read::DeflateDecoder::new(std::io::BufReader::new(file));
            packed.take(*bytes as u64 + 1).read_to_end(&mut data)
        });
        if unpacked.ok() != Some(*bytes) {
            return CompatAnswer::Failed("its picture can't be read".into());
        }
        let answer = CompatAnswer::Raster(Arc::new(CompatRaster {
            width: picture.width,
            height: picture.height,
            format: picture.format,
            anchor: picture.anchor,
            size: picture.size,
            uv: picture.uv,
            window: picture.window,
            data: Arc::new(data),
        }));
        open.retain(|(_, _, time, _), _| *time == key.2);
        open.insert(key, answer.clone());
        answer
    }
}
