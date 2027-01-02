//! The container and the sound: FFmpeg's MOV and MP4 muxer with the Mac's
//! timescales, AAC from FFmpeg's own encoder or the engine's PCM.

use std::ffi::c_int;
use std::path::Path;
use std::ptr;

use pm_audio::offline::{PcmFormat, encode as pcm};
use pm_media::sys::ffmpeg as ff;

use super::encoder::Parameters;
use crate::Error;
use crate::ff::{Dict, EAGAIN, check, cstr, file_url, rational};
use crate::settings::{AudioCodec, AudioSpec, Codec, Container, ExportSpec, HdrMetadata};

/// `ENOSPC`, on Linux and on the Mac.
const DISK_FULL: c_int = 28;

/// What a write of FFmpeg's says: a full disk is told apart.
fn written(what: &str, e: c_int) -> Result<(), Error> {
    match e {
        0.. => Ok(()),
        e if e == -DISK_FULL => Err(Error::DiskFull),
        e => Err(Error::Mux(format!("{what}: {}", pm_media::ff::err_str(e)))),
    }
}

pub struct Muxer {
    fmt: *mut ff::AVFormatContext,
    video: c_int,
    sound: Option<Sound>,
    /// Sample frames taken so far.
    samples: u64,
}

// The contexts are used from one thread at a time.
unsafe impl Send for Muxer {}

impl Drop for Muxer {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl Muxer {
    /// Opens the file at `path` for `spec`'s video, coded as `video` says, and
    /// its sound, and writes the header.
    pub fn new(path: &Path, spec: &ExportSpec, video: Parameters) -> Result<Self, Error> {
        let url = file_url(path);
        let kind = match spec.container {
            Container::Mov => c"mov",
            _ => c"mp4",
        };
        let timing = spec.timing()?;
        let mut this = Self {
            fmt: ptr::null_mut(),
            video: 0,
            sound: None,
            samples: 0,
        };
        unsafe {
            check(
                "allocate the muxer",
                ff::avformat_alloc_output_context2(
                    &mut this.fmt,
                    ptr::null(),
                    kind.as_ptr(),
                    url.as_ptr(),
                ),
            )?;
            // The same export writes the same bytes.
            (*this.fmt).flags |= ff::AVFMT_FLAG_BITEXACT as c_int;
            let stream = this.stream()?;
            this.video = stream.index;
            check(
                "describe the video",
                ff::avcodec_parameters_copy(stream.codecpar, video.0),
            )?;
            if matches!(spec.codec, Codec::Hevc { .. })
                && (*stream.codecpar).codec_id == ff::AV_CODEC_ID_HEVC
            {
                (*stream.codecpar).codec_tag = u32::from_le_bytes(*b"hvc1");
            }
            stream.time_base = rational(1, i64::from(timing.timescale));
            stream.avg_frame_rate = rational(spec.rate.num(), spec.rate.den());
            stream.r_frame_rate = stream.avg_frame_rate;
            if let Some(audio) = spec.audio {
                let mut sound = Sound::new(audio)?;
                let stream = this.stream()?;
                sound.describe(stream)?;
                sound.stream = stream.index;
                this.sound = Some(sound);
            }
            if let Some(tc) = &spec.timecode {
                let start = cstr(&tc.format.format(tc.start_frame));
                ff::av_dict_set(
                    &mut (*this.fmt).metadata,
                    c"timecode".as_ptr(),
                    start.as_ptr(),
                    0,
                );
                if let Some(reel) = &tc.reel {
                    let st = *(*this.fmt).streams.add(this.video as usize);
                    let reel = cstr(&reel.replace('\0', ""));
                    ff::av_dict_set(
                        &mut (*st).metadata,
                        c"reel_name".as_ptr(),
                        reel.as_ptr(),
                        0,
                    );
                }
            }
            written(
                "open the file",
                ff::avio_open(
                    &mut (*this.fmt).pb,
                    url.as_ptr(),
                    ff::AVIO_FLAG_WRITE as c_int,
                ),
            )?;
            let scale = timing.timescale.to_string();
            let mut options = vec![
                ("movie_timescale", scale.clone()),
                ("video_track_timescale", scale),
            ];
            if spec.container == Container::Mp4 {
                // The index first, so that a player can start at once.
                options.push(("movflags", "+faststart".into()));
            }
            let mut options = Dict::new(&options);
            written(
                "write the header",
                ff::avformat_write_header(this.fmt, &mut options.0),
            )?;
        }
        Ok(this)
    }

    unsafe fn stream(&self) -> Result<&'static mut ff::AVStream, Error> {
        unsafe { ff::avformat_new_stream(self.fmt, ptr::null()).as_mut() }
            .ok_or_else(|| Error::Mux("add a stream".into()))
    }

    /// Writes a video packet whose times are in `unit`.
    pub fn video(&mut self, packet: *mut ff::AVPacket, unit: ff::AVRational) -> Result<(), Error> {
        write(self.fmt, self.video, packet, unit)
    }

    /// Takes the next interleaved samples of the mix.
    pub fn sound(&mut self, interleaved: &[f32]) -> Result<(), Error> {
        let Some(sound) = &mut self.sound else {
            return Err(Error::InvalidFrame("this export has no audio track".into()));
        };
        let first = self.samples;
        self.samples += (interleaved.len() / usize::from(sound.spec.channels)) as u64;
        sound.take(self.fmt, interleaved, first)
    }

    /// Ends the sound and writes the index, with the light the frames were
    /// measured to hold. Returns the sample frames written.
    pub fn finish(&mut self, hdr: Option<HdrMetadata>) -> Result<u64, Error> {
        if let Some(sound) = &mut self.sound {
            sound.finish(self.fmt)?;
        }
        unsafe {
            if let Some(hdr) = hdr {
                let st = *(*self.fmt).streams.add(self.video as usize);
                describe_light(&mut *(*st).codecpar, hdr)?;
            }
            written("write the index", ff::av_write_trailer(self.fmt))?;
        }
        self.close()?;
        Ok(self.samples)
    }

    pub(super) fn close(&mut self) -> Result<(), Error> {
        unsafe {
            let mut closed = 0;
            if !self.fmt.is_null() {
                closed = ff::avio_closep(&mut (*self.fmt).pb);
                ff::avformat_free_context(self.fmt);
                self.fmt = ptr::null_mut();
            }
            written("close the file", closed)
        }
    }
}

fn write(
    fmt: *mut ff::AVFormatContext,
    stream: c_int,
    packet: *mut ff::AVPacket,
    unit: ff::AVRational,
) -> Result<(), Error> {
    unsafe {
        let st = *(*fmt).streams.add(stream as usize);
        ff::av_packet_rescale_ts(packet, unit, (*st).time_base);
        (*packet).stream_index = stream;
        written("write a packet", ff::av_interleaved_write_frame(fmt, packet))
    }
}

/// The mastering display (`mdcv`) and light level (`clli`) of a stream.
pub(crate) unsafe fn describe_light(par: &mut ff::AVCodecParameters, hdr: HdrMetadata) -> Result<(), Error> {
    unsafe fn add<T>(
        par: &mut ff::AVCodecParameters,
        kind: ff::AVPacketSideDataType,
        size: usize,
    ) -> Result<&'static mut T, Error> {
        unsafe {
            let data = ff::av_packet_side_data_new(
                &mut par.coded_side_data,
                &mut par.nb_coded_side_data,
                kind,
                size,
                0,
            );
            let data = data.as_mut().ok_or_else(|| Error::Mux("out of memory".into()))?;
            ptr::write_bytes(data.data, 0, size);
            Ok(&mut *data.data.cast())
        }
    }
    let part = |v: u32, of: i64| rational(v.into(), of);
    unsafe {
        let size = size_of::<ff::AVMasteringDisplayMetadata>();
        let display: &mut ff::AVMasteringDisplayMetadata =
            add(par, ff::AV_PKT_DATA_MASTERING_DISPLAY_METADATA, size)?;
        // FFmpeg counts red, green, blue; ST 2086 green, blue, red.
        for (to, from) in [(1, 0), (2, 1), (0, 2)] {
            for axis in 0..2 {
                display.display_primaries[to][axis] =
                    part(hdr.primaries[from][axis].into(), 50_000);
            }
        }
        for axis in 0..2 {
            display.white_point[axis] = part(hdr.white[axis].into(), 50_000);
        }
        display.max_luminance = part(hdr.max_luminance, 10_000);
        display.min_luminance = part(hdr.min_luminance, 10_000);
        (display.has_primaries, display.has_luminance) = (1, 1);
        let size = size_of::<ff::AVContentLightMetadata>();
        let light: &mut ff::AVContentLightMetadata =
            add(par, ff::AV_PKT_DATA_CONTENT_LIGHT_LEVEL, size)?;
        (light.MaxCLL, light.MaxFALL) = (hdr.max_cll.into(), hdr.max_fall.into());
    }
    Ok(())
}

/// The sound track.
struct Sound {
    spec: AudioSpec,
    stream: c_int,
    /// AAC's encoder; none for PCM.
    ctx: *mut ff::AVCodecContext,
    frame: *mut ff::AVFrame,
    packet: *mut ff::AVPacket,
    /// Samples that do not fill an AAC packet yet, and the first one's index.
    pending: Vec<f32>,
    first: i64,
}

impl Drop for Sound {
    fn drop(&mut self) {
        unsafe {
            ff::av_packet_free(&mut self.packet);
            ff::av_frame_free(&mut self.frame);
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

impl Sound {
    fn new(spec: AudioSpec) -> Result<Self, Error> {
        let mut this = Self {
            spec,
            stream: 0,
            ctx: ptr::null_mut(),
            frame: ptr::null_mut(),
            packet: unsafe { ff::av_packet_alloc() },
            pending: vec![],
            first: 0,
        };
        if spec.codec != AudioCodec::Aac {
            return Ok(this);
        }
        unsafe {
            let codec = ff::avcodec_find_encoder(ff::AV_CODEC_ID_AAC);
            if codec.is_null() {
                return Err(Error::Encode("this FFmpeg has no AAC".into()));
            }
            this.ctx = ff::avcodec_alloc_context3(codec);
            let c = &mut *this.ctx;
            c.sample_rate = spec.sample_rate as c_int;
            c.sample_fmt = ff::AV_SAMPLE_FMT_FLTP;
            c.bit_rate = 128_000 * i64::from(spec.channels);
            c.time_base = rational(1, spec.sample_rate.into());
            c.flags |= (ff::AV_CODEC_FLAG_GLOBAL_HEADER | ff::AV_CODEC_FLAG_BITEXACT) as c_int;
            ff::av_channel_layout_default(&mut c.ch_layout, spec.channels.into());
            check(
                "open the AAC encoder",
                ff::avcodec_open2(this.ctx, codec, ptr::null_mut()),
            )?;
            this.frame = ff::av_frame_alloc();
        }
        Ok(this)
    }

    fn pcm(&self) -> (PcmFormat, ff::AVCodecID) {
        match self.spec.codec {
            AudioCodec::Pcm16 => (PcmFormat::S16, ff::AV_CODEC_ID_PCM_S16LE),
            AudioCodec::Pcm24 => (PcmFormat::S24, ff::AV_CODEC_ID_PCM_S24LE),
            _ => (PcmFormat::F32, ff::AV_CODEC_ID_PCM_F32LE),
        }
    }

    unsafe fn describe(&self, stream: &mut ff::AVStream) -> Result<(), Error> {
        stream.time_base = rational(1, self.spec.sample_rate.into());
        unsafe {
            if !self.ctx.is_null() {
                let copied = ff::avcodec_parameters_from_context(stream.codecpar, self.ctx);
                return check("describe the sound", copied).map(|_| ());
            }
            let (format, id) = self.pcm();
            let par = &mut *stream.codecpar;
            par.codec_type = ff::AVMEDIA_TYPE_AUDIO;
            par.codec_id = id;
            par.sample_rate = self.spec.sample_rate as c_int;
            par.bits_per_coded_sample = 8 * format.bytes() as c_int;
            par.block_align = c_int::from(self.spec.channels) * format.bytes() as c_int;
            ff::av_channel_layout_default(&mut par.ch_layout, self.spec.channels.into());
        }
        Ok(())
    }

    /// Takes samples whose first is the export's sample frame `first`.
    fn take(
        &mut self,
        fmt: *mut ff::AVFormatContext,
        interleaved: &[f32],
        first: u64,
    ) -> Result<(), Error> {
        let channels = usize::from(self.spec.channels);
        if !self.ctx.is_null() {
            self.pending.extend_from_slice(interleaved);
            let whole = 1024 * channels;
            let mut packets = std::mem::take(&mut self.pending);
            let kept = packets.len() / whole * whole;
            for block in packets[..kept].chunks_exact(whole) {
                self.encode(fmt, block)?;
            }
            packets.drain(..kept);
            self.pending = packets;
            return Ok(());
        }
        let mut bytes = vec![];
        // The dither of 16-bit PCM is keyed by the export's own sample index.
        pcm(self.pcm().0, interleaved, channels, first as i64, &mut bytes);
        unsafe {
            check(
                "allocate a packet",
                ff::av_new_packet(self.packet, bytes.len() as c_int),
            )?;
            let packet = &mut *self.packet;
            ptr::copy_nonoverlapping(bytes.as_ptr(), packet.data, bytes.len());
            (packet.pts, packet.dts) = (first as i64, first as i64);
            packet.duration = (interleaved.len() / channels) as i64;
            packet.flags |= ff::AV_PKT_FLAG_KEY as c_int;
        }
        write(fmt, self.stream, self.packet, rational(1, self.spec.sample_rate.into()))
    }

    fn encode(&mut self, fmt: *mut ff::AVFormatContext, block: &[f32]) -> Result<(), Error> {
        let channels = usize::from(self.spec.channels);
        let samples = block.len() / channels;
        unsafe {
            let (f, c) = (&mut *self.frame, &*self.ctx);
            ff::av_frame_unref(self.frame);
            f.format = c.sample_fmt;
            f.sample_rate = c.sample_rate;
            f.nb_samples = samples as c_int;
            check(
                "audio channels",
                ff::av_channel_layout_copy(&mut f.ch_layout, &c.ch_layout),
            )?;
            check("allocate sound", ff::av_frame_get_buffer(self.frame, 0))?;
            for channel in 0..channels {
                let to = f.data[channel].cast::<f32>();
                for (i, v) in block.iter().skip(channel).step_by(channels).enumerate() {
                    *to.add(i) = *v;
                }
            }
            f.pts = self.first;
        }
        self.first += samples as i64;
        self.send(fmt, self.frame)
    }

    fn send(
        &mut self,
        fmt: *mut ff::AVFormatContext,
        frame: *mut ff::AVFrame,
    ) -> Result<(), Error> {
        unsafe {
            check("encode sound", ff::avcodec_send_frame(self.ctx, frame))?;
            loop {
                let got = ff::avcodec_receive_packet(self.ctx, self.packet);
                if got == -EAGAIN || got == ff::AVERROR_EOF {
                    return Ok(());
                }
                check("encode sound", got)?;
                write(fmt, self.stream, self.packet, (*self.ctx).time_base)?;
            }
        }
    }

    fn finish(&mut self, fmt: *mut ff::AVFormatContext) -> Result<(), Error> {
        if self.ctx.is_null() {
            return Ok(());
        }
        let rest = std::mem::take(&mut self.pending);
        if !rest.is_empty() {
            self.encode(fmt, &rest)?;
        }
        self.send(fmt, ptr::null_mut())
    }
}
