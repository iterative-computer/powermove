//! What surrounds the card's encoder, over streams VideoToolbox made of the
//! same frames (`tests/support/card.rs`), handed on the way NVENC does: in
//! Annex B, in decoding order.

use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64};

use pm_media::sys::ffmpeg as ff;
use pm_time::{Rate, TimecodeFormat};

use super::encoder::{self, Encoder, Parameters, Siting};
use super::{MovieSink, examine, mux::Muxer};
use crate::ff::{Demuxer, check, cstr, file_url};
use crate::pipeline::Pipeline;
use crate::pipeline::test_sinks::MemorySink;
use crate::verify::Evidence;
use crate::*;

#[path = "../../tests/support/card.rs"]
mod card;

/// A folder that goes away with the test.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let name = format!("pm-export-movie-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn names(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.0).unwrap();
        entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the encoder is given for `spec`: its frames, converted.
fn frames(spec: &ExportSpec) -> Vec<EncoderInput> {
    let mut video = spec.clone();
    (video.audio, video.timecode) = (None, None);
    let mut pipeline = Pipeline::new(video, MemorySink::default()).unwrap();
    for n in 0..spec.frames {
        let (width, height, rgba) = (spec.width, spec.height, &card::picture(n));
        pipeline
            .push_frame(&WorkingFrame {
                width,
                height,
                rgba,
            })
            .unwrap();
    }
    pipeline.finish().unwrap().frames
}

/// The packets of a fixture as an encoder hands them out.
struct Stream {
    fmt: Demuxer,
    annex_b: *mut ff::AVBSFContext,
    siting: Option<Siting>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { ff::av_bsf_free(&mut self.annex_b) };
    }
}

impl Stream {
    fn open(spec: &ExportSpec) -> Self {
        pm_media::ff::init();
        let url = file_url(&spec.destination);
        let filter = match spec.codec {
            Codec::H264 { .. } => "h264_mp4toannexb",
            _ => "hevc_mp4toannexb",
        };
        unsafe {
            let mut fmt = ptr::null_mut();
            let opened =
                ff::avformat_open_input(&mut fmt, url.as_ptr(), ptr::null(), ptr::null_mut());
            check("open", opened).unwrap();
            let video = *(*fmt).streams;
            let filter = ff::av_bsf_get_by_name(cstr(filter).as_ptr());
            let mut annex_b = ptr::null_mut();
            check("filter", ff::av_bsf_alloc(filter, &mut annex_b)).unwrap();
            ff::avcodec_parameters_copy((*annex_b).par_in, (*video).codecpar);
            (*annex_b).time_base_in = (*video).time_base;
            check("filter", ff::av_bsf_init(annex_b)).unwrap();
            let siting = (spec.tags.chroma_location() == ChromaLocation::TopLeft)
                .then(|| Siting::new((*annex_b).par_out, (*video).time_base).unwrap());
            Self {
                fmt: Demuxer(fmt),
                annex_b,
                siting,
            }
        }
    }

    fn parameters(&self) -> Parameters {
        unsafe {
            let par = ff::avcodec_parameters_alloc();
            let from = match &self.siting {
                Some(siting) => siting.parameters(),
                None => (*self.annex_b).par_out,
            };
            ff::avcodec_parameters_copy(par, from);
            Parameters(par)
        }
    }

    /// Hands on every packet but the ones `skip` names, by their place in
    /// the stream.
    fn play(&self, muxer: &mut Muxer, skip: &[usize]) {
        let mut out = |packet, unit| muxer.video(packet, unit);
        unsafe {
            let mut packet = ff::av_packet_alloc();
            let mut n = 0;
            while ff::av_read_frame(self.fmt.0, packet) >= 0 {
                if (*packet).stream_index == 0 {
                    check("filter", ff::av_bsf_send_packet(self.annex_b, packet)).unwrap();
                    check("filter", ff::av_bsf_receive_packet(self.annex_b, packet)).unwrap();
                    let unit = (*self.annex_b).time_base_out;
                    if skip.contains(&n) {
                        ff::av_packet_unref(packet);
                    } else {
                        match &self.siting {
                            Some(siting) => siting.pass(packet, unit, &mut out).unwrap(),
                            None => out(packet, unit).unwrap(),
                        }
                    }
                    n += 1;
                }
                ff::av_packet_unref(packet);
            }
            ff::av_packet_free(&mut packet);
        }
    }
}

fn sound(codec: AudioCodec) -> Option<AudioSpec> {
    Some(AudioSpec {
        sample_rate: 48_000,
        channels: 2,
        codec,
    })
}

/// A second and a half of two tones for every export; its length is no whole
/// number of AAC packets.
fn mix(spec: &ExportSpec) -> Vec<f32> {
    let seconds = spec.frames as f64 / spec.rate.to_f64();
    let samples = (seconds * 48_000.0).round() as usize;
    let tone = |n: usize, hz: f64| (0.4 * (n as f64 * hz / 48_000.0 * 6.2831853).sin()) as f32;
    (0..samples).flat_map(|n| [tone(n, 440.0), tone(n, 660.0)]).collect()
}

struct Written {
    path: PathBuf,
    spec: ExportSpec,
    evidence: Evidence,
    samples: u64,
}

/// `spec`'s file at `path`, its video from the fixture without the packets in
/// `skip`, and `sound` in blocks as an export hands them over.
fn write(mut spec: ExportSpec, path: PathBuf, sound: &[f32], skip: &[usize]) -> Written {
    let stream = Stream::open(&spec);
    let mut muxer = Muxer::new(&path, &spec, stream.parameters()).unwrap();
    let (mut evidence, mut light) = (Evidence::default(), convert::FrameLight::default());
    for (n, input) in frames(&spec).iter().enumerate() {
        evidence.add(n as u64, spec.frames, input);
        let frame = input.light.unwrap_or_default();
        light.peak = light.peak.max(frame.peak);
        light.average = light.average.max(frame.average);
    }
    spec.tags = spec.tags.with_content_light(light);
    stream.play(&mut muxer, skip);
    for block in sound.chunks(2 * 1601) {
        muxer.sound(block).unwrap();
    }
    let samples = muxer.finish(spec.tags.hdr_metadata()).unwrap();
    assert_eq!(samples as usize, sound.len() / 2);
    Written {
        path,
        spec,
        evidence,
        samples,
    }
}

impl Written {
    fn examine(&self) -> Result<(VerifyReport, Vec<String>), Error> {
        let (cancel, checked) = (AtomicBool::new(false), AtomicU64::new(0));
        let evidence = self.evidence.clone();
        examine(&self.path, &self.spec, evidence, self.samples, &cancel, &checked)
    }
}

fn h264() -> ExportSpec {
    ExportSpec {
        audio: sound(AudioCodec::Aac),
        ..card::h264()
    }
}

fn hevc() -> ExportSpec {
    let format = TimecodeFormat::for_rate(Rate::FPS_29_97);
    ExportSpec {
        audio: sound(AudioCodec::Pcm24),
        timecode: Some(TimecodeSpec {
            start_frame: format.parse("00:59:59;28").unwrap(),
            format,
            reel: Some("A001 Häuser".into()),
        }),
        ..card::hevc()
    }
}

/// Left in the folder `PM_KEEP_MOVIES` names, to look at with other players.
fn keep(path: &Path) {
    if let Some(dir) = std::env::var_os("PM_KEEP_MOVIES") {
        let name = path.file_name().unwrap();
        std::fs::copy(path, Path::new(&dir).join(name)).unwrap();
    }
}

#[test]
fn an_h264_mp4_passes_the_check() {
    let dir = Scratch::new("h264");
    let spec = h264();
    let sound = mix(&spec);
    let written = write(spec, dir.0.join("h264.mp4"), &sound, &[]);
    keep(&written.path);
    let (report, problems) = written.examine().unwrap();
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!((report.codec.as_str(), report.frames), ("avc1", 75));
    assert_eq!(report.cicp, (1, 13, 1));
    assert_eq!(report.audio.unwrap().samples, written.samples);
    assert!(mp4box::Movie::read(&written.path).unwrap().index_first);
}

#[test]
fn an_hdr_hevc_mov_passes_the_check() {
    let dir = Scratch::new("hevc");
    let spec = hevc();
    let sound = mix(&spec);
    let written = write(spec, dir.0.join("hevc.mov"), &sound, &[]);
    keep(&written.path);
    let (report, problems) = written.examine().unwrap();
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!((report.codec.as_str(), report.frames), ("hvc1", 75));
    assert_eq!((report.cicp, report.depth), ((9, 16, 9), 10));
    let timecode = report.timecode.unwrap();
    assert_eq!(timecode.reel.as_deref(), Some("A001 Häuser"));
}

#[test]
fn a_file_that_is_not_the_export_fails_its_check() {
    let dir = Scratch::new("wrong");
    let fails = |written: &Written, why: &str| {
        let problems = match written.examine() {
            Ok((_, problems)) => problems,
            Err(e) => vec![e.to_string()],
        };
        assert!(!problems.is_empty(), "{why}");
        println!("{why}: {}", problems.join("; "));
    };
    let spec = h264();
    let sound = mix(&spec);
    // The last packet in decoding order is a frame nothing needs.
    let short = write(spec.clone(), dir.0.join("short.mp4"), &sound, &[74]);
    fails(&short, "a frame is missing");

    let mut whole = write(spec, dir.0.join("whole.mp4"), &sound, &[]);
    assert_eq!(whole.examine().unwrap().1, Vec::<String>::new());
    whole.samples += 2048;
    fails(&whole, "sound is missing");
    whole.samples -= 2048;
    whole.spec.tags = ColorTags::Rec709Broadcast;
    fails(&whole, "other colour tags");
    whole.spec.tags = ColorTags::Rec709QuickTime;

    // A picture that is another one.
    let mut other = Evidence::default();
    let mut inputs = frames(&whole.spec);
    inputs.reverse();
    for (n, input) in inputs.iter().enumerate() {
        other.add(n as u64, whole.spec.frames, input);
    }
    let evidence = std::mem::replace(&mut whole.evidence, other);
    fails(&whole, "other pictures");
    whole.evidence = evidence;

    // Bytes of the picture that are gone, and a file that ends early.
    let bytes = std::fs::read(&whole.path).unwrap();
    let mut broken = bytes.clone();
    let middle = bytes.len() / 2;
    broken[middle..middle + 4000].fill(0);
    std::fs::write(&whole.path, broken).unwrap();
    fails(&whole, "a hole in the file");
    std::fs::write(&whole.path, &bytes[..bytes.len() * 2 / 3]).unwrap();
    fails(&whole, "half a file");
}

#[cfg(not(feature = "lossless"))]
#[test]
fn chroma_that_sits_elsewhere_fails_the_check() {
    let dir = Scratch::new("siting");
    let spec = hevc();
    let sound = mix(&spec);
    let written = write(spec, dir.0.join("hevc.mov"), &sound, &[]);
    assert_eq!(written.examine().unwrap().1, Vec::<String>::new());
    // The same frames in a stream that says the left.
    let mut stream = Stream::open(&card::hevc());
    let elsewhere = Siting::at(
        unsafe { (*stream.annex_b).par_out },
        unsafe { (*stream.annex_b).time_base_out },
        ChromaLocation::Left,
    );
    stream.siting = Some(elsewhere.unwrap());
    let mut muxer = Muxer::new(&written.path, &written.spec, stream.parameters()).unwrap();
    stream.play(&mut muxer, &[]);
    for block in sound.chunks(2 * 1601) {
        muxer.sound(block).unwrap();
    }
    muxer.finish(written.spec.tags.hdr_metadata()).unwrap();
    let said = written.examine().err().expect("the chroma is elsewhere").to_string();
    assert!(said.contains("chroma"), "{said}");
}

#[test]
fn a_full_disk_is_said() {
    // A device that is always full.
    let spec = h264();
    let stream = Stream::open(&spec);
    let made = Muxer::new(Path::new("/dev/full"), &spec, stream.parameters())
        .and_then(|mut muxer| {
            for block in mix(&spec).chunks(2 * 1601) {
                muxer.sound(block)?;
            }
            muxer.finish(None)
        });
    assert!(matches!(made, Err(Error::DiskFull)), "{made:?}");
}

#[test]
fn what_only_a_mac_makes_is_refused_by_name() {
    let dir = Scratch::new("refused");
    let to = |spec: ExportSpec| ExportSpec {
        destination: dir.0.join("out.mov"),
        ..spec
    };
    let prores = ExportSpec {
        codec: Codec::ProRes(ProResProfile::Hq),
        container: Container::Mov,
        tags: ColorTags::Rec709QuickTime,
        ..to(card::h264())
    };
    let dolby = ExportSpec {
        tags: ColorTags::Rec2100Hlg {
            white_nits: 203,
            peak_nits: 1000,
            metadata: None,
            dolby_vision: true,
        },
        ..to(card::hevc())
    };
    let alpha = ExportSpec {
        codec: Codec::Hevc {
            bitrate_bps: 1_000_000,
            ten_bit: false,
        },
        tags: ColorTags::Rec709QuickTime,
        alpha: AlphaOutput::Premultiplied,
        ..to(card::hevc())
    };
    for spec in [prores, dolby, alpha] {
        let refused = MovieSink::new(&spec).err().expect("refused");
        assert!(matches!(refused, Error::MacOnly(_)), "{refused}");
    }
    assert_eq!(dir.names(), Vec::<String>::new());
}

/// An encoder asks for its memory first: nothing is opened for a picture that
/// would take the computer's last.
#[test]
fn an_encoder_that_would_take_the_last_memory_is_refused() {
    let of = |width, height| ExportSpec {
        width,
        height,
        ..card::hevc()
    };
    let gb = |n: u64| Some(n * 1_000_000_000);
    let refused = encoder::room(&of(7680, 4320), gb(14)).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "Not enough free memory for a video this size: it takes about 14.9 GB and 14.0 GB is free. \
         Close other apps or export it smaller"
    );
    assert!(encoder::room(&of(7680, 4320), gb(20)).is_ok());
    assert!(encoder::room(&of(3840, 2160), gb(6)).is_ok());
    assert!(encoder::room(&of(3840, 2160), gb(4)).is_err());
}

/// A number the check is told counts; anything else is as if it wasn't told.
#[test]
fn the_memory_told_counts_only_as_a_number() {
    assert_eq!(encoder::available(Some("1000000000")), Some(1_000_000_000));
    let own = encoder::available(None);
    for nonsense in ["", "lots", "-1", "12 GB"] {
        let found = encoder::available(Some(nonsense));
        assert_eq!(found.is_some(), own.is_some(), "{nonsense:?}");
    }
}

/// WebM needs no card: libvpx and libopus write it here as on the Mac.
#[test]
fn a_webm_passes_the_check() {
    let dir = Scratch::new("webm");
    let bitrate_bps = 1_000_000;
    let specs = [
        ("vp9.webm", Codec::Vp9 { bitrate_bps }, AlphaOutput::None),
        ("vp8.webm", Codec::Vp8 { bitrate_bps }, AlphaOutput::Straight),
    ];
    for (name, codec, alpha) in specs {
        let spec = ExportSpec {
            codec,
            alpha,
            container: Container::Webm,
            audio: Some(AudioSpec::default_for(Container::Webm, 48_000, 2)),
            destination: dir.0.join(name),
            ..card::h264()
        };
        let mut to = export(spec.clone()).unwrap();
        for input in &frames(&spec) {
            to.push_encoder_input(input).unwrap();
        }
        to.push_audio(&mix(&spec)).unwrap();
        let made = to.finish().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((made.report.frames, made.report.alpha), (75, alpha != AlphaOutput::None));
        keep(&dir.0.join(name));
    }
    assert_eq!(dir.names().len(), 2);
}

/// A check called off before its first encoder opens none, whatever the card.
#[test]
fn a_check_that_was_called_off_opens_no_encoder() {
    let dir = Scratch::new("called-off");
    for mut spec in [h264(), hevc()] {
        spec.destination = dir.0.join("film");
        let asked = std::cell::Cell::new(0);
        let stopped = || {
            asked.set(asked.get() + 1);
            true
        };
        assert!(matches!(crate::OutputSink::check(&spec, &stopped), Err(Error::Cancelled)));
        assert_eq!(asked.get(), 1, "it went on after the first question");
        assert_eq!(dir.names(), [""; 0]);
    }
}

/// A machine with only a processor still has H.264. Test every encoder that
/// opens here, including the ones behind the preferred one.
#[cfg(not(feature = "lossless"))]
#[test]
fn every_movie_encoder_passes_the_same_check() {
    use encoder::Backend::*;
    pm_media::ff::init();
    let dir = Scratch::new("made");
    let web = Codec::H264 { bitrate_bps: 200_000, web: true };
    let eight = Codec::Hevc { bitrate_bps: 200_000, ten_bit: false };
    for (name, spec) in [
        ("h264.mp4", h264()),
        ("page.mp4", ExportSpec { codec: web, ..h264() }),
        ("hevc8.mp4", ExportSpec { codec: eight, ..h264() }),
        ("hevc.mov", hevc()),
    ] {
        let spec = ExportSpec { destination: dir.0.join(name), ..spec };
        let inputs = frames(&spec);
        let h264 = matches!(spec.codec, Codec::H264 { .. });
        let mut first = None;
        for backend in [Nvenc, Vulkan(0), OpenH264] {
            if backend == OpenH264 && !h264 {
                continue;
            }
            if backend.hardware()
                && let Err(e) = Encoder::check_speed(&spec, backend, encoder::Preset::P6)
            {
                println!("{backend:?} {name}: trial: {e}");
                continue;
            }
            let encoder = match Encoder::open(&spec, backend) {
                Ok(encoder) => encoder,
                Err(e) => {
                    println!("{backend:?} {name}: {e}");
                    continue;
                }
            };
            let hardware = encoder.hardware();
            first.get_or_insert(hardware);
            let sink = MovieSink::with_encoder(&spec, encoder).unwrap();
            let mut to = Pipeline::new(spec.clone(), sink).unwrap();
            for input in &inputs {
                to.push_encoder_input(input).unwrap();
            }
            to.push_audio(&mix(&spec)).unwrap();
            let made = to.finish().unwrap_or_else(|e| panic!("{backend:?} {name}: {e}"));
            assert_eq!((made.report.frames, made.report.hardware_encoder), (75, Some(hardware)));
            println!("{backend:?} {name}: {} bytes, {}", made.report.bytes, made.report.codec);
            keep(&spec.destination);
        }
        match (first, Encoder::new(&spec, None, &|| false)) {
            (Some(hardware), Ok(encoder)) => assert_eq!(encoder.hardware(), hardware),
            (None, Err(Error::NeedsOpenH264)) if h264 => (),
            (None, Err(Error::Card(_))) if !h264 => (),
            _ => panic!("unexpected automatic encoder for {name}"),
        }
    }
}

#[cfg(not(feature = "lossless"))]
#[test]
#[ignore = "needs Cisco’s OpenH264 library loaded in the test process"]
fn software_movie_at_sixty_frames_per_second() {
    use encoder::Backend::OpenH264;
    pm_media::ff::init();
    let dir = Scratch::new("size");
    let spec = ExportSpec {
        rate: Rate::FPS_60,
        destination: dir.0.join("film.mp4"),
        ..card::h264()
    };
    let input = frames(&spec).remove(0);
    let spec = ExportSpec { frames: 3600, ..spec };
    let sink = MovieSink::with_encoder(&spec, Encoder::open(&spec, OpenH264).unwrap()).unwrap();
    let mut to = Pipeline::new(spec.clone(), sink).unwrap();
    for _ in 0..spec.frames {
        to.push_encoder_input(&input).unwrap();
    }
    let made = to.finish().unwrap();
    assert_eq!((made.report.frames, made.report.hardware_encoder), (3600, Some(false)));
}

#[cfg(not(feature = "lossless"))]
#[test]
#[ignore = "needs Cisco’s OpenH264 library loaded in the test process"]
fn software_uhd_at_sixty_frames_per_second() {
    use crate::convert::{Plane, PlaneData};
    pm_media::ff::init();
    let dir = Scratch::new("uhd");
    let spec = ExportSpec {
        width: 3840,
        height: 2160,
        frames: 60,
        rate: Rate::FPS_60,
        codec: Codec::H264 { bitrate_bps: 40_000_000, web: false },
        destination: dir.0.join("movie.mp4"),
        ..card::h264()
    };
    let input = EncoderInput {
        format: spec.input_format(),
        width: spec.width,
        height: spec.height,
        planes: [2160, 1080]
            .into_iter()
            .map(|rows| Plane { data: PlaneData::U8(vec![128; rows * 3840]), row_samples: 3840, rows })
            .collect(),
        light: None,
    };
    let encoder = Encoder::open(&spec, encoder::Backend::OpenH264).unwrap();
    let sink = MovieSink::with_encoder(&spec, encoder).unwrap();
    let mut to = Pipeline::new(spec.clone(), sink).unwrap();
    for _ in 0..spec.frames {
        to.push_encoder_input(&input).unwrap();
    }
    let made = to.finish().unwrap();
    assert_eq!((made.report.frames, made.report.hardware_encoder), (60, Some(false)));
}

#[cfg(not(feature = "lossless"))]
#[test]
fn a_recording_asks_only_its_own_provider_and_only_on_the_processor() {
    let dir = Scratch::new("recording");
    let spec = ExportSpec { destination: dir.0.join("film.mp4"), ..card::h264() };
    for name in ["first", "second"] {
        let result = MovieSink::with_openh264(&spec, move || Err(Error::OpenH264(name.into())));
        match result {
            Ok(sink) => assert!(sink.hardware_encoder()),
            Err(Error::OpenH264(message)) => assert_eq!(message, name),
            Err(other) => panic!("{other}"),
        }
    }
    assert!(dir.names().is_empty());
}

#[cfg(not(feature = "lossless"))]
#[test]
fn odd_and_oversize_pictures_are_refused_before_download() {
    use encoder::Backend::OpenH264;
    let spec = card::h264();
    let odd = ExportSpec { width: 1919, ..spec.clone() };
    assert!(matches!(MovieSink::new(&odd), Err(Error::InvalidSpec(_))));
    // OpenH264 accepts at most 36,864 macroblocks. No GPU is opened here.
    let large = ExportSpec { width: 4096, height: 2306, ..spec.clone() };
    assert!(Encoder::open(&large, OpenH264).is_err());
}

/// An opened driver can still fail on its first picture. Preserve audio
/// supplied before it, and write the new encoder's header and frame zero.
#[cfg(not(feature = "lossless"))]
#[test]
#[ignore = "needs Cisco’s OpenH264 library loaded in the test process"]
fn the_first_picture_can_change_encoders() {
    pm_media::ff::init();
    let dir = Scratch::new("retry");
    let spec = ExportSpec { destination: dir.0.join("film.mp4"), ..h264() };
    let mut sink = MovieSink::new(&spec).unwrap();
    if !sink.encoder.hardware() {
        return;
    }
    sink.encoder.finish(|_, _| Ok(())).unwrap();
    let mut to = Pipeline::new(spec.clone(), sink).unwrap();
    to.push_audio(&mix(&spec)).unwrap();
    for input in &frames(&spec) {
        to.push_encoder_input(input).unwrap();
    }
    let made = to.finish().unwrap();
    assert_eq!(made.report.frames, spec.frames);
    assert_eq!(dir.names(), ["film.mp4"]);
}

#[cfg(not(feature = "lossless"))]
#[test]
#[ignore = "needs Cisco’s OpenH264 library loaded in the test process"]
fn a_cancel_or_a_stopped_encoder_leaves_the_previous_movie_alone() {
    use crate::pipeline::Sink;
    pm_media::ff::init();
    let dir = Scratch::new("stop");
    let spec = ExportSpec { destination: dir.0.join("film.mp4"), ..card::h264() };
    std::fs::write(&spec.destination, b"previous").unwrap();
    let input = frames(&spec).remove(0);
    for cancel in [true, false] {
        let encoder = Encoder::open(&spec, encoder::Backend::OpenH264).unwrap();
        let mut sink = MovieSink::with_encoder(&spec, encoder).unwrap();
        sink.video(0, &input).unwrap();
        if cancel {
            Pipeline::new(spec.clone(), sink).unwrap().cancel();
        } else {
            // Sending a frame after draining a real codec returns EOF.
            sink.encoder.finish(|_, _| Ok(())).unwrap();
            assert!(matches!(sink.video(1, &input), Err(Error::VideoStopped)));
            drop(sink);
        }
        assert_eq!(dir.names(), ["film.mp4"]);
        assert_eq!(std::fs::read(&spec.destination).unwrap(), b"previous");
    }
}

#[cfg(feature = "lossless")]
#[test]
fn a_lossless_movie_holds_the_very_frames() {
    let dir = Scratch::new("lossless");
    for (spec, name) in [(h264(), "a.mp4"), (hevc(), "a.mov")] {
        let spec = ExportSpec {
            destination: dir.0.join(name),
            ..spec
        };
        let _ = Encoder::new(&spec, None, &|| false).unwrap();
        let mut export = export(spec.clone()).unwrap();
        let given = frames(&spec);
        for input in &given {
            export.push_encoder_input(input).unwrap();
        }
        export.push_audio(&mix(&spec)).unwrap();
        let made = export.finish().unwrap();
        let worst = made.report.pixels.iter().map(|p| p.error_cv).fold(0.0, f64::max);
        assert_eq!((made.report.frames, worst), (75, 0.0));
    }
    assert_eq!(dir.names().len(), 2);
}

#[cfg(not(feature = "lossless"))]
#[test]
#[ignore = "needs a working hardware encoder or Cisco’s OpenH264 loaded"]
fn automatic_hd_encode_checks_the_selected_device() {
    automatic_encode(1920, 1080, None);
}

#[cfg(not(feature = "lossless"))]
#[test]
#[ignore = "needs NVENC with 4K HEVC Main 10 and H.264"]
fn automatic_uhd_encode_keeps_nvenc() {
    automatic_encode(3840, 2160, Some(encoder::Backend::Nvenc));
}

#[cfg(not(feature = "lossless"))]
fn automatic_encode(width: usize, height: usize, expected: Option<encoder::Backend>) {
    use crate::convert::{Plane, PlaneData};
    pm_media::ff::init();
    let bitrate_bps = 16_000_000;
    for codec in [
        Codec::H264 { bitrate_bps, web: false },
        Codec::Hevc { bitrate_bps, ten_bit: true },
    ] {
        let dir = Scratch::new(&format!("hd-{height}"));
        let spec = ExportSpec {
            width: width as u32,
            height: height as u32,
            frames: 12,
            rate: Rate::FPS_30,
            codec,
            destination: dir.0.join("film.mp4"),
            ..card::h264()
        };
        let input = EncoderInput {
            format: spec.input_format(),
            width: spec.width,
            height: spec.height,
            planes: [height, height / 2]
                .into_iter()
                .map(|rows| Plane {
                    data: if codec.depth() == 10 {
                        PlaneData::U16(vec![512 << 6; rows * width])
                    } else {
                        PlaneData::U8(vec![128; rows * width])
                    },
                    row_samples: width,
                    rows,
                })
                .collect(),
            light: None,
        };
        let sink = match MovieSink::new(&spec) {
            Err(Error::Card(reason)) if expected.is_none() && matches!(codec, Codec::Hevc { .. }) => {
                println!("{height}p30 HEVC: {reason:?}");
                assert!(dir.names().is_empty());
                continue;
            }
            result => result.unwrap(),
        };
        let backend = sink.encoder.backend();
        println!("{height}p30 {codec:?}: {backend:?}");
        if let Some(expected) = expected {
            assert_eq!(backend, expected);
        }
        let mut to = Pipeline::new(spec.clone(), sink).unwrap();
        for _ in 0..spec.frames {
            to.push_encoder_input(&input).unwrap();
        }
        let made = to.finish().unwrap();
        assert_eq!(made.report.frames, spec.frames);
        assert_eq!(made.report.hardware_encoder, Some(backend.hardware()));
        assert_eq!(dir.names(), ["film.mp4"]);
    }
}
