//! What a graphics card has room for, asked before it draws.

/// What a scene may bring at most (`validation::SCENE_BUDGET_BYTES`), its
/// tree and the pictures on it.
const SCENE: u64 = 1536 << 20;

/// Open Image Denoise's own work, for each pixel of the largest piece it takes
/// a picture in (`unet_filter.h`, `defaultMaxTileSize`).
const DENOISER: u64 = 1536;
const PIECE: u64 = 2160 * 2160;

/// How many frames on either side a video frame is averaged with. Every one
/// kept for that takes 16 bytes a pixel, so all of them together about 300 MB.
/// A larger picture has finer noise to begin with.
pub fn reach(width: u32, height: u32) -> usize {
    match u64::from(width) * u64::from(height) {
        0..=2_088_960 => 4,
        ..=3_686_400 => 2,
        _ => 1,
    }
}

/// What each pixel of a frame kept for that takes, in two layers: a guide
/// and their pictures (`gpu/window.rs`).
const KEPT: u64 = 12 + 2 * 4;

/// What each pixel takes while a frame is made: laying frames over each other,
/// the relief of surfaces and the first hits (`gpu/surface_grain.rs`).
const PASSES: u64 = 32 + 16 + 16;

/// The most a picture of this size takes, its scene, the denoiser and what is
/// kept from the pictures around it included.
pub fn needed(width: u32, height: u32) -> Result<u64, String> {
    let film = crate::validation::target_bytes(width, height, u64::MAX)?;
    let pixels = u64::from(width) * u64::from(height);
    let around = pixels * (KEPT * (2 * reach(width, height) as u64 + 1) + PASSES);
    Ok(film + around + pixels.min(PIECE) * DENOISER + SCENE)
}

/// `Err` says what a picture needs and what this card has. A card that
/// doesn't say is believed to have it.
pub fn fits(device: &wgpu::Device, width: u32, height: u32) -> Result<(), String> {
    let needed = needed(width, height)?;
    match own(device).map(|own| own.told.map_or(own.size, |(free, _)| free)) {
        Some(free) if free < needed => {
            let (needed, free) = (gb(needed), gb(free));
            Err(format!(
                "3D at {width}×{height} needs {needed:.1} GB of the card's memory, and {free:.1} GB are free"
            ))
        }
        _ => Ok(()),
    }
}

/// Bytes as the gigabytes that are written to people.
pub fn gb(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1 << 30)
}

/// What nobody uses of the card's own memory and what this program does, or
/// `None` from a card that doesn't say.
pub fn told(device: &wgpu::Device) -> Option<(u64, u64)> {
    own(device)?.told
}

/// The card's own memory: all of it, and what is free and this program's.
struct Own {
    size: u64,
    told: Option<(u64, u64)>,
}

/// A Mac's card uses the computer's.
#[cfg(not(all(feature = "oidn", not(target_os = "macos"))))]
fn own(_: &wgpu::Device) -> Option<Own> {
    None
}
#[cfg(all(feature = "oidn", not(target_os = "macos")))]
fn own(device: &wgpu::Device) -> Option<Own> {
    use ash::vk;
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let (instance, card) = (hal.shared_instance().raw_instance(), hal.raw_physical_device());
    let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
    // SAFETY: both belong to this device, and the budget is only asked of a
    // card that knows the question.
    let (kinds, tells) = unsafe {
        let known = instance.enumerate_device_extension_properties(card).ok()?;
        let tells = known
            .iter()
            .any(|e| e.extension_name_as_c_str() == Ok(ash::ext::memory_budget::NAME));
        let mut all = vk::PhysicalDeviceMemoryProperties2::default();
        if tells {
            all = all.push_next(&mut budget);
        }
        instance.get_physical_device_memory_properties2(card, &mut all);
        (all.memory_properties, tells)
    };
    let local = |heap: &vk::MemoryHeap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL);
    let heaps = kinds.memory_heaps_as_slice().iter().enumerate();
    let largest = heaps.filter(|(_, heap)| local(heap)).max_by_key(|(_, heap)| heap.size);
    largest.map(|(i, heap)| {
        let used = budget.heap_usage[i];
        let told = tells.then(|| (budget.heap_budget[i].saturating_sub(used), used));
        Own { size: heap.size, told }
    })
}
