//! An H.264 picture track for a recording whose length isn't known yet.
//! The app adds the voice once both have stopped.
use super::MovieSink;
use crate::convert::{Plane, PlaneData};
use crate::{
    AlphaOutput, Codec, ColorTags, Container, Delivered, Dither, EncoderInput, Error, ExportSpec,
    InputFormat, Overwrite, Sink, WorkingEncoding,
};
use pm_time::Rate;
use std::path::Path;

pub struct Recording {
    sink: MovieSink,
    last: EncoderInput,
}

pub(super) fn spec(path: &Path, (width, height): (u32, u32), rate: Rate, bitrate_bps: u32) -> ExportSpec {
    ExportSpec {
        width,
        height,
        rate,
        // Take block samples from the first frame. At the end we'll know
        // which is the last. Every frame gets its signature as usual.
        frames: 1,
        codec: Codec::H264 {
            bitrate_bps,
            web: false,
        },
        container: Container::Mp4,
        tags: ColorTags::Rec709QuickTime,
        alpha: AlphaOutput::None,
        working: WorkingEncoding::Standard,
        dither: Dither::Off,
        audio: None,
        timecode: None,
        destination: path.to_owned(),
        overwrite: Overwrite::Replace,
        mode: None,
    }
}

impl Recording {
    pub fn open(
        path: &Path,
        size: (u32, u32),
        rate: Rate,
        bitrate_bps: u32,
        prepare: impl Fn() -> Result<(), Error> + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let sink = MovieSink::with_openh264(&spec(path, size, rate, bitrate_bps), prepare)?;
        Ok(Self::new(sink))
    }

    fn new(sink: MovieSink) -> Self {
        let (width, height) = (sink.spec.width, sink.spec.height);
        let plane = |rows: usize| Plane {
            data: PlaneData::U8(vec![0; width as usize * rows]),
            row_samples: width as usize,
            rows,
        };
        let last = EncoderInput {
            width,
            height,
            format: InputFormat::V420,
            light: None,
            planes: vec![plane(height as usize), plane(height as usize / 2)],
        };
        Self { sink, last }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.last.width, self.last.height)
    }

    /// One opaque window image, in display order.
    pub fn write(&mut self, rgba: &[u8]) -> Result<(), Error> {
        let [
            Plane {
                data: PlaneData::U8(y),
                ..
            },
            Plane {
                data: PlaneData::U8(uv),
                ..
            },
        ] = &mut self.last.planes[..]
        else {
            unreachable!()
        };
        if rgba.len() != 4 * y.len() {
            return Err(Error::InvalidFrame("wrong recording size".into()));
        }
        convert(rgba, self.last.width as usize, y, uv);
        self.sink
            .video(self.sink.evidence.frames.len() as u64, &self.last)
    }

    pub fn finish(mut self) -> Result<Delivered, Error> {
        let frames = self.sink.evidence.frames.len() as u64;
        if frames == 0 {
            return Err(Error::InvalidFrame("empty recording".into()));
        }
        if frames > 1 {
            self.sink
                .evidence
                .blocks
                .extend(crate::evidence::block_means(&self.last, frames - 1));
        }
        self.sink.spec.frames = frames;
        self.sink.finish()
    }
}

// The window already has 8-bit display values. Rec.709 video range in
// 16.16 fixed point, with chroma centred between rows on the even column.
fn convert(rgba: &[u8], width: usize, y: &mut [u8], uv: &mut [u8]) {
    for (pixel, dst) in rgba.chunks_exact(4).zip(y) {
        let (r, g, b) = (
            i32::from(pixel[0]),
            i32::from(pixel[1]),
            i32::from(pixel[2]),
        );
        *dst = (16 + ((11966 * r + 40254 * g + 4064 * b + 32768) >> 16)) as u8;
    }
    for (pair, row) in rgba.chunks_exact(8 * width).zip(uv.chunks_exact_mut(width)) {
        let (top, bottom) = pair.split_at(4 * width);
        for (x, out) in row.chunks_exact_mut(2).enumerate() {
            // [1,2,1] across, clamped at the left edge, averaged down.
            let at = 8 * x;
            let sum = |i: usize| i32::from(top[i]) + i32::from(bottom[i]);
            let channel = |c| sum(at.saturating_sub(4) + c) + 2 * sum(at + c) + sum(at + 4 + c);
            let (r, g, b) = (channel(0), channel(1), channel(2));
            let chroma = |v: i32| (128 + ((v + (1 << 18)) >> 19)) as u8;
            out[0] = chroma(-6596 * r - 22188 * g + 28784 * b);
            out[1] = chroma(28784 * r - 26145 * g - 2639 * b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::encoder::{Backend, Encoder};
    use super::*;
    use std::time::Instant;

    #[test]
    fn the_windows_primary_colours_in_video_range() {
        for (rgb, expected) in [
            ([0, 0, 0], [16, 128, 128]),
            ([255, 255, 255], [235, 128, 128]),
            ([255, 0, 0], [63, 102, 240]),
            ([0, 255, 0], [173, 42, 26]),
            ([0, 0, 255], [32, 240, 118]),
        ] {
            let [r, g, b] = rgb;
            let (mut y, mut uv) = ([0; 4], [0; 2]);
            convert(&[r, g, b, 255].repeat(4), 2, &mut y, &mut uv);
            assert_eq!([y[0], uv[0], uv[1]], expected);
        }
    }

    /// A moving picture at the recorder's largest square size. Measure
    /// what must keep up with the window, before the final read-back.
    #[test]
    #[ignore = "needs NVENC, Vulkan Video and Cisco’s OpenH264 loaded"]
    fn recording_on_each_encoder() {
        pm_media::ff::init();
        let path = std::env::temp_dir().join(format!("recording-{}.mp4", std::process::id()));
        let spec = spec(&path, (1280, 1280), Rate::integer(15).unwrap(), 1_600_000);
        let width = spec.width as usize;
        let mut pixels = vec![0; 4 * width * width];
        for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[((i % width) / 6) as u8, ((i / width) / 6) as u8, 160, 255]);
        }
        for backend in [Backend::Nvenc, Backend::Vulkan(0), Backend::OpenH264] {
            let encoder = Encoder::open(&spec, backend).unwrap();
            let mut take = Recording::new(MovieSink::with_encoder(&spec, encoder).unwrap());
            let start = Instant::now();
            for _ in 0..90 {
                pixels.rotate_left(4 * width * 5);
                take.write(&pixels).unwrap();
            }
            let elapsed = start.elapsed();
            assert_eq!(take.sink.encoder.backend(), backend);
            let made = take.finish().unwrap();
            eprintln!("{backend:?} wrote 90 frames in {elapsed:?}");
            assert_eq!(made.report.frames, 90);
            assert!(made.report.pixels.iter().any(|p| p.frame == 89));
            std::fs::remove_file(&path).unwrap();
        }
    }
}
