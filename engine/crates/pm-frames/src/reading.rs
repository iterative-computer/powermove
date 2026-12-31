//! How a machine reads a media file: the facts a picture or a sound depends
//! on. The Mac's go into the manifest, and a machine that reads any of them
//! differently stops with the file's name instead of drawing another picture.

use std::io::Read as _;
use std::path::Path;

use pm_media::image::{self, ImageFormat, StillImage};
use pm_media::pool::FramePool;
use pm_media::probe::MediaProbe;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Facts by name. `kind` is `movie`, `picture`, `vector` or `data` (a LUT:
/// read as text, the same everywhere).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Reading(Map<String, Value>);

impl Reading {
    /// Reads the file at `path`.
    pub fn of(path: &Path) -> Result<Reading, String> {
        let mut head = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(4096).read_to_end(&mut head))
            .map_err(|e| e.to_string())?;
        let facts = match image::sniff(&head) {
            ImageFormat::Svg => json!({ "kind": "vector" }),
            ImageFormat::Other => match pm_media::decode::service::MediaSource::open(path) {
                Ok(source) => movie(&source.probe),
                Err(_) => match pm_media::probe::probe(path) {
                    Ok(probed) => movie(&probed.probe),
                    Err(_) => json!({ "kind": "data" }),
                },
            },
            _ => still(&image::read(path, &FramePool::new(0)).map_err(|e| e.to_string())?),
        };
        match facts {
            Value::Object(facts) => Ok(Reading(facts)),
            _ => unreachable!("facts are an object"),
        }
    }

    /// The facts two machines don't agree on.
    pub fn differs(&self, other: &Reading) -> Vec<String> {
        let mut names: Vec<_> = self.0.keys().chain(other.0.keys()).cloned().collect();
        names.sort();
        names.dedup();
        names.retain(|name| self.0.get(name) != other.0.get(name));
        names
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }
}

fn still(still: &StillImage) -> Value {
    json!({
        "kind": "picture",
        "format": still.format,
        "size": [still.frame.format.width, still.frame.format.height],
        "bits": still.bit_depth,
        "float": still.float,
        "orientation": still.orientation,
        "color": still.color,
    })
}

fn movie(probe: &MediaProbe) -> Value {
    let video = probe.video.as_ref().map(|v| {
        json!({
            "codec": v.codec.codec,
            "size": [v.width, v.height],
            "pixelAspect": [v.pixel_aspect.0, v.pixel_aspect.1],
            "aperture": v.clean_aperture,
            "color": v.color.interpreted,
            "hdr": v.color.hdr,
            "mastering": v.color.mastering,
            "contentLight": v.color.content_light,
            "sequenceFrames": v.color.sequence_frames,
            "alpha": v.alpha,
            "fields": v.fields.order,
            "rotation": v.rotation,
            "timebase": v.timebase,
            "start": v.start_pts,
            "end": v.end_pts,
            "headGap": v.head_gap,
            "frames": v.frames,
        })
    });
    let sound: Vec<Value> = probe
        .streams
        .iter()
        .filter_map(|s| s.audio.as_ref().map(|a| (s, a)))
        .map(|(s, a)| {
            json!({
                "stream": s.index,
                "codec": a.codec,
                "rate": a.sample_rate,
                "channels": a.channels,
                "layout": a.channel_layout,
                "priming": a.priming,
                "readable": a.decodable,
                "timebase": s.timebase,
                "start": s.start_pts,
                "length": s.duration_pts,
            })
        })
        .collect();
    json!({
        "kind": "movie",
        "container": probe.container,
        "video": video,
        "videoStream": probe.video_stream,
        "sound": sound,
        "soundStream": probe.audio_stream,
    })
}
