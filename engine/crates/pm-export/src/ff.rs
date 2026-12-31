//! What the FFmpeg encoders, muxers and readers here share: errors, option
//! dictionaries, and contexts that free themselves.

use std::ffi::{CString, c_int};
use std::path::Path;
use std::ptr;

use pm_media::sys::ffmpeg as ff;

use crate::Error;

/// POSIX EAGAIN on Darwin and Linux (`AVERROR(EAGAIN)`).
#[cfg(target_os = "macos")]
pub(crate) const EAGAIN: c_int = 35;
#[cfg(not(target_os = "macos"))]
pub(crate) const EAGAIN: c_int = 11;

pub(crate) fn err(what: &str, e: c_int) -> Error {
    Error::Encode(format!("{what}: {}", pm_media::ff::err_str(e)))
}

pub(crate) fn check(what: &str, e: c_int) -> Result<c_int, Error> {
    if e < 0 { Err(err(what, e)) } else { Ok(e) }
}

pub(crate) fn cstr(s: &str) -> CString {
    CString::new(s).expect("no NUL in FFmpeg option strings")
}

/// `path` as FFmpeg opens it: as that file, whatever protocol its name
/// spells.
pub(crate) fn file_url(path: &Path) -> CString {
    cstr(&format!("file:{}", path.to_string_lossy()))
}

/// An FFmpeg option dictionary, freed on drop.
pub(crate) struct Dict(pub *mut ff::AVDictionary);

impl Dict {
    pub fn new(pairs: &[(&str, String)]) -> Dict {
        let mut d = Dict(ptr::null_mut());
        for (k, v) in pairs {
            let (k, v) = (cstr(k), cstr(v));
            unsafe { ff::av_dict_set(&mut d.0, k.as_ptr(), v.as_ptr(), 0) };
        }
        d
    }
}

impl Drop for Dict {
    fn drop(&mut self) {
        unsafe { ff::av_dict_free(&mut self.0) };
    }
}

pub(crate) fn rational(num: i64, den: i64) -> ff::AVRational {
    ff::AVRational {
        num: num as c_int,
        den: den as c_int,
    }
}

/// An open input, freed on drop.
pub(crate) struct Demuxer(pub *mut ff::AVFormatContext);

impl Drop for Demuxer {
    fn drop(&mut self) {
        unsafe { ff::avformat_close_input(&mut self.0) };
    }
}

pub(crate) struct Decoder(pub *mut ff::AVCodecContext);

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { ff::avcodec_free_context(&mut self.0) };
    }
}

pub(crate) fn open_decoder(st: *mut ff::AVStream, name: Option<&str>) -> Result<Decoder, Error> {
    unsafe {
        let par = (*st).codecpar;
        let codec = match name {
            Some(n) => ff::avcodec_find_decoder_by_name(cstr(n).as_ptr()),
            None => ff::avcodec_find_decoder((*par).codec_id),
        };
        if codec.is_null() {
            return Err(Error::Verify("no decoder for the stream".into()));
        }
        let ctx = Decoder(ff::avcodec_alloc_context3(codec));
        check(
            "decoder parameters",
            ff::avcodec_parameters_to_context(ctx.0, par),
        )?;
        (*ctx.0).pkt_timebase = (*st).time_base;
        (*ctx.0).thread_count = 4;
        check(
            "open the decoder",
            ff::avcodec_open2(ctx.0, codec, ptr::null_mut()),
        )?;
        Ok(ctx)
    }
}
