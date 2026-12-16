//! YouTube videos on the canvas, fetched with yt-dlp: a video's facts (title,
//! channel, duration), its thumbnail, and the video itself as an H.264/AAC
//! MP4 at most 1080 lines, footage like any other on the board. yt-dlp is a
//! managed runtime (see `Runtime`). YouTube offers its better versions as
//! separate picture and sound streams: both are downloaded and combined with
//! AVFoundation, as they are, without re-encoding. Fetching blocks the
//! calling thread: call it on a background thread, with a `Cancel` to stop
//! it (cancelling stops yt-dlp and every process it started).
mod runtime;

#[cfg(target_os = "macos")]
mod fetch;
#[cfg(target_os = "macos")]
mod mux;

pub use runtime::{Runtime, YT_DLP_VERSION};

#[cfg(target_os = "macos")]
pub use fetch::YouTube;
#[cfg(target_os = "macos")]
pub use mux::mux;

use crate::Error;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The most lines a downloaded video has (on its short side, so a vertical
/// Short is 1080 × 1920).
pub const MAX_LINES: u32 = 1080;

/// Stops a fetch from another thread.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// What a fetch is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Downloading yt-dlp itself (once).
    Runtime,
    /// Reading the video's details.
    Reading,
    /// Downloading the video.
    Downloading,
    /// Combining its picture and sound.
    Combining,
}

/// How far a fetch has come.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    /// Of this stage, 0 to 1, when it is known.
    pub fraction: Option<f64>,
}

/// A video's facts, as yt-dlp reads them.
#[derive(Clone, Debug, PartialEq)]
pub struct Metadata {
    /// The 11-character video id.
    pub id: String,
    pub title: String,
    pub channel: Option<String>,
    /// Seconds (unknown for a live stream).
    pub duration: Option<f64>,
    /// The web address of its largest thumbnail, a JPEG where there is one.
    pub thumbnail: Option<String>,
    /// Streaming live now, or scheduled.
    pub live: bool,
    pub formats: Vec<Format>,
}

/// One version of a video YouTube offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    pub id: String,
    /// The container's extension ("mp4", "m4a", "webm").
    pub ext: String,
    /// How it is served ("https"; "m3u8_native" for a playlist of pieces).
    pub protocol: String,
    /// Its video codec ("avc1.64002A"), "none" when it has no picture.
    pub vcodec: String,
    /// Its audio codec ("mp4a.40.2"), "none" when it has no sound.
    pub acodec: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    /// Kilobits a second.
    pub bitrate: Option<f64>,
    /// Bytes, exact or estimated.
    pub size: Option<u64>,
    /// Sound with its dynamic range compressed (YouTube's "DRC" streams).
    pub drc: bool,
    pub drm: bool,
}

impl Format {
    fn has_video(&self) -> bool {
        !self.vcodec.is_empty() && self.vcodec != "none"
    }

    fn has_audio(&self) -> bool {
        !self.acodec.is_empty() && self.acodec != "none"
    }

    /// The short side: what "1080p" counts.
    fn lines(&self) -> u32 {
        match (self.width, self.height) {
            (Some(w), Some(h)) => w.min(h),
            (_, Some(h)) => h,
            _ => 0,
        }
    }

    fn h264(&self) -> bool {
        self.vcodec.starts_with("avc1")
            && self.ext == "mp4"
            && self.lines() > 0
            && self.lines() <= MAX_LINES
    }

    fn aac(&self) -> bool {
        self.acodec.starts_with("mp4a") && matches!(self.ext.as_str(), "m4a" | "mp4")
    }

    fn direct(&self) -> bool {
        !self.drm && matches!(self.protocol.as_str(), "https" | "http")
    }
}

/// Which versions of a video are downloaded.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// One file with picture and sound (or only a picture, when the video
    /// has no sound).
    Single(Format),
    /// Picture and sound apart, combined once downloaded.
    Pair { video: Format, audio: Format },
}

impl Plan {
    pub fn video(&self) -> &Format {
        match self {
            Plan::Single(f) | Plan::Pair { video: f, .. } => f,
        }
    }

    pub fn has_audio(&self) -> bool {
        match self {
            Plan::Single(f) => f.has_audio(),
            Plan::Pair { .. } => true,
        }
    }
}

/// The video id in a YouTube link (watch, youtu.be, Shorts, embed and live
/// links), or a bare 11-character id.
pub fn video_id(link: &str) -> Option<String> {
    let link = link.trim();
    let is_id = |s: &str| {
        s.len() == 11
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if is_id(link) {
        return Some(link.to_owned());
    }
    let rest = link
        .strip_prefix("https://")
        .or_else(|| link.strip_prefix("http://"))
        .unwrap_or(link);
    let (host, rest) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let host = ["www.", "m.", "music."]
        .iter()
        .find_map(|p| host.strip_prefix(p))
        .unwrap_or(&host);
    let rest = rest.split('#').next().unwrap_or("");
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut segments = path.split('/');
    let candidate = match host {
        "youtu.be" => segments.next(),
        "youtube.com" | "youtube-nocookie.com" => match segments.next() {
            Some("watch") => query.split('&').find_map(|pair| pair.strip_prefix("v=")),
            Some("shorts" | "embed" | "live" | "v" | "e") => segments.next(),
            _ => None,
        },
        _ => None,
    };
    candidate.filter(|c| is_id(c)).map(str::to_owned)
}

/// The watch page of a video id: the only address yt-dlp is given.
pub fn watch_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

/// Reads yt-dlp's `-J` answer.
pub fn parse_metadata(json: &str) -> crate::Result<Metadata> {
    let value: Value = serde_json::from_str(json)
        .map_err(|_| Error::Video("yt-dlp’s answer wasn’t a video’s details.".into()))?;
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let id =
        text(&value, "id").ok_or_else(|| Error::Video("yt-dlp’s answer named no video.".into()))?;
    let live = value
        .get("is_live")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || matches!(
            text(&value, "live_status").as_deref(),
            Some("is_live" | "is_upcoming")
        );
    let formats = value
        .get("formats")
        .and_then(Value::as_array)
        .map(|formats| formats.iter().filter_map(format).collect())
        .unwrap_or_default();
    Ok(Metadata {
        title: text(&value, "title").unwrap_or_else(|| id.clone()),
        channel: text(&value, "channel").or_else(|| text(&value, "uploader")),
        duration: value
            .get("duration")
            .and_then(Value::as_f64)
            .filter(|d| *d > 0.),
        thumbnail: thumbnail(&value),
        live,
        formats,
        id,
    })
}

fn format(value: &Value) -> Option<Format> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let number = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.)
    };
    let id = text("format_id")?;
    Some(Format {
        ext: text("ext").unwrap_or_default(),
        protocol: text("protocol").unwrap_or_else(|| "https".into()),
        vcodec: text("vcodec").unwrap_or_else(|| "none".into()),
        acodec: text("acodec").unwrap_or_else(|| "none".into()),
        width: number("width").map(|v| v as u32),
        height: number("height").map(|v| v as u32),
        fps: number("fps"),
        bitrate: number("tbr"),
        size: number("filesize")
            .or_else(|| number("filesize_approx"))
            .map(|v| v as u64),
        drc: id.ends_with("-drc") || text("format_note").is_some_and(|n| n.contains("DRC")),
        drm: value
            .get("has_drm")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        id,
    })
}

/// The largest thumbnail, a JPEG where there is one.
fn thumbnail(value: &Value) -> Option<String> {
    let listed = value.get("thumbnails").and_then(Value::as_array);
    let best = listed.and_then(|thumbnails| {
        thumbnails
            .iter()
            .filter_map(|t| {
                let url = t.get("url")?.as_str()?;
                let jpeg = url.split('?').next().unwrap_or(url).ends_with(".jpg");
                let width = t.get("width").and_then(Value::as_u64).unwrap_or(0);
                let preference = t.get("preference").and_then(Value::as_i64).unwrap_or(-100);
                Some(((jpeg, width, preference), url))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, url)| url.to_owned())
    });
    best.or_else(|| {
        value
            .get("thumbnail")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

/// Picks the versions to download: the best H.264 picture at most
/// `MAX_LINES` with the best AAC sound (not the compressed-range kind), or
/// one file with both when it is as good. Served directly, never DRM.
pub fn plan(formats: &[Format]) -> crate::Result<Plan> {
    let picture = |f: &&Format| {
        (
            f.lines(),
            f.fps.unwrap_or(0.).round() as u32,
            f.bitrate.unwrap_or(0.) as u64,
        )
    };
    let sound = |f: &&Format| (!f.drc, f.bitrate.unwrap_or(0.) as u64);
    let direct = formats.iter().filter(|f| f.direct());
    let single = direct
        .clone()
        .filter(|f| f.h264() && f.aac())
        .max_by_key(picture);
    let video = direct
        .clone()
        .filter(|f| f.h264() && !f.has_audio())
        .max_by_key(picture);
    let audio = direct
        .filter(|f| f.aac() && !f.has_video())
        .max_by_key(sound);
    Ok(match (single, video, audio) {
        (Some(single), Some(video), _) if single.lines() >= video.lines() => {
            Plan::Single(single.clone())
        }
        (_, Some(video), Some(audio)) => Plan::Pair {
            video: video.clone(),
            audio: audio.clone(),
        },
        (Some(single), _, _) => Plan::Single(single.clone()),
        (None, Some(video), None) => Plan::Single(video.clone()),
        _ => {
            return Err(Error::Video(
                "YouTube offers this video only in formats Powermove can’t play (it needs H.264)."
                    .into(),
            ));
        }
    })
}

/// The progress template given to yt-dlp, and the lines it prints with it.
pub(crate) const PROGRESS_TEMPLATE: &str = "download:pm-progress %(progress.downloaded_bytes)s \
     %(progress.total_bytes)s %(progress.total_bytes_estimate)s";

/// Bytes downloaded and the total (exact or estimated) from a progress line.
pub fn parse_progress(line: &str) -> Option<(u64, Option<u64>)> {
    let mut parts = line.trim().strip_prefix("pm-progress ")?.split_whitespace();
    let number = |s: Option<&str>| {
        s.and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.)
            .map(|v| v as u64)
    };
    let done = number(parts.next())?;
    let exact = number(parts.next());
    let estimate = number(parts.next());
    Some((done, exact.or(estimate).filter(|t| *t > 0)))
}

/// The sentence for yt-dlp's last error.
pub fn error_from(stderr: &str) -> Error {
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.starts_with("ERROR:"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("");
    let lower = line.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let video = |sentence: &str| Error::Video(sentence.into());
    if has(&["private video"]) {
        video("This video is private.")
    } else if has(&[
        "confirm your age",
        "age-restricted",
        "inappropriate for some users",
    ]) {
        video(
            "YouTube shows this video only to signed-in viewers old enough to watch it, so it can’t be downloaded.",
        )
    } else if has(&["members-only", "members only", "join this channel"]) {
        video("This video is only for the channel’s members.")
    } else if has(&[
        "not available in your country",
        "made this video available in your country",
        "geo restrict",
    ]) {
        video("This video isn’t available in your country.")
    } else if has(&[
        "premieres in",
        "live event will begin",
        "is upcoming",
        "this live event",
    ]) {
        video("This video hasn’t started yet.")
    } else if has(&["not a bot", "http error 429", "too many requests"]) {
        video("YouTube is limiting downloads from this Mac. Try again in a while.")
    } else if has(&[
        "video unavailable",
        "has been removed",
        "no longer available",
        "terminated",
        "does not exist",
    ]) {
        video("This video isn’t on YouTube any more.")
    } else if has(&["unsupported url", "not a valid url", "is not a valid"]) {
        video("That link isn’t a YouTube video.")
    } else if has(&["requested format is not available"]) {
        video("YouTube offers this video only in formats Powermove can’t play.")
    } else if has(&[
        "unable to download",
        "urlopen error",
        "name resolution",
        "nodename nor servname",
        "timed out",
        "network is unreachable",
        "connection",
        "ssl",
    ]) {
        Error::Network(
            "YouTube couldn’t be reached. Check the internet connection and try again.".into(),
        )
    } else {
        let detail = line.strip_prefix("ERROR:").unwrap_or(line).trim();
        // "[youtube] <id>: Something happened"
        let detail = match detail.strip_prefix('[').and_then(|d| d.split_once("] ")) {
            Some((_, after)) => after.split_once(": ").map_or(after, |(_, message)| message),
            None => detail,
        };
        let detail = detail.trim_end_matches('.');
        if detail.is_empty() {
            video("yt-dlp stopped without saying why.")
        } else {
            Error::Video(format!("YouTube couldn’t provide this video: {detail}."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Metadata {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/youtube/big-buck-bunny.json"
        );
        parse_metadata(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn links_name_their_video() {
        for link in [
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
            "https://youtube.com/watch?feature=share&v=aqz-KE-bpKQ&t=42",
            "http://m.youtube.com/watch?v=aqz-KE-bpKQ#comments",
            "https://music.youtube.com/watch?v=aqz-KE-bpKQ&list=RD",
            "https://youtu.be/aqz-KE-bpKQ?si=abc",
            "youtu.be/aqz-KE-bpKQ",
            "https://www.youtube.com/shorts/aqz-KE-bpKQ",
            "https://www.youtube.com/embed/aqz-KE-bpKQ?start=3",
            "https://www.youtube-nocookie.com/embed/aqz-KE-bpKQ",
            "https://www.youtube.com/live/aqz-KE-bpKQ?feature=shared",
            " aqz-KE-bpKQ ",
        ] {
            assert_eq!(video_id(link).as_deref(), Some("aqz-KE-bpKQ"), "{link}");
        }
        for link in [
            "https://vimeo.com/123456789",
            "https://www.youtube.com/@Blender",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/watch?v=-oops; rm -rf",
            "https://evil.example/watch?v=aqz-KE-bpKQ",
            "--exec=open",
            "",
        ] {
            assert_eq!(video_id(link), None, "{link}");
        }
        assert_eq!(
            watch_url("aqz-KE-bpKQ"),
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ"
        );
    }

    #[test]
    fn metadata_reads_the_facts_and_the_largest_jpeg_thumbnail() {
        let metadata = fixture();
        assert_eq!(metadata.id, "aqz-KE-bpKQ");
        assert_eq!(
            metadata.title,
            "Big Buck Bunny 60fps 4K - Official Blender Foundation Short Film"
        );
        assert_eq!(metadata.channel.as_deref(), Some("Blender"));
        assert_eq!(metadata.duration, Some(635.));
        assert!(!metadata.live);
        assert_eq!(
            metadata.thumbnail.as_deref(),
            Some("https://i.ytimg.com/vi/aqz-KE-bpKQ/maxresdefault.jpg")
        );
        assert_eq!(metadata.formats.len(), 49);
        let drc = metadata.formats.iter().find(|f| f.id == "140-drc").unwrap();
        assert!(drc.drc && drc.aac() && !drc.has_video());
    }

    #[test]
    fn the_plan_takes_1080p_h264_with_aac_sound() {
        let metadata = fixture();
        let plan = plan(&metadata.formats).unwrap();
        let Plan::Pair { video, audio } = &plan else {
            panic!("{plan:?}");
        };
        // 299: avc1 1920×1080 at 60 fps over HTTPS; never the HLS copy (312),
        // VP9 or AV1, or anything taller.
        assert_eq!(
            (video.id.as_str(), video.width, video.height),
            ("299", Some(1920), Some(1080))
        );
        // 140: AAC at 129 kb/s, not its compressed-range twin.
        assert_eq!(audio.id, "140");
        assert!(plan.has_audio());
    }

    #[test]
    fn one_file_wins_when_it_is_as_good() {
        let mut formats = fixture().formats;
        let mut progressive = formats.iter().find(|f| f.id == "299").unwrap().clone();
        progressive.id = "37".into();
        progressive.acodec = "mp4a.40.2".into();
        formats.push(progressive);
        assert_eq!(plan(&formats).unwrap().video().id, "37");
        // A vertical Short counts its short side.
        let short = Format {
            id: "s".into(),
            ext: "mp4".into(),
            protocol: "https".into(),
            vcodec: "avc1.640028".into(),
            acodec: "mp4a.40.2".into(),
            width: Some(1080),
            height: Some(1920),
            fps: Some(30.),
            bitrate: Some(3000.),
            size: None,
            drc: false,
            drm: false,
        };
        assert_eq!(
            plan(std::slice::from_ref(&short)).unwrap(),
            Plan::Single(short.clone())
        );
        let only_vp9: Vec<Format> = fixture()
            .formats
            .into_iter()
            .filter(|f| !f.vcodec.starts_with("avc1"))
            .collect();
        assert!(matches!(plan(&only_vp9), Err(Error::Video(_))));
    }

    #[test]
    fn progress_lines_give_bytes_and_totals() {
        assert_eq!(
            parse_progress("pm-progress 1024 4096 NA"),
            Some((1024, Some(4096)))
        );
        assert_eq!(
            parse_progress("pm-progress 1024 NA 5000.5"),
            Some((1024, Some(5000)))
        );
        assert_eq!(parse_progress("  pm-progress 7 NA NA\n"), Some((7, None)));
        assert_eq!(parse_progress("[download]  42.0% of 10MiB"), None);
        assert_eq!(parse_progress("pm-progress NA NA NA"), None);
    }

    #[test]
    fn errors_become_sentences() {
        let say = |stderr: &str| error_from(stderr).to_string();
        assert_eq!(
            say(
                "ERROR: [youtube] aqz-KE-bpKQ: Private video. Sign in if you've been granted access"
            ),
            "This video is private."
        );
        assert_eq!(
            say("WARNING: x\nERROR: [youtube] aqz-KE-bpKQ: Video unavailable"),
            "This video isn’t on YouTube any more."
        );
        assert!(
            say("ERROR: [youtube] id: Sign in to confirm your age.")
                .starts_with("YouTube shows this video only to signed-in viewers")
        );
        assert_eq!(
            say("ERROR: [youtube] id: Sign in to confirm you’re not a bot."),
            "YouTube is limiting downloads from this Mac. Try again in a while."
        );
        assert_eq!(
            say(
                "ERROR: [youtube] id: Unable to download webpage: <urlopen error [Errno 8] nodename nor servname provided>"
            ),
            "The download failed: YouTube couldn’t be reached. Check the internet connection and try again."
        );
        assert_eq!(
            say("ERROR: [youtube] id: Something new went wrong."),
            "YouTube couldn’t provide this video: Something new went wrong."
        );
        assert_eq!(say(""), "yt-dlp stopped without saying why.");
    }
}
