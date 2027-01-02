//! The same FFmpeg jobs as on the Mac, with a short seek to every picture.
//! Keep colour conversion, sound, timestamps and validation in the shared job.

use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;

use pm_media::encode::{self, Backend, Encoders};

use crate::generate::{GenerationRequest, Prepare, run_encoder};
use crate::{ProxyError, ProxyRecipe, Result};

pub type Next = fn(&mut Encoders, (u32, u32), f64, bool, u32) -> Option<Backend>;

pub(crate) struct Video<'a> {
    pub recipe: &'a mut ProxyRecipe,
    pub fps: f64,
    pub scale: &'a str,
    pub prepare: Option<&'a Prepare<'a>>,
}

impl Video<'_> {
    fn rate(&self) -> u32 {
        let recipe = &*self.recipe;
        if recipe.is_small() {
            return recipe.small_rate(self.fps);
        }
        let fps = if self.fps.is_finite() {
            self.fps.clamp(1., 120.)
        } else {
            30.
        };
        let pixels = f64::from(recipe.width) * f64::from(recipe.height);
        // An independent frame has to carry the whole picture. Give a
        // full-size optimized copy more bits per pixel than the HD preview.
        let bits = if recipe.requested_format == pm_protocol::priority::ProxyFormat::ProResHq {
            1.
        } else if recipe.source_depth > 8 {
            0.54
        } else {
            0.66
        };
        (pixels * fps * bits).clamp(100_000., 500_000_000.) as u32
    }

    pub fn run(
        self,
        request: &GenerationRequest<'_>,
        command: Command,
        destination: &Path,
        estimated: u64,
        disk_space: &dyn Fn(&Path) -> Result<(u64, u64)>,
        progress: Option<(&Path, f64)>,
    ) -> Result<()> {
        let rate = self.rate();
        let recipe = self.recipe;
        if recipe.source_has_alpha {
            return Err(ProxyError::InvalidMedia(
                "This computer can’t make a copy that keeps transparency.".into(),
            ));
        }
        if recipe.requested_format == pm_protocol::priority::ProxyFormat::ProResHq
            && recipe.source_depth > 10
        {
            return Err(ProxyError::InvalidMedia(
                "This computer can’t optimize video above 10 bits.".into(),
            ));
        }
        let (w, h) = (recipe.width, recipe.height);
        let encoders = |ten| {
            let mut choices = Encoders::new(ten);
            if encode::shortfall(w, h, ten, encode::available(None)).is_some() {
                choices.skip_hardware();
            }
            choices
        };
        let mut ten = recipe.intra == Some(crate::Intra::Hevc10) || recipe.is_small();
        let mut choices = encoders(ten);
        loop {
            if request.control.cancel.load(Ordering::Relaxed) {
                return Err(ProxyError::Cancelled);
            }
            let next = match self.prepare {
                Some(host) => (host.next)(&mut choices, (w, h), self.fps, ten, rate),
                None => choices.next(),
            };
            let Some(backend) = next else {
                if let Some(preview) = recipe.avc_preview() {
                    *recipe = preview;
                    ten = false;
                    choices = encoders(false);
                    continue;
                }
                return Err(ProxyError::InvalidMedia(
                    "This computer can’t make a 10-bit HEVC copy of this video.".into(),
                ));
            };
            let mut cmd = Command::new(command.get_program());
            cmd.args(command.get_args());
            let mut vf = self.scale.to_owned();
            let pix = if ten { "p010le" } else { "nv12" };
            let mut gop = "1";
            let library;
            match backend {
                Backend::Nvenc => {
                    // FFmpeg uses zero for NVENC's all-intra mode.
                    gop = "0";
                    cmd.args(["-preset", "p4", "-tune", "hq", "-pix_fmt", pix]);
                }
                Backend::Vulkan(index) => {
                    cmd.args([
                        "-init_hw_device",
                        &format!("vulkan=pm:{index}"),
                        "-filter_hw_device",
                        "pm",
                    ]);
                    vf.push_str(&format!(",format={pix},hwupload"));
                    cmd.args(["-tune", "hq"]);
                }
                Backend::OpenH264 => {
                    if w.max(h) > 1920 || w.min(h) > 1080 || !encode::openh264_fits(w, h) {
                        return Err(ProxyError::InvalidMedia(
                            "Choose a smaller proxy size for this video.".into(),
                        ));
                    }
                    if let Some(library_for_job) = self.prepare.and_then(|host| host.library) {
                        // Keep the verified file open while FFmpeg runs. A profile
                        // name can contain separators in the loader's path list.
                        library = library_for_job()?;
                        cmd.env(
                            "LD_PRELOAD",
                            format!("/proc/{}/fd/{}", std::process::id(), library.as_raw_fd()),
                        );
                    }
                    cmd.args(["-pix_fmt", "yuv420p"]);
                    if w * h >= 1920 * 1080 {
                        cmd.args(["-threads:v", "4", "-slices:v", "4"]);
                    }
                }
                Backend::Ffv1 => unreachable!(),
            }
            let (profile, tag) = if ten {
                ("main10", "hvc1")
            } else {
                ("high", "avc1")
            };
            cmd.args([
                "-vf",
                &vf,
                "-c:v",
                backend.name(ten),
                "-profile:v",
                profile,
                "-tag:v",
                tag,
            ]);
            if !recipe.is_small() {
                cmd.args(["-g:v", gop, "-bf:v", "0"]);
            }
            cmd.args(["-b:v", &rate.to_string()]).arg(destination);
            match run_encoder(
                request,
                cmd,
                destination,
                estimated,
                disk_space,
                progress,
                None,
            ) {
                Err(ProxyError::Codec(log)) if backend.hardware() => {
                    // A failed open can leave an empty MOV header. Once a
                    // packet was written, fail the job and discard its file.
                    if destination.metadata()?.len() > 4096 {
                        return Err(ProxyError::Codec("The video encoder stopped.".into()));
                    }
                    if matches!(backend, Backend::Vulkan(_))
                        && log.contains("Device creation failed: -19")
                    {
                        choices.skip_hardware();
                    }
                }
                result => return result,
            }
        }
    }
}
