//! What a Mac gives its encoder for a folder, to hold `pm-movie`'s video
//! against:
//!
//! ```text
//! reference <folder> <settings.json> <out> [--portable]
//! ```
//!
//! Lays the folder's text out for these settings (`text.lines`), then writes
//! every frame's planes to `<out>.yuv`, one after another, and the mix to
//! `<out>.f32`. `--portable` draws as a machine without Metal and fonts does.

#[cfg(target_os = "macos")]
#[path = "../../pm-cli/src/fonts.rs"]
#[allow(dead_code)]
mod fonts;

#[cfg(target_os = "macos")]
mod mac {
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    use pm_export::convert::PlaneData;
    use pm_export::render::{Unrestricted, lay_out_text, plan_export_for, run_export_into};
    use pm_export::{EncoderInput, Error, Sink};
    use pm_render::Renderer;

    type Any = Box<dyn std::error::Error>;

    struct Raw {
        frames: BufWriter<File>,
        sound: BufWriter<File>,
    }

    fn put(out: &mut impl Write, bytes: &[u8]) -> Result<(), Error> {
        out.write_all(bytes).map_err(|e| Error::Io(e.to_string()))
    }

    impl Sink for Raw {
        type Output = ();

        fn video(&mut self, _: u64, input: &EncoderInput) -> Result<(), Error> {
            input.planes.iter().try_for_each(|plane| match &plane.data {
                PlaneData::U8(v) => put(&mut self.frames, v),
                PlaneData::U16(v) => {
                    let bytes: Vec<u8> = v.iter().flat_map(|s| s.to_le_bytes()).collect();
                    put(&mut self.frames, &bytes)
                }
            })
        }

        fn audio(&mut self, mix: &[f32]) -> Result<(), Error> {
            let bytes: Vec<u8> = mix.iter().flat_map(|s| s.to_le_bytes()).collect();
            put(&mut self.sound, &bytes)
        }

        fn finish(mut self) -> Result<(), Error> {
            let flushed = self.frames.flush().and_then(|()| self.sound.flush());
            flushed.map_err(|e| Error::Io(e.to_string()))
        }
    }

    pub fn main() -> Result<(), Any> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let (folder, settings, out, portable) = match args.as_slice() {
            [folder, settings, out] => (folder, settings, out, false),
            [folder, settings, out, flag] if flag == "--portable" => (folder, settings, out, true),
            _ => return Err("reference <folder> <settings.json> <out> [--portable]".into()),
        };
        let folder = Path::new(folder);
        let fonts = || {
            super::fonts::registry_fonts(super::fonts::DEFAULT_UI_SCALE)
                .ok_or("the font registry did not start")
        };
        let settings: pm_protocol::priority::ExportSettings =
            serde_json::from_slice(&std::fs::read(settings)?)?;
        let ready = |portable: bool| -> Result<_, Any> {
            let gpu = if portable {
                pm_gpu::Gpu::without_msl("reference")?
            } else {
                pm_gpu::Gpu::new("reference")?
            };
            let mut renderer = Renderer::new(gpu.device, gpu.queue);
            renderer.set_text_fonts(if portable {
                pm_frames::sent_text(folder)?
            } else {
                Some(fonts()?)
            });
            let mut job = pm_frames::job(folder, &mut renderer)?;
            job.settings = settings.clone();
            // Never written: the frames go to `Raw`.
            job.destination = format!("{out}.none").into();
            let plan = plan_export_for(&job, &renderer)?;
            Ok((renderer, job, plan))
        };
        let go_on = AtomicBool::new(false);
        let (mut renderer, job, plan) = ready(false)?;
        let text = lay_out_text(&mut renderer, fonts()?, &job, &plan, &go_on)?;
        std::fs::write(folder.join("text.lines"), text)?;
        let (mut renderer, job, plan) = ready(portable)?;
        let raw = Raw {
            frames: BufWriter::new(File::create(format!("{out}.yuv"))?),
            sound: BufWriter::new(File::create(format!("{out}.f32"))?),
        };
        run_export_into(&mut renderer, &job, plan, raw, &Unrestricted, &go_on, &mut |_| {})?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    mac::main()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("this draws with a Mac's fonts");
}
