//! Whether the thread that asks is drawing 3D: what it waits for meanwhile, such
//! as the card's driver compiling, the 3D picture waits for.
use std::cell::Cell;

thread_local! {
    static DRAWS: Cell<bool> = const { Cell::new(false) };
}

pub fn here() -> bool {
    DRAWS.get()
}

/// Whether the thread makes the tracer's programs ahead. Who waits for one
/// tells of that itself.
pub fn ahead() -> bool {
    std::thread::current().name() == Some(pm_studio::gpu::PROGRAM_THREAD)
}

/// Until it is dropped.
pub(crate) struct Drawing {
    before: bool,
}
pub(crate) fn begins() -> Drawing {
    Drawing { before: DRAWS.replace(true) }
}
impl Drop for Drawing {
    fn drop(&mut self) {
        DRAWS.set(self.before);
    }
}
