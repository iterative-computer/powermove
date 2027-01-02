//! Whether this computer's card may draw 3D. Away from a Mac the app asks
//! before it does: without ray tracing in hardware, or without room, a frame
//! takes minutes or takes the card down. Who draws for the cloud has a switch
//! of its own, and a test that doesn't ask draws on any card.
use crate::memory::{self, gb};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

static ASKS: AtomicBool = AtomicBool::new(false);

/// From here on this program asks. A Mac draws 3D without.
pub fn ask_first() {
    ASKS.store(!cfg!(target_os = "macos"), Ordering::Relaxed);
}

/// Whether the card traces rays in hardware. Software Vulkan says it can, and
/// takes the processor for it.
pub fn traces(device: &wgpu::Device) -> bool {
    device.features().contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        && device.adapter_info().device_type != wgpu::DeviceType::Cpu
}

const AMD: u32 = 0x1002;

/// Whether 3D draws on AMD's cards. Mesa's driver for them drew the same
/// pictures from [`RAYS_FROM`] on, and then a card stopped while it drew 3D.
const AMD_DRAWS: bool = false;

/// The first Mesa that draws our rays right on AMD's cards. Before 25.3.4 its
/// compiler ends the whole program on them, and up to 26.0.2 the rays of one
/// shader write over each other.
const RAYS_FROM: (u32, u32, u32) = (26, 0, 3);

/// Mesa's version from what its driver says of itself, such as
/// “Mesa 25.2.8-0ubuntu0.24.04.5”. Other drivers have none.
fn mesa(driver_info: &str) -> Option<(u32, u32, u32)> {
    let mut parts = driver_info.strip_prefix("Mesa ")?.splitn(3, '.');
    let mut number = || {
        let part = parts.next()?;
        part[..part.find(|c: char| !c.is_ascii_digit()).unwrap_or(part.len())].parse().ok()
    };
    Some((number()?, number()?, number()?))
}

/// Whose cards 3D draws on: NVIDIA's. Who tries another sets
/// `PM_3D_ANY_CARD=1`.
fn tried(card: &wgpu::AdapterInfo, amd_draws: bool) -> Result<(), String> {
    match card.vendor {
        crate::NVIDIA => Ok(()),
        AMD if !amd_draws => Err("3D doesn’t work on AMD graphics cards yet, but everything else does".into()),
        AMD if mesa(&card.driver_info).is_none_or(|version| version < RAYS_FROM) => {
            let (year, quarter, fix) = RAYS_FROM;
            Err(format!("3D needs a newer driver for AMD graphics cards: Mesa {year}.{quarter}.{fix} or later"))
        }
        AMD => Ok(()),
        _ => Err("3D isn’t available on this maker’s graphics cards yet".into()),
    }
}

/// Whether the app draws 3D on this card at all, however much of its memory is
/// free; `Err` is the sentence for the person. A Mac draws without asking.
pub fn card(device: &wgpu::Device) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        return Ok(());
    }
    let (info, any) = (device.adapter_info(), std::env::var_os("PM_3D_ANY_CARD").is_some_and(|v| v == "1"));
    // An AMD card that traces no rays isn't told to look for one that does.
    if !traces(device) && (any || info.vendor != AMD) {
        return Err("3D needs a graphics card with hardware ray tracing, and Powermove found none".into());
    }
    if any { Ok(()) } else { tried(&info, AMD_DRAWS) }
}

/// The sentence of [`may_draw`] at the end of a failure that names the layer.
pub fn refusal(failure: &str) -> Option<&str> {
    // Such a sentence can have a colon of its own.
    failure.rmatch_indices(": ").map(|(at, colon)| &failure[at + colon.len()..]).chain([failure])
        .find(|why| ["3D needs ", "3D at ", "3D isn’t ", "3D doesn’t "].iter().any(|s| why.starts_with(s)))
}

/// The memory all of this program's renderers were let have. It is given back
/// when the last of them goes.
pub(crate) struct Room {
    /// What the program used of the card before.
    before: u64,
    given: AtomicU64,
}
static ROOM: Mutex<Weak<Room>> = Mutex::new(Weak::new());

/// What the last picture that was let draw needed, and what there was for it;
/// then the same of one that ran out all the same.
static LAST: Mutex<(u64, u64)> = Mutex::new((0, 0));
static RAN_OUT: Mutex<(u64, u64)> = Mutex::new((0, 0));

/// The card had no memory left while 3D was drawn. As large a picture waits
/// until clearly more is free than there was for that one.
pub fn ran_out() {
    let (needed, had) = *LAST.lock().unwrap();
    *RAN_OUT.lock().unwrap() = (needed, had + (256 << 20));
}

/// `Err` is a sentence for the person: what 3D needs and this card lacks.
/// `scene` is what the scene brings, 0 while that isn't known. `held` keeps
/// the answer, which only a larger picture or scene asks for again: the
/// renderer's own memory would speak against it.
pub(crate) fn may_draw(
    device: &wgpu::Device,
    size: (u32, u32),
    scene: u64,
    held: &mut Option<Arc<Room>>,
) -> Result<(), String> {
    if ASKS.load(Ordering::Relaxed) { ask(device, size, scene, held) } else { Ok(()) }
}

fn ask(
    device: &wgpu::Device,
    (width, height): (u32, u32),
    scene: u64,
    held: &mut Option<Arc<Room>>,
) -> Result<(), String> {
    let mut needed = memory::needed(width, height, scene)?;
    let (from, more) = *RAN_OUT.lock().unwrap();
    if needed >= from {
        needed = needed.max(more);
    }
    let enough = |room: &Arc<Room>| room.given.load(Ordering::Relaxed) >= needed;
    if held.as_ref().is_some_and(enough) {
        return Ok(());
    }
    card(device)?;
    let mut shared = ROOM.lock().unwrap();
    let room = shared.upgrade();
    if !room.as_ref().is_some_and(enough) {
        let (free, used) = memory::told(device).ok_or_else(|| {
            let needed = gb(needed);
            format!("3D needs {needed:.1} GB of free memory on the graphics card, and this one doesn’t say how much is free")
        })?;
        // Of what it was given, a renderer has taken only a part so far.
        let taken = room.as_ref().map_or(0, |room| {
            used.saturating_sub(room.before).min(room.given.load(Ordering::Relaxed))
        });
        fits(needed, free + taken, (width, height))?;
        let room = room.unwrap_or_else(|| Arc::new(Room { before: used, given: AtomicU64::new(0) }));
        room.given.store(needed, Ordering::Relaxed);
        *LAST.lock().unwrap() = (needed, free + taken);
        *shared = Arc::downgrade(&room);
        *held = Some(room);
    } else {
        *held = room;
    }
    Ok(())
}

fn fits(needed: u64, free: u64, (width, height): (u32, u32)) -> Result<(), String> {
    if needed <= free {
        return Ok(());
    }
    let (needed, free) = (gb(needed), gb(free));
    Err(format!(
        "3D at {width}×{height} needs {needed:.1} GB of free memory on the graphics card, and {free:.1} GB are free"
    ))
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    /// A program that draws keeps its answer while it holds the memory, asks
    /// again for a larger picture, and software Vulkan is refused.
    #[test]
    fn a_card_is_asked_once_for_a_size() {
        let gpu = pm_gpu::Gpu::new("3D allowed").unwrap();
        let may = |side: u32, held: &mut Option<Arc<Room>>| ask(&gpu.device, (side, side), 0, held);
        let mut held = None;
        let answer = may(64, &mut held);
        if let Err(why) = card(&gpu.device) {
            assert_eq!(answer.unwrap_err(), why);
            assert!(traces(&gpu.device) || gpu.info.vendor == AMD || why.contains("hardware ray tracing"));
        } else if cfg!(feature = "oidn") {
            answer.unwrap();
            let given = |held: &Option<Arc<Room>>| held.as_ref().unwrap().given.load(Ordering::Relaxed);
            let first = given(&held);
            // Another renderer shares it, and a larger picture takes more.
            let mut other = None;
            may(64, &mut other).unwrap();
            assert!(Arc::ptr_eq(held.as_ref().unwrap(), other.as_ref().unwrap()));
            may(640, &mut other).unwrap();
            assert!(given(&held) > first);
            // So does a scene that turns out heavy.
            let light = given(&held);
            ask(&gpu.device, (640, 640), 1 << 30, &mut other).unwrap();
            assert!(given(&held) > light + (1 << 30));
            (held, other) = (None, None);
            assert!(held.is_none() && other.is_none() && ROOM.lock().unwrap().upgrade().is_none());
            // After one that ran out, only a smaller one is tried in as much room.
            let size = |side: u32| ask(&gpu.device, (side, side), 0, &mut None);
            size(640).unwrap();
            ran_out();
            assert!(refusal(&size(640).unwrap_err()).is_some());
            size(64).unwrap();
        } else {
            assert!(answer.unwrap_err().contains("doesn’t say how much is free"));
        }
    }

    /// Whatever the driver: a newer one doesn't help.
    #[test]
    fn only_nvidias_cards_draw_and_the_others_say_so() {
        let answer = |vendor, driver: &str, version: &str| {
            let mut card = pm_gpu::Gpu::new("3D tried").unwrap().device.adapter_info();
            (card.vendor, card.driver, card.driver_info) = (vendor, driver.into(), version.into());
            tried(&card, AMD_DRAWS).map_err(|why| format!("layer cube in c: {why}"))
        };
        assert!(answer(crate::NVIDIA, "NVIDIA", "595.112").is_ok());
        for (driver, version) in [("radv", "Mesa 25.2.8-0ubuntu0.24.04.5"), ("radv", "Mesa 26.3.3"), ("AMD proprietary driver", "25.10")] {
            let why = answer(AMD, driver, version).unwrap_err();
            assert_eq!(refusal(&why), Some("3D doesn’t work on AMD graphics cards yet, but everything else does"));
        }
        let why = answer(0x8086, "Intel open-source Mesa driver", "Mesa 26.3.3").unwrap_err();
        assert_eq!(refusal(&why), Some("3D isn’t available on this maker’s graphics cards yet"));
    }

    /// Once 3D draws on AMD's cards, an older Mesa is still refused: its
    /// compiler ends the program on our rays, or the picture is wrong.
    #[test]
    fn amds_cards_will_need_a_mesa_that_draws_our_rays() {
        assert_eq!(mesa("Mesa 25.2.8-0ubuntu0.24.04.5"), Some((25, 2, 8)));
        assert_eq!(mesa("Mesa 26.3.3 - kisak-mesa PPA"), Some((26, 3, 3)));
        assert_eq!(mesa("Mesa 26.1.0-rc2"), Some((26, 1, 0)));
        for other in ["", "Mesa", "Mesa ", "Mesa 26.3", "Mesa git-1234", "25.10 (LLPC)"] {
            assert_eq!(mesa(other), None, "{other}");
        }
        let mut card = pm_gpu::Gpu::new("3D Mesa").unwrap().device.adapter_info();
        card.vendor = AMD;
        let mut answer = |version: &str| {
            card.driver_info = version.into();
            tried(&card, true)
        };
        for enough in ["Mesa 26.0.3", "Mesa 26.3.3 - kisak-mesa PPA", "Mesa 27.0.0"] {
            assert_eq!(answer(enough), Ok(()), "{enough}");
        }
        for old in ["Mesa 25.2.8-0ubuntu0.24.04.5", "Mesa 25.3.4", "Mesa 26.0.2", "25.10 (LLPC)"] {
            let why = format!("layer cube in c: {}", answer(old).unwrap_err());
            assert_eq!(refusal(&why), Some("3D needs a newer driver for AMD graphics cards: Mesa 26.0.3 or later"), "{old}");
        }
    }

    #[test]
    fn a_full_card_is_named_with_what_it_lacks() {
        let gigabyte = 1 << 30;
        assert!(fits(5 * gigabyte, 5 * gigabyte, (1920, 1080)).is_ok());
        assert_eq!(
            fits(6 * gigabyte, 2 * gigabyte, (1920, 1080)).unwrap_err(),
            "3D at 1920×1080 needs 6.0 GB of free memory on the graphics card, and 2.0 GB are free"
        );
    }
}
