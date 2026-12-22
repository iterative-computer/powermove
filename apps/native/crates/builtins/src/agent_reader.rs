//! Decode only user attachments and registered project assets. The decoder
//! gets one open descriptor, never a model-supplied file path or network URL.
use crate::LockShared;
use pm_agents::{
    launch::{Environment, Request},
    media::{Range, Reader, Segment},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub type Original = dyn Fn(&str, &str) -> Option<PathBuf> + Send + Sync;
#[derive(Default)]
struct Attachments {
    paths: Mutex<HashMap<String, PathBuf>>,
    videos: Arc<Mutex<std::collections::BTreeSet<String>>>,
}
#[derive(Clone, Default)]
pub(crate) struct Runs(Arc<Mutex<HashMap<String, Weak<Attachments>>>>);

impl Runs {
    pub fn steer(&self, run: &str, files: &mut [Value]) {
        if let Some(attachments) = self.0.shared().get(run).and_then(Weak::upgrade) {
            register(&attachments, run, files);
        }
    }
    /// Gives a run on a model that reads media its reader: the project's
    /// current assets and the run's own attachments, plus those a delegated
    /// run inherits from the `parent` workspace it was started from.
    pub fn configure(
        &self,
        env: &mut Environment,
        request: &mut Request,
        original: Option<Arc<Original>>,
        parent: Option<&Path>,
    ) {
        // Codex and Claude Code watch footage with pm.watch, by path.
        if !pm_agents::media::supported(request.model.as_deref())
            || request.provider != pm_agents::Provider::Aero
        {
            return;
        }
        let Some(bin) = env
            .vars
            .get("PM_FFMPEG_DIR")
            .map(|dir| Path::new(dir).join("bin"))
            .or_else(|| env.executable.parent().map(Path::to_owned))
        else {
            return;
        };
        if !bin.join("ffmpeg").is_file() || !bin.join("ffprobe").is_file() {
            return;
        }
        let attachments = Arc::new(Attachments::default());
        register(&attachments, &request.run, &mut request.files);
        let videos = attachments.videos.clone();
        let mut runs = self.0.shared();
        runs.retain(|_, v| v.strong_count() > 0);
        runs.insert(request.run.clone(), Arc::downgrade(&attachments));
        drop(runs);
        let roots: Vec<PathBuf> = std::iter::once(request.workspace.as_path())
            .chain(parent)
            .map(|root| root.join("attachments"))
            .collect();
        let project = request.project.clone();

        env.media = Some(Reader::new(move |range| {
            let attached = attachments.paths.shared().get(&range.source).cloned();
            if let Some(path) = attached {
                let path = path.canonicalize().map_err(|_| "Attachment unavailable.")?;
                if !roots
                    .iter()
                    .filter_map(|root| root.canonicalize().ok())
                    .any(|root| path.starts_with(root))
                {
                    return Err("Attachment unavailable.".into());
                }
                return decode(&bin, &path, range);
            }
            let path = project.as_deref()
                .and_then(|id| original.as_ref()?(id, &range.source))
                .ok_or("Use a current project asset id or attached mediaId. Relink offline originals first.")?;
            decode(&bin, &path, range)
        }).with_videos(videos));
    }
}

fn register(attachments: &Attachments, run: &str, files: &mut [Value]) {
    use sha2::{Digest, Sha256};
    let mut paths = attachments.paths.shared();
    let prefix = format!("{:x}", Sha256::digest(run));
    for file in files {
        if !file["type"]
            .as_str()
            .is_some_and(|t| t.starts_with("audio/") || t.starts_with("video/"))
        {
            continue;
        }
        if let Some(path) = file["path"].as_str().map(PathBuf::from) {
            // A delegated run keeps the ids its parent was shown, so the
            // task it was handed still names its recordings.
            let id = match file["mediaId"].as_str() {
                Some(id) if id.starts_with("attachment-") => id.to_owned(),
                _ => (paths.len() + 1..)
                    .map(|n| format!("attachment-{}-{n}", &prefix[..16]))
                    .find(|id| !paths.contains_key(id))
                    .unwrap(),
            };
            if file["type"]
                .as_str()
                .is_some_and(|t| t.starts_with("video/"))
            {
                let mut videos = attachments.videos.shared();
                if videos.len() < 128 {
                    videos.insert(id.clone());
                }
            }
            paths.insert(id.clone(), path);
            file["mediaId"] = id.into();
        }
    }
}

const FAILED: &str = "Could not decode this media range. Try a shorter range or use the project sampling and transcription tools.";
fn decode(bin: &Path, path: &Path, range: Range) -> Result<Segment, String> {
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut file = File::open(path).map_err(|_| FAILED)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(FAILED.into());
    }
    let mut run =
        |tool: &str, seek: Option<f64>, args: &[&str], limit: usize| -> Result<Vec<u8>, String> {
            file.rewind().map_err(|_| FAILED)?;
            let mut cmd = Command::new(bin.join(tool));
            cmd.args([
                "-v",
                "error",
                "-protocol_whitelist",
                "fd",
                "-format_whitelist",
                "mov,matroska,webm,avi,mp3,wav,aiff,flac,ogg,aac,mpegts,mpeg,caf",
                "-fd",
                "0",
            ]);
            if let Some(at) = seek {
                cmd.args(["-nostdin", "-threads", "2", "-ss", &at.to_string()]);
            }
            let mut child = cmd
                .args(["-i", "fd:"])
                .args(args)
                .stdin(file.try_clone().map_err(|_| FAILED)?)
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|_| FAILED)?;
            let stdout = child.stdout.take().unwrap();
            let output = std::thread::spawn(move || {
                let mut bytes = Vec::new();
                stdout
                    .take((limit + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map(|_| bytes)
            });
            let ok = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.success(),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(8))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                }
            };
            let bytes = output
                .join()
                .ok()
                .and_then(Result::ok)
                .filter(|b| ok && b.len() <= limit)
                .ok_or(FAILED)?;
            Ok(bytes)
        };
    let probe = run(
        "ffprobe",
        None,
        &[
            "-show_entries",
            "stream=codec_type,width,height,avg_frame_rate,r_frame_rate:stream_disposition=attached_pic:stream_side_data=rotation:format=duration",
            "-of",
            "json",
        ],
        65536,
    )?;
    let info: Value = serde_json::from_slice(&probe).map_err(|_| FAILED)?;
    let streams = info["streams"].as_array().ok_or(FAILED)?;
    let visual = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
    let video = visual.is_some();
    let audio = streams.iter().any(|s| s["codec_type"] == "audio");
    let length = info["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| s.is_finite());
    let mut filter =
        "scale=768:768:force_original_aspect_ratio=decrease:force_divisible_by=2".to_owned();
    if range.open_video && video {
        if range.source.len() > 64 {
            return Err("Video id too long.".into());
        }
        return Ok(Segment {
            info: json!({"video_id":range.source,"instruction":"Inspect this source with video_read."}),
            ..Default::default()
        });
    }
    if range.metadata || range.sampling.is_some() {
        let stream = visual.ok_or("This source has no video track.")?;
        let (mut width, mut height) = (
            stream["width"].as_u64().ok_or(FAILED)?,
            stream["height"].as_u64().ok_or(FAILED)?,
        );
        if stream["side_data_list"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["rotation"].as_i64().unwrap_or(0).rem_euclid(180) == 90)
        }) {
            std::mem::swap(&mut width, &mut height);
        }
        if range.metadata {
            let rate = ["avg_frame_rate", "r_frame_rate"]
                .iter()
                .find_map(|key| {
                    let (a, b) = stream[*key].as_str()?.split_once('/')?;
                    let fps = a.parse::<f64>().ok()? / b.parse::<f64>().ok()?;
                    (fps.is_finite() && fps > 0.).then_some(fps)
                })
                .ok_or(FAILED)?;
            let duration = length.ok_or(FAILED)?;
            return Ok(Segment {
                info: json!({"width":width,"height":height,"source_fps":rate,"has_audio":audio,"duration_seconds":duration}),
                ..Default::default()
            });
        }
        if let Some(options) = &range.sampling {
            let mut filters = vec![];
            if let Some(c) = &options.crop {
                if c.width == 0
                    || c.height == 0
                    || u64::from(c.x) + u64::from(c.width) > width
                    || u64::from(c.y) + u64::from(c.height) > height
                {
                    return Err("Choose a crop within the source dimensions.".into());
                }
                filters.push(format!(
                    "crop={}:{}:{}:{}:exact=1",
                    c.width, c.height, c.x, c.y
                ));
                width = c.width.into();
                height = c.height.into();
            }
            if let Some(size) = &options.size {
                filters.push(format!("scale={}:{}", size.width, size.height));
            } else if width > 2048 || height > 2048 {
                return Err("Request a frame size of at most 2048 pixels per side.".into());
            }
            filters.push("setsar=1".into());
            filter = filters.join(",");
        }
    }
    let duration = range
        .duration
        .min(length.unwrap_or(f64::INFINITY) - range.start);
    if duration <= 0. {
        return Err("Start is beyond the end of the source.".into());
    }
    let mut segment = Segment::default();
    if audio && range.audio {
        let bytes = run(
            "ffmpeg",
            Some(range.start),
            &[
                "-map",
                "0:a:0",
                "-t",
                &duration.to_string(),
                "-af",
                "aresample=16000:async=1:first_pts=0",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-f",
                "s16le",
                "pipe:1",
            ],
            960_000,
        )?;
        if bytes.len() >= 400 {
            segment.pcm = bytes;
        }
    }
    let mut times = vec![];
    if video {
        for i in 0..range.frames {
            let at = range.start
                + range.sampling.as_ref().map_or_else(
                    || duration * i as f64 / range.frames as f64,
                    |options| i as f64 / options.fps,
                );
            if at >= range.start + duration {
                break;
            }
            let bytes = run(
                "ffmpeg",
                Some(at),
                &[
                    "-map",
                    "0:V:0",
                    "-frames:v",
                    "1",
                    "-vf",
                    &filter,
                    "-c:v",
                    "mjpeg",
                    "-q:v",
                    "4",
                    "-f",
                    "image2pipe",
                    "pipe:1",
                ],
                768 * 1024,
            )?;
            if !bytes.is_empty() {
                times.push(at);
                segment.frames.push(bytes);
            }
        }
    }
    if segment.pcm.is_empty() && segment.frames.is_empty() {
        return Err("No requested audio or pictures in that range.".into());
    }
    segment.info = json!({"source":range.source,"durationSeconds":length,"hasAudio":audio,"hasVideo":video,
        "startSeconds":range.start,"audioSeconds":segment.pcm.len() as f64/32000.,"frameTimesSeconds":times});
    Ok(segment)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steered_attachments_are_isolated_by_run_and_expire_with_the_reader() {
        let runs = Runs::default();
        let a = Arc::new(Attachments::default());
        runs.0.shared().insert("first".into(), Arc::downgrade(&a));
        let mut files = [
            json!({"type":"audio/wav","path":"clip.wav"}),
            json!({"type":"text/plain","path":"secret.txt"}),
        ];
        runs.steer("second", &mut files);
        assert!(a.paths.shared().is_empty());
        runs.steer("first", &mut files);
        assert!(
            files[0]["mediaId"]
                .as_str()
                .unwrap()
                .starts_with("attachment-")
        );
        assert_eq!(a.paths.shared().len(), 1);
        assert!(files[1]["mediaId"].is_null());
        drop(a);
        assert!(runs.0.shared()["first"].upgrade().is_none());
    }

    #[test]
    fn reads_a_real_video_range_with_audio_and_silent_frames() {
        let bin = std::env::var_os("PM_FFMPEG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap())
                    .join("Library/Caches/powermove-engine/ffmpeg/out")
            })
            .join("bin");
        if !bin.join("ffmpeg").is_file() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        assert!(
            Command::new(bin.join("ffmpeg"))
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=128x96:rate=10:duration=2",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=duration=2",
                    "-c:v",
                    "mpeg4",
                    "-c:a",
                    "pcm_s16le"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let read = |start, frames, audio| {
            decode(
                &bin,
                &path,
                Range {
                    source: "test".into(),
                    start,
                    duration: 1.,
                    frames,
                    audio,
                    ..Default::default()
                },
            )
        };
        let both = read(0.5, 2, true).unwrap();
        assert_eq!(both.info["frameTimesSeconds"], json!([0.5, 1.0]));
        assert_eq!(both.pcm.len(), 32000);
        assert!(both.pcm.iter().any(|&b| b != 0));
        assert_eq!(both.frames.len(), 2);
        assert!(both.frames[0].starts_with(&[0xff, 0xd8]));
        assert_ne!(both.frames[0], both.frames[1]);
        assert!(read(1., 1, false).unwrap().pcm.is_empty());
        let audio = read(1.5, 0, true).unwrap();
        assert!(audio.frames.is_empty());
        assert_eq!(audio.pcm.len(), 16000);
        assert!(read(3., 1, true).is_err());

        // Aero's Astra gets the scoped reader, including live steers; Codex
        // watches footage with pm.watch, by path.
        let folder = dir.path().join("attachments");
        std::fs::create_dir(&folder).unwrap();
        let staged = folder.join("attached.mov");
        std::fs::copy(&path, &staged).unwrap();
        for (provider, model) in [
            ("aero", "pm/openai/gpt-6.3-astra"),
            ("chatgpt", "gpt-6.3-astra"),
        ] {
            let mut request: Request = serde_json::from_value(json!({
                "run":"r","prompt":"listen","provider":provider,"model":model,"access":"editor",
                "approval":"auto","computer_consent":false,"workspace":dir.path(),"images":[],
                "files":[{"type":"video/quicktime","path":staged}],"project":"example"
            }))
            .unwrap();
            let mut env = Environment {
                executable: bin.join("Powermove"),
                ..Default::default()
            };
            let original = path.clone();
            let runs = Runs::default();
            runs.configure(
                &mut env,
                &mut request,
                Some(Arc::new(move |project, id| {
                    (project == "example" && id == "asset").then(|| original.clone())
                })),
                None,
            );
            if provider == "chatgpt" {
                assert!(env.media.is_none());
                assert!(request.files[0]["mediaId"].is_null());
                continue;
            }
            let reader = env.media.unwrap();
            let mut live = [json!({"type":"video/quicktime","path":staged})];
            runs.steer("r", &mut live);
            for id in [
                &request.files[0]["mediaId"],
                &live[0]["mediaId"],
                &json!("asset"),
            ] {
                let sample = reader
                    .read(json!({"source":id,"duration":0.25,"frames":1}))
                    .unwrap();
                assert_eq!(sample.frames.len(), 1);
                assert_eq!(sample.pcm.len(), 8000);
            }
            assert!(reader.read(json!({"source":path})).is_err());
            if provider == "aero" {
                assert_eq!(reader.videos().len(), 2);
                assert_eq!(
                    reader.open(json!({"source":"asset"})).unwrap().info["video_id"],
                    "asset"
                );
                let info = reader
                    .video(&json!({"type":"video_metadata_call","video_id":"asset"}))
                    .unwrap()
                    .info;
                assert_eq!(
                    info,
                    json!({"width":128,"height":96,"duration_seconds":2.0,"source_fps":10.0,"has_audio":true})
                );
                let mut call = json!({"type":"video_read_call","video_id":"asset","start_seconds":0.5,"end_seconds":2.5,
                     "modalities":["frames","audio"],"frames":{"fps":3,"size":{"width":64,"height":48},"crop":{"x":12,"y":8,"width":80,"height":64}}});
                let sample = reader.video(&call).unwrap();
                assert_eq!(sample.frames.len(), 5);
                assert_eq!(sample.pcm.len(), 48000);
                assert!(
                    (sample.info["frameTimesSeconds"][4].as_f64().unwrap() - 1.833333).abs() < 1e-5
                );
                // JPEG SOF carries height and width in big endian.
                assert!(
                    sample.frames[0]
                        .windows(9)
                        .any(|p| p[..2] == [255, 192] && p[5..9] == [0, 48, 0, 64])
                );
                call["frames"]["crop"]["x"] = 100.into();
                assert!(reader.video(&call).is_err());
                call["frames"]["fps"] = 200.into();
                assert!(reader.video(&call).is_err());
            }
        }
    }
}
