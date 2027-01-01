//! The card the app's windows draw on. They choose it, as only a window can
//! tell which cards reach its screen, and what shows its pictures follows:
//! the engine, the device that presents, and the base rasters. Until a window
//! has said, and where there is none (exports, headless), it is the fastest.
use pm_gpu::{DeviceError, Gpu};
#[cfg(target_os = "linux")]
use pm_gpu::share::Card;
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Clone, Default)]
pub(crate) struct WindowCard(#[cfg(target_os = "linux")] Arc<Mutex<Place>>);

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Default)]
enum Place {
    #[default]
    Unsaid,
    On(Card),
    /// The engine can't draw on the window's card, or not share with it.
    Apart(Option<Card>),
}

impl WindowCard {
    /// A device on the window's card.
    pub(crate) fn gpu(&self, label: &str) -> Result<Gpu, DeviceError> {
        #[cfg(target_os = "linux")]
        if let Place::On(card) = *self.place() {
            return Gpu::on(card, label);
        }
        Gpu::new(label)
    }
}

#[cfg(target_os = "linux")]
impl WindowCard {
    fn place(&self) -> MutexGuard<'_, Place> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The windows draw with `window`; whether that is news.
    pub(crate) fn say(&self, window: &wgpu::Device) -> bool {
        let shares = window.features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD);
        let card = Card::of(window).filter(|_| shares);
        let mut place = self.place();
        let known = match *place {
            Place::Unsaid => false,
            Place::On(old) => card == Some(old),
            Place::Apart(old) => card == old,
        };
        if !known {
            *place = card.map_or(Place::Apart(None), Place::On);
        }
        !known
    }
    /// The window's card, if `device` is on another and should follow.
    pub(crate) fn elsewhere(&self, device: &wgpu::Device) -> Option<Card> {
        match *self.place() {
            Place::On(card) if Card::of(device) != Some(card) => Some(card),
            _ => None,
        }
    }
    /// The engine can't follow to `card`: not asked again until the window
    /// is on another.
    pub(crate) fn refuse(&self, card: Card) {
        let mut place = self.place();
        if matches!(*place, Place::On(now) if now == card) {
            *place = Place::Apart(Some(card));
        }
    }
    pub(crate) fn apart(&self) -> bool {
        matches!(*self.place(), Place::Apart(_))
    }
}

/// Holds a device that was moved away from until the program ends: NVIDIA's
/// driver can wait for ever in destroying one while another makes a pipeline,
/// which an engine does first of all. Those that a 4K project was shown with
/// still held 0.6 GB of an RTX 5080, of 1.4 GB in use.
#[cfg(target_os = "linux")]
pub(crate) fn keep(device: wgpu::Device) {
    static KEPT: Mutex<Vec<wgpu::Device>> = Mutex::new(Vec::new());
    KEPT.lock().unwrap_or_else(PoisonError::into_inner).push(device);
}
