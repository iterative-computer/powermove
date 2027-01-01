//! FFmpeg through Powermove's LGPL build (`PM_FFMPEG_DIR`): demuxing and
//! probing (`Input`), packet reads for containers without file offsets, and
//! software decoding into Metal-shareable pool memory (`decoder`).

pub mod alpha;
pub mod decoder;
pub(crate) mod hevc_item;
mod sps;

use crate::error::{MediaError, Result};
use crate::sys::ffmpeg as ff;
use pm_time::Rational;
use std::ffi::{CStr, CString, c_int};
use std::path::Path;
use std::ptr;
use std::sync::{Once, OnceLock};

pub fn err_str(e: c_int) -> String {
    let mut buf = [0 as std::ffi::c_char; 256];
    unsafe {
        ff::av_strerror(e, buf.as_mut_ptr(), buf.len());
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

pub(crate) fn check(e: c_int, what: &str) -> Result<c_int> {
    if e < 0 {
        Err(MediaError::Ffmpeg {
            what: what.into(),
            code: e,
            message: err_str(e),
        })
    } else {
        Ok(e)
    }
}

/// FFmpeg logs recoverable stream damage to stderr (for example `mmco:
/// unref short failure` when decoding starts at an open-GOP H.264 I picture,
/// which is expected). The engine detects damage from frame flags and
/// reports it through its own channels, so FFmpeg logs only fatal errors
/// unless `PM_FFMPEG_LOG` names another level (`error`, `warning`, `info`,
/// `debug`).
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let level = match std::env::var("PM_FFMPEG_LOG").as_deref() {
            Ok("quiet") => ff::AV_LOG_QUIET,
            Ok("error") => ff::AV_LOG_ERROR as i32,
            Ok("warning") => ff::AV_LOG_WARNING as i32,
            Ok("info") => ff::AV_LOG_INFO as i32,
            Ok("debug") => ff::AV_LOG_DEBUG as i32,
            _ => ff::AV_LOG_FATAL as i32,
        };
        unsafe { ff::av_log_set_level(level as c_int) }
    });
}

pub(crate) unsafe fn cstr(p: *const std::ffi::c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
    }
}

type Formats = Box<dyn Fn(&Path) -> Option<String> + Send + Sync>;
static FORMATS: OnceLock<Formats> = OnceLock::new();

/// From here on each file is opened as the format (FFmpeg's name) `of` it
/// says, whatever the file looks like, and not at all where it says none. For
/// a process that opens strangers' files. Once only.
pub fn open_only_as(of: Formats) {
    assert!(FORMATS.set(of).is_ok(), "the formats were set before");
}

/// The format `path` has to be opened as, null for whichever it looks like.
fn format_of(path: &Path) -> Result<*const ff::AVInputFormat> {
    let Some(of) = FORMATS.get() else { return Ok(ptr::null()) };
    // One format has many names, for one demuxer.
    let name = of(path).and_then(|names| CString::new(names.split(',').next()?).ok());
    // SAFETY: a string that ends with a NUL.
    let found = name.map_or(ptr::null(), |name| unsafe { ff::av_find_input_format(name.as_ptr()) });
    if found.is_null() {
        return Err(MediaError::unsupported("a file of no format this may open"));
    }
    Ok(found)
}

/// An open input.
pub struct Input {
    pub(crate) fmt: *mut ff::AVFormatContext,
}

// The context is used from one thread at a time.
unsafe impl Send for Input {}

impl Input {
    /// Opens and probes a file (`avformat_find_stream_info`).
    pub fn open(path: &Path) -> Result<Input> {
        let inp = Self::open_raw(path)?;
        // MP4/MOV H.264 whose SPS says everything the probe needs: the
        // probe parses headers only (`sps`), instead of decoding a picture.
        let headers: Vec<Option<sps::SpsFacts>> = (0..inp.streams())
            .map(|i| {
                (inp.format_name().starts_with("mov,") && inp.codec_id(i) == ff::AV_CODEC_ID_H264)
                    .then(|| sps::from_avcc(&inp.extradata(i)))
                    .flatten()
                    .filter(|f| pix_fmt_of(f).is_some())
            })
            .collect();
        unsafe {
            let mut options: Vec<*mut ff::AVDictionary> = vec![ptr::null_mut(); headers.len()];
            for (o, h) in options.iter_mut().zip(&headers) {
                // FFmpeg's own default for the probe's decoders.
                ff::av_dict_set(o, c"threads".as_ptr(), c"1".as_ptr(), 0);
                if h.is_some() {
                    ff::av_dict_set(o, c"skip_frame".as_ptr(), c"all".as_ptr(), 0);
                }
            }
            let r = ff::avformat_find_stream_info(inp.fmt, options.as_mut_ptr());
            for o in &mut options {
                ff::av_dict_free(o);
            }
            check(r, "stream info")?;
            for (i, h) in headers.iter().enumerate() {
                let Some(h) = h else { continue };
                let par = inp.par(i);
                let name = std::ffi::CString::new(pix_fmt_of(h).expect("filtered")).unwrap();
                (*par).format = ff::av_get_pix_fmt(name.as_ptr()) as _;
                (*par).color_range = match h.full_range {
                    Some(true) => ff::AVCOL_RANGE_JPEG,
                    Some(false) => ff::AVCOL_RANGE_MPEG,
                    None => ff::AVCOL_RANGE_UNSPECIFIED,
                };
                let [p, t, m] = h.colour.unwrap_or([2, 2, 2]);
                (*par).color_primaries = p as _;
                (*par).color_trc = t as _;
                (*par).color_space = m as _;
                (*par).chroma_location = h.chroma_location.map_or(0, |l| l + 1) as _;
                (*par).sample_aspect_ratio = ff::AVRational {
                    num: h.sample_aspect.0,
                    den: h.sample_aspect.1,
                };
                (*par).field_order = ff::AV_FIELD_PROGRESSIVE;
                (*par).width = h.width;
                (*par).height = h.height;
            }
        }
        Ok(inp)
    }

    /// Opens without probing stream info (packet reads only).
    ///
    /// FFmpeg is given `file:<path>`, which it opens as that file whatever
    /// the path spells: no path selects a network or other protocol.
    pub fn open_raw(path: &Path) -> Result<Input> {
        crate::elsewhere::here()?;
        init();
        let format = format_of(path)?;
        let path = path
            .to_str()
            .ok_or_else(|| MediaError::invalid("path is not UTF-8"))?;
        let c = CString::new(format!("file:{path}"))
            .map_err(|_| MediaError::invalid("path contains NUL"))?;
        let mut fmt: *mut ff::AVFormatContext = ptr::null_mut();
        unsafe {
            check(
                ff::avformat_open_input(&mut fmt, c.as_ptr(), format, ptr::null_mut()),
                "open",
            )?;
        }
        Ok(Input { fmt })
    }

    pub fn format_name(&self) -> String {
        unsafe { cstr((*(*self.fmt).iformat).name).unwrap_or_default() }
    }

    pub fn streams(&self) -> usize {
        unsafe { (*self.fmt).nb_streams as usize }
    }

    pub(crate) fn st(&self, i: usize) -> *mut ff::AVStream {
        assert!(i < self.streams(), "stream {i} out of range");
        unsafe { *(*self.fmt).streams.add(i) }
    }

    pub(crate) fn par(&self, i: usize) -> *mut ff::AVCodecParameters {
        unsafe { (*self.st(i)).codecpar }
    }

    pub fn media_type(&self, i: usize) -> ff::AVMediaType {
        unsafe { (*self.par(i)).codec_type }
    }

    pub fn codec_id(&self, i: usize) -> ff::AVCodecID {
        unsafe { (*self.par(i)).codec_id }
    }

    /// Whether this FFmpeg build has a decoder for stream `i`'s codec.
    pub fn decodable(&self, i: usize) -> bool {
        unsafe { !ff::avcodec_find_decoder(self.codec_id(i)).is_null() }
    }

    pub fn codec_name(&self, i: usize) -> String {
        unsafe { cstr(ff::avcodec_get_name(self.codec_id(i))).unwrap_or_default() }
    }

    /// The container's id for the stream (MP4 track_ID, Matroska
    /// TrackNumber, MXF track id), as FFmpeg reports it.
    pub fn stream_id(&self, i: usize) -> u64 {
        unsafe { (*self.st(i)).id as u32 as u64 }
    }

    pub fn timebase(&self, i: usize) -> Result<Rational> {
        let tb = unsafe { (*self.st(i)).time_base };
        Ok(Rational::new(tb.num as i64, tb.den as i64)?)
    }

    pub fn codec_is_intra_only(&self, i: usize) -> bool {
        unsafe {
            let d = ff::avcodec_descriptor_get(self.codec_id(i));
            !d.is_null() && (*d).props & ff::AV_CODEC_PROP_INTRA_ONLY as c_int != 0
        }
    }

    /// The codec may reorder frames (B frames): composition times differ
    /// from decode order.
    pub fn codec_reorders(&self, i: usize) -> bool {
        unsafe {
            let d = ff::avcodec_descriptor_get(self.codec_id(i));
            d.is_null() || (*d).props & ff::AV_CODEC_PROP_REORDER as c_int != 0
        }
    }

    /// The best video stream (FFmpeg's choice, skipping attached pictures).
    pub fn best_video(&self) -> Option<usize> {
        let s = unsafe {
            ff::av_find_best_stream(self.fmt, ff::AVMEDIA_TYPE_VIDEO, -1, -1, ptr::null_mut(), 0)
        };
        (s >= 0).then_some(s as usize)
    }

    /// The best video stream that is a picture to play, not cover art.
    pub fn picture(&self) -> Option<usize> {
        self.best_video().filter(|&v| unsafe {
            (*self.st(v)).disposition & ff::AV_DISPOSITION_ATTACHED_PIC as i32 == 0
        })
    }

    /// FFmpeg's best audio stream among those it can decode (an iPhone
    /// clip's stereo track, never its spatial APAC one), else among all.
    pub fn best_audio(&self) -> Option<usize> {
        let mut decoder: *const ff::AVCodec = ptr::null();
        let s = unsafe {
            ff::av_find_best_stream(self.fmt, ff::AVMEDIA_TYPE_AUDIO, -1, -1, &mut decoder, 0)
        };
        let s = if s >= 0 {
            s
        } else {
            unsafe {
                ff::av_find_best_stream(self.fmt, ff::AVMEDIA_TYPE_AUDIO, -1, -1, ptr::null_mut(), 0)
            }
        };
        (s >= 0).then_some(s as usize)
    }

    /// How many video streams precede `i`, when `i` is a video stream.
    pub fn video_ordinal(&self, i: usize) -> Option<usize> {
        (self.media_type(i) == ff::AVMEDIA_TYPE_VIDEO).then(|| {
            (0..i)
                .filter(|&k| self.media_type(k) == ff::AVMEDIA_TYPE_VIDEO)
                .count()
        })
    }

    /// Stream metadata value.
    pub fn stream_metadata(&self, i: usize, key: &str) -> Option<String> {
        let k = CString::new(key).ok()?;
        unsafe {
            let e = ff::av_dict_get((*self.st(i)).metadata, k.as_ptr(), ptr::null(), 0);
            if e.is_null() { None } else { cstr((*e).value) }
        }
    }

    /// Every metadata entry of the container and of stream `i`.
    pub fn all_metadata(&self, stream: Option<usize>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        unsafe {
            let dict = match stream {
                Some(i) => (*self.st(i)).metadata,
                None => (*self.fmt).metadata,
            };
            let mut e: *const ff::AVDictionaryEntry = ptr::null();
            loop {
                e = ff::av_dict_iterate(dict, e);
                if e.is_null() {
                    break;
                }
                out.push((
                    cstr((*e).key).unwrap_or_default(),
                    cstr((*e).value).unwrap_or_default(),
                ));
            }
        }
        out
    }

    pub fn extradata(&self, i: usize) -> Vec<u8> {
        unsafe {
            let par = self.par(i);
            if (*par).extradata.is_null() || (*par).extradata_size <= 0 {
                vec![]
            } else {
                std::slice::from_raw_parts((*par).extradata, (*par).extradata_size as usize)
                    .to_vec()
            }
        }
    }

    /// Byte position and size of the stream's first packet.
    pub fn first_packet(&self, i: usize) -> Result<(i64, usize)> {
        self.with_first_packet(i, |p| unsafe { ((*p).pos, (*p).size as usize) })
    }

    /// Duration of the stream's first packet, in the stream timebase.
    pub fn packet_duration(&self, i: usize) -> Option<i64> {
        self.with_first_packet(i, |p| unsafe { (*p).duration })
            .ok()
            .filter(|&d| d > 0)
    }

    /// Where each of `streams` ends, in its own timebase: the latest
    /// `pts + duration` of its packets (`None`: no packet of it). Reads from
    /// the last few seconds of the file, then from further back, until every
    /// stream has shown a packet after the read position or the read began at
    /// the start: a stream's last packet is then the last one read. For
    /// containers that state no length per stream (Matroska).
    pub(crate) fn stream_ends(&self, streams: &[usize]) -> Result<Vec<Option<i64>>> {
        let (start, end) = unsafe { ((*self.fmt).start_time, (*self.fmt).duration) };
        let start = if start == ff::AV_NOPTS_VALUE {
            0
        } else {
            start
        };
        let mut back = 2 * ff::AV_TIME_BASE as i64;
        loop {
            let late = end != ff::AV_NOPTS_VALUE && end > back;
            let ends = self.read_ends(streams, start + if late { end - back } else { 0 })?;
            if !late || ends.iter().all(Option::is_some) {
                return Ok(ends);
            }
            back = back.saturating_mul(4);
        }
    }

    /// The latest packet end of each of `streams` read from `from`
    /// (microseconds) to the end of the file.
    fn read_ends(&self, streams: &[usize], from: i64) -> Result<Vec<Option<i64>>> {
        let mut ends = vec![None; streams.len()];
        unsafe {
            check(
                ff::av_seek_frame(self.fmt, -1, from, ff::AVSEEK_FLAG_BACKWARD as c_int),
                "seek for stream ends",
            )?;
            let mut pkt = ff::av_packet_alloc();
            let result = loop {
                let r = ff::av_read_frame(self.fmt, pkt);
                if r == ff::AVERROR_EOF {
                    break Ok(());
                }
                if r < 0 {
                    break Err(MediaError::Ffmpeg {
                        what: "read for stream ends".into(),
                        code: r,
                        message: err_str(r),
                    });
                }
                let at = streams
                    .iter()
                    .position(|&s| s == (*pkt).stream_index as usize);
                let time = if (*pkt).pts != ff::AV_NOPTS_VALUE {
                    (*pkt).pts
                } else {
                    (*pkt).dts
                };
                if let Some(at) = at
                    && time != ff::AV_NOPTS_VALUE
                {
                    let packet_end = time + (*pkt).duration.max(0);
                    ends[at] = Some(ends[at].map_or(packet_end, |e: i64| e.max(packet_end)));
                }
                ff::av_packet_unref(pkt);
            };
            ff::av_packet_free(&mut pkt);
            result?;
        }
        Ok(ends)
    }

    fn with_first_packet<R>(
        &self,
        i: usize,
        f: impl FnOnce(*const ff::AVPacket) -> R,
    ) -> Result<R> {
        unsafe {
            check(
                ff::av_seek_frame(self.fmt, -1, 0, ff::AVSEEK_FLAG_BYTE as c_int),
                "seek to start",
            )?;
        }
        self.with_next_packet(i, f)
    }

    /// A single still is one complete packet. Read it from the freshly
    /// probed stream even when the demuxer has no byte positions (image2).
    pub(crate) fn image_packet(&self, stream: usize) -> Result<Packet> {
        self.with_next_packet(stream, |p| unsafe {
            let p = &*p;
            if p.data.is_null() || p.size <= 0 {
                return Err(MediaError::invalid("empty image packet"));
            }
            Ok(Packet {
                data: std::slice::from_raw_parts(p.data, p.size as usize).to_vec(),
                pts: if p.pts == ff::AV_NOPTS_VALUE { 0 } else { p.pts },
                dts: (p.dts != ff::AV_NOPTS_VALUE).then_some(p.dts),
                duration: p.duration,
                key: true,
                additional: None,
            })
        })?
    }

    fn with_next_packet<R>(
        &self,
        i: usize,
        f: impl FnOnce(*const ff::AVPacket) -> R,
    ) -> Result<R> {
        unsafe {
            let mut pkt = ff::av_packet_alloc();
            if pkt.is_null() {
                return Err(MediaError::decode("could not allocate packet"));
            }
            let result = loop {
                let r = ff::av_read_frame(self.fmt, pkt);
                if r < 0 {
                    break Err(MediaError::invalid(format!(
                        "no packet for stream {i}: {}",
                        err_str(r)
                    )));
                }
                if (*pkt).stream_index as usize == i {
                    break Ok(f(pkt));
                }
                ff::av_packet_unref(pkt);
            };
            ff::av_packet_free(&mut pkt);
            result
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe { ff::avformat_close_input(&mut self.fmt) }
    }
}

/// Codec facts from FFmpeg's probe of one stream.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodecInfo {
    pub codec: String,
    #[serde(skip)]
    pub codec_id: ff::AVCodecID,
    /// Codec tag (MOV/AVI four-character code) when the container has one.
    pub codec_tag: Option<String>,
    pub profile: i32,
    pub profile_name: Option<String>,
    pub width: i32,
    pub height: i32,
    pub pix_fmt: String,
    pub bit_depth: u8,
    pub log2_chroma_w: u8,
    pub log2_chroma_h: u8,
    /// The pixel format has an alpha component.
    pub pix_fmt_alpha: bool,
    pub full_range: bool,
    /// Matroska `alpha_mode` (VP8/VP9 alpha in BlockAdditions).
    pub alpha_mode: bool,
    #[serde(skip)]
    pub color_primaries: ff::AVColorPrimaries,
    #[serde(skip)]
    pub color_trc: ff::AVColorTransferCharacteristic,
    #[serde(skip)]
    pub color_space: ff::AVColorSpace,
    #[serde(skip)]
    pub color_range: ff::AVColorRange,
    #[serde(skip)]
    pub chroma_location: ff::AVChromaLocation,
    #[serde(skip)]
    pub field_order: ff::AVFieldOrder,
    /// Sample aspect ratio (0/1 when unknown).
    pub sample_aspect: (i32, i32),
}

impl CodecInfo {
    /// The samples are R′G′B′ (or palette or XYZ colour), not Y′CbCr: the
    /// file has no matrix or range of its own to read them with.
    pub fn is_rgb(&self) -> bool {
        // H.273 matrix code 0: identity (GBR).
        self.color_space == 0 || rgb_pixel_format(&self.pix_fmt) || self.pix_fmt.starts_with("xyz")
    }
}

/// Whether FFmpeg's pixel format `name` holds R′G′B′ samples (packed or
/// planar, any component order, with or without alpha or padding) or
/// palette entries: samples with no Y′CbCr matrix or range.
pub fn rgb_pixel_format(name: &str) -> bool {
    name.contains("rgb") || name.contains("bgr") || name.starts_with("gbr") || name == "pal8"
}

impl Input {
    pub fn codec_info(&self, i: usize) -> CodecInfo {
        unsafe {
            let par = self.par(i);
            let fmt = (*par).format;
            let desc = if (*par).codec_type == ff::AVMEDIA_TYPE_VIDEO {
                ff::av_pix_fmt_desc_get(fmt)
            } else {
                ptr::null()
            };
            let (depth, cw, ch, name, alpha) = if desc.is_null() {
                (8, 1, 1, "none".to_string(), false)
            } else {
                (
                    (*desc).comp[0].depth as u8,
                    (*desc).log2_chroma_w,
                    (*desc).log2_chroma_h,
                    cstr((*desc).name).unwrap_or_default(),
                    (*desc).flags as u32 & ff::AV_PIX_FMT_FLAG_ALPHA != 0,
                )
            };
            let range = (*par).color_range;
            let tag = (*par).codec_tag;
            let profile_name = cstr(ff::avcodec_profile_name((*par).codec_id, (*par).profile));
            CodecInfo {
                codec: self.codec_name(i),
                codec_id: (*par).codec_id,
                codec_tag: (tag != 0).then(|| {
                    let b = tag.to_le_bytes();
                    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
                        String::from_utf8_lossy(&b).into_owned()
                    } else {
                        format!("0x{tag:08x}")
                    }
                }),
                profile: (*par).profile,
                profile_name,
                width: (*par).width,
                height: (*par).height,
                // yuvj formats are full range whatever the tag (section 9).
                full_range: range == ff::AVCOL_RANGE_JPEG || name.starts_with("yuvj"),
                pix_fmt: name,
                bit_depth: depth,
                log2_chroma_w: cw,
                log2_chroma_h: ch,
                pix_fmt_alpha: alpha,
                alpha_mode: self.stream_metadata(i, "alpha_mode").as_deref() == Some("1"),
                color_primaries: (*par).color_primaries,
                color_trc: (*par).color_trc,
                color_space: (*par).color_space,
                color_range: range,
                chroma_location: (*par).chroma_location,
                field_order: (*par).field_order,
                sample_aspect: (
                    (*par).sample_aspect_ratio.num,
                    (*par).sample_aspect_ratio.den,
                ),
            }
        }
    }
}

/// The pixel format FFmpeg's H.264 decoder picks for an SPS: `yuvj` for
/// full-range 8-bit, `gbrp` for RGB 4:4:4. None for monochrome, which the
/// decoder's own probe decides.
fn pix_fmt_of(f: &sps::SpsFacts) -> Option<String> {
    let rgb = f.chroma_format == 3 && f.colour.is_some_and(|c| c[2] == 0);
    let base = match f.chroma_format {
        1 => "yuv420p",
        2 => "yuv422p",
        3 if rgb => "gbrp",
        3 => "yuv444p",
        _ => return None,
    };
    Some(match f.bit_depth {
        8 if f.full_range == Some(true) && !rgb => base.replacen("yuv", "yuvj", 1),
        8 => base.to_string(),
        d => format!("{base}{d}le"),
    })
}

/// A compressed sample ready for a decoder.
#[derive(Clone, Debug, Default)]
pub struct Packet {
    pub data: Vec<u8>,
    /// Matroska BlockAdditional id 1 (VP8/VP9 alpha).
    pub additional: Option<Vec<u8>>,
    /// Composition timestamp (media timebase).
    pub pts: i64,
    pub dts: Option<i64>,
    pub duration: i64,
    pub key: bool,
}

/// One demuxed packet's facts (demux scans and cross-checks).
#[derive(Clone, Debug)]
pub struct DemuxPacket {
    pub pts: Option<i64>,
    pub dts: Option<i64>,
    pub duration: i64,
    pub key: bool,
    pub discard: bool,
    pub pos: i64,
    pub size: usize,
    /// First VCL NAL type of an Annex B H.264 or HEVC packet.
    pub nal_type: Option<u8>,
}

/// Reads every packet of stream `i` (payloads are read by the demuxer but
/// nothing is decoded).
pub fn demux_scan(path: &Path, i: usize) -> Result<(Vec<DemuxPacket>, Rational, ff::AVCodecID)> {
    let inp = Input::open(path)?;
    let nal = crate::index::scan::nal_codec(inp.codec_id(i));
    let mut out = Vec::new();
    unsafe {
        let mut pkt = ff::av_packet_alloc();
        let result = loop {
            let r = ff::av_read_frame(inp.fmt, pkt);
            if r == ff::AVERROR_EOF {
                break Ok(());
            }
            if r < 0 {
                break Err(MediaError::Ffmpeg {
                    what: "read".into(),
                    code: r,
                    message: err_str(r),
                });
            }
            if (*pkt).stream_index as usize == i {
                let data = if (*pkt).data.is_null() {
                    &[][..]
                } else {
                    std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize)
                };
                out.push(DemuxPacket {
                    pts: ((*pkt).pts != ff::AV_NOPTS_VALUE).then_some((*pkt).pts),
                    dts: ((*pkt).dts != ff::AV_NOPTS_VALUE).then_some((*pkt).dts),
                    duration: (*pkt).duration,
                    key: (*pkt).flags & ff::AV_PKT_FLAG_KEY as c_int != 0,
                    discard: (*pkt).flags & ff::AV_PKT_FLAG_DISCARD as c_int != 0,
                    pos: (*pkt).pos,
                    size: (*pkt).size as usize,
                    nal_type: nal.and_then(|c| {
                        (data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1]))
                            .then(|| c.first_vcl(crate::bitstream::annexb_nals(data)))
                            .flatten()
                    }),
                });
            }
            ff::av_packet_unref(pkt);
        };
        ff::av_packet_free(&mut pkt);
        result?;
    }
    Ok((out, inp.timebase(i)?, inp.codec_id(i)))
}

/// Presentation order of stream `i` for containers that carry no
/// presentation timestamps on a codec that reorders (AVI and elementary
/// streams with B frames): one pass through FFmpeg's decoder with
/// reconstruction skipped (no IDCT, no loop filter), each packet tagged with
/// its decode-order ordinal. Returns the ordinals in output order; packets
/// the decoder never outputs (undecodable leading pictures) are absent.
pub fn decode_order(path: &Path, i: usize, threads: i32) -> Result<Vec<usize>> {
    let inp = Input::open(path)?;
    unsafe {
        let par = inp.par(i);
        let codec = ff::avcodec_find_decoder((*par).codec_id);
        if codec.is_null() {
            return Err(MediaError::unsupported(format!(
                "no FFmpeg decoder for {}",
                inp.codec_name(i)
            )));
        }
        let mut ctx = ff::avcodec_alloc_context3(codec);
        if ctx.is_null() {
            return Err(MediaError::OutOfMemory(0));
        }
        let mut pkt = ff::av_packet_alloc();
        let mut frame = ff::av_frame_alloc();
        let result = (|| {
            check(
                ff::avcodec_parameters_to_context(ctx, par),
                "codec parameters",
            )?;
            (*ctx).thread_count = threads;
            (*ctx).skip_idct = ff::AVDISCARD_ALL;
            (*ctx).skip_loop_filter = ff::AVDISCARD_ALL;
            check(
                ff::avcodec_open2(ctx, codec, ptr::null_mut()),
                "open decoder",
            )?;
            let mut order = Vec::new();
            let mut ordinal: i64 = 0;
            let receive = |order: &mut Vec<usize>| -> Result<()> {
                loop {
                    let r = ff::avcodec_receive_frame(ctx, frame);
                    if r == ff::averror(libc::EAGAIN) || r == ff::AVERROR_EOF {
                        return Ok(());
                    }
                    if r == ff::AVERROR_INVALIDDATA {
                        continue;
                    }
                    check(r, "receive frame")?;
                    if (*frame).pts != ff::AV_NOPTS_VALUE && (*frame).pts >= 0 {
                        order.push((*frame).pts as usize);
                    }
                    ff::av_frame_unref(frame);
                }
            };
            loop {
                let r = ff::av_read_frame(inp.fmt, pkt);
                if r == ff::AVERROR_EOF {
                    break;
                }
                check(r, "read")?;
                if (*pkt).stream_index as usize == i {
                    (*pkt).pts = ordinal;
                    (*pkt).dts = ff::AV_NOPTS_VALUE;
                    ordinal += 1;
                    let r = ff::avcodec_send_packet(ctx, pkt);
                    if r < 0 && r != ff::AVERROR_INVALIDDATA {
                        check(r, "send packet")?;
                    }
                    receive(&mut order)?;
                }
                ff::av_packet_unref(pkt);
            }
            let r = ff::avcodec_send_packet(ctx, ptr::null());
            if r < 0 && r != ff::AVERROR_EOF {
                check(r, "drain")?;
            }
            receive(&mut order)?;
            Ok(order)
        })();
        ff::av_frame_free(&mut frame);
        ff::av_packet_free(&mut pkt);
        ff::avcodec_free_context(&mut ctx);
        result
    }
}

/// Where a demuxed read starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seek {
    /// A byte position (0 is the start of the file).
    Byte(i64),
    /// A timestamp in the stream timebase, seeking backwards.
    Time(i64),
}

/// Reads indexed samples: file reads where the container gives offsets,
/// otherwise a byte seek in FFmpeg's demuxer to the first needed packet.
pub struct PacketReader {
    file: std::fs::File,
    path: std::path::PathBuf,
    stream: usize,
    demux: Option<Input>,
    pub bytes_read: u64,
}

impl PacketReader {
    pub fn new(path: &Path, stream: usize) -> Result<Self> {
        Ok(PacketReader {
            file: std::fs::File::open(path)?,
            path: path.into(),
            stream,
            demux: None,
            bytes_read: 0,
        })
    }

    /// Reads the given samples (ascending decode-order indices).
    pub fn read(&mut self, idx: &crate::index::FrameIndex, which: &[usize]) -> Result<Vec<Packet>> {
        use crate::index::Loc;
        use std::os::unix::fs::FileExt;
        if !which.windows(2).all(|w| w[0] < w[1]) {
            return Err(MediaError::invalid("sample list not ascending"));
        }
        let Some(&first) = which.first() else {
            return Ok(vec![]);
        };
        let strip = idx.config.strip_prefix.as_deref().unwrap_or(&[]);
        match idx.samples[first].loc {
            Loc::File { .. } => which
                .iter()
                .map(|&i| {
                    let s = &idx.samples[i];
                    let Loc::File {
                        offset,
                        size,
                        additional,
                    } = s.loc
                    else {
                        return Err(MediaError::invalid("mixed sample locations"));
                    };
                    let mut data = vec![0u8; strip.len() + size as usize];
                    data[..strip.len()].copy_from_slice(strip);
                    self.file.read_exact_at(&mut data[strip.len()..], offset)?;
                    self.bytes_read += size as u64;
                    let additional = match additional {
                        Some((o, n)) => {
                            let mut b = vec![0u8; n as usize];
                            self.file.read_exact_at(&mut b, o)?;
                            Some(b)
                        }
                        None => None,
                    };
                    Ok(Packet {
                        data,
                        additional,
                        pts: s.cts,
                        dts: s.dts,
                        duration: s.duration,
                        key: s.key,
                    })
                })
                .collect(),
            Loc::Demux { .. } => self.read_demuxed(idx, which),
        }
    }

    fn read_demuxed(
        &mut self,
        idx: &crate::index::FrameIndex,
        which: &[usize],
    ) -> Result<Vec<Packet>> {
        use crate::index::Loc;
        let want: Vec<(i64, u16, u32, usize)> = which
            .iter()
            .map(|&i| match idx.samples[i].loc {
                Loc::Demux { pos, nth, size } => Ok((pos, nth, size, i)),
                _ => Err(MediaError::invalid("mixed sample locations")),
            })
            .collect::<Result<_>>()?;
        // A byte seek lands the demuxer mid-packet: the first packet it
        // returns can be a fragment carrying the wanted position (MPEG-PS:
        // the parser resyncs inside the frame). Seek to an earlier packet and
        // read forward, further back when the wanted packet is still short.
        let mut earlier: Vec<i64> = idx
            .samples
            .iter()
            .filter_map(|s| match s.loc {
                Loc::Demux { pos, .. } if pos < want[0].0 => Some(pos),
                _ => None,
            })
            .collect();
        earlier.sort_unstable();
        let mut attempts: Vec<Seek> = earlier
            .iter()
            .rev()
            .take(3)
            .map(|&p| Seek::Byte(p))
            .collect();
        attempts.push(Seek::Byte(0));
        // Demuxers whose byte seeks drop the packet they land on (ASF loses
        // the first packet of the data object): a timestamp seek backwards
        // from the first wanted sample, which demuxers implement with their
        // own index or a resynchronizing search.
        let first = &idx.samples[want[0].3];
        attempts.push(Seek::Time(first.dts.unwrap_or(first.cts)));
        attempts.dedup();
        let mut last_err = None;
        for seek in attempts {
            match self.read_from(seek, &want, idx) {
                Ok(p) => return Ok(p),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap())
    }

    fn read_from(
        &mut self,
        seek: Seek,
        want: &[(i64, u16, u32, usize)],
        idx: &crate::index::FrameIndex,
    ) -> Result<Vec<Packet>> {
        if self.demux.is_none() {
            self.demux = Some(Input::open(&self.path)?);
        }
        let inp = self.demux.as_ref().unwrap();
        let mut out = Vec::with_capacity(want.len());
        unsafe {
            match seek {
                Seek::Byte(0) => check(
                    ff::avformat_seek_file(
                        inp.fmt,
                        -1,
                        i64::MIN,
                        0,
                        0,
                        ff::AVSEEK_FLAG_BYTE as c_int,
                    ),
                    "seek to start",
                )?,
                Seek::Byte(b) => check(
                    ff::av_seek_frame(
                        inp.fmt,
                        self.stream as c_int,
                        b,
                        ff::AVSEEK_FLAG_BYTE as c_int,
                    ),
                    "byte seek",
                )?,
                Seek::Time(t) => check(
                    ff::av_seek_frame(
                        inp.fmt,
                        self.stream as c_int,
                        t,
                        ff::AVSEEK_FLAG_BACKWARD as c_int,
                    ),
                    "timestamp seek",
                )?,
            };
            let mut pkt = ff::av_packet_alloc();
            let mut k = 0;
            let mut err = None;
            // Ordinal of the packet among this stream's packets at the same position.
            let (mut at, mut nth) = (i64::MIN, 0u16);
            while k < want.len() {
                let r = ff::av_read_frame(inp.fmt, pkt);
                if r == ff::AVERROR_EOF {
                    break;
                }
                if r < 0 {
                    err = Some(MediaError::Ffmpeg {
                        what: "read".into(),
                        code: r,
                        message: err_str(r),
                    });
                    break;
                }
                if (*pkt).stream_index as usize == self.stream {
                    let p = (*pkt).pos;
                    if p == at {
                        nth = nth.saturating_add(1);
                    } else {
                        (at, nth) = (p, 0);
                    }
                    let (wpos, wnth, wsize, i) = want[k];
                    if p == wpos && nth == wnth {
                        if (*pkt).size as u32 != wsize {
                            err = Some(MediaError::invalid(format!(
                                "packet at byte {wpos} read back with {} bytes, indexed with {wsize}",
                                (*pkt).size
                            )));
                            ff::av_packet_unref(pkt);
                            break;
                        }
                        let s = &idx.samples[i];
                        let data =
                            std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize).to_vec();
                        self.bytes_read += data.len() as u64;
                        out.push(Packet {
                            data,
                            additional: None,
                            pts: s.cts,
                            dts: s.dts,
                            duration: s.duration,
                            key: s.key,
                        });
                        k += 1;
                    } else if (p > wpos || (p == wpos && nth > wnth)) && p >= 0 {
                        err = Some(MediaError::invalid(format!(
                            "the demuxer passed byte {wpos} without returning the indexed packet"
                        )));
                        ff::av_packet_unref(pkt);
                        break;
                    }
                }
                ff::av_packet_unref(pkt);
            }
            ff::av_packet_free(&mut pkt);
            if let Some(e) = err {
                return Err(e);
            }
            if k != want.len() {
                return Err(MediaError::invalid(format!(
                    "demuxed read delivered {k} of {} packets",
                    want.len()
                )));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FFmpeg's full probe, decoding the first picture.
    fn decoded_probe(path: &Path) -> Input {
        let inp = Input::open_raw(path).unwrap();
        unsafe {
            check(
                ff::avformat_find_stream_info(inp.fmt, ptr::null_mut()),
                "stream info",
            )
        }
        .unwrap();
        inp
    }

    #[test]
    fn h264_headers_say_what_the_decoded_probe_says() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files: Vec<_> = ["fixtures", "crates/pm-render/tests/fixtures/video"]
            .iter()
            .flat_map(|d| std::fs::read_dir(root.join(d)).unwrap())
            .map(|e| e.unwrap().path())
            .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("mp4" | "mov")))
            .collect();
        files.sort();
        let mut compared = 0;
        for path in files {
            let fast = Input::open(&path).unwrap();
            let Some(v) = fast.best_video() else { continue };
            if fast.codec_id(v) != ff::AV_CODEC_ID_H264 {
                continue;
            }
            assert!(sps::from_avcc(&fast.extradata(v)).is_some(), "{path:?}");
            assert_eq!(
                fast.codec_info(v),
                decoded_probe(&path).codec_info(v),
                "{path:?}"
            );
            compared += 1;
        }
        // Untagged, VUI-tagged, partly tagged, full range and cropped clips.
        assert!(compared >= 7, "{compared}");
    }

    #[test]
    fn a_path_is_opened_as_a_file_whatever_it_spells() {
        // A path that reads as a URL is a missing file: nothing connects.
        // The listener hangs up at once, so a path taken for an address
        // fails here instead of waiting for an answer.
        use std::sync::atomic::{AtomicU64, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let connected = std::sync::Arc::new(AtomicU64::new(0));
        let count = connected.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                count.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });
        for url in [
            format!("http://127.0.0.1:{port}/x.mp4"),
            format!("tcp://127.0.0.1:{port}"),
        ] {
            assert!(Input::open_raw(Path::new(&url)).is_err(), "{url}");
        }
        assert_eq!(connected.load(Ordering::SeqCst), 0);

        // A colon in a file name is part of the name.
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/h264-aac.mp4");
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("http://a:b.mp4");
        std::fs::create_dir_all(named.parent().unwrap()).unwrap();
        std::fs::copy(fixture, &named).unwrap();
        assert_eq!(Input::open(&named).unwrap().streams(), 2);
    }
}
