//! Whether the thread that asks is drawing 3D: what it waits for meanwhile, such
//! as the card's driver compiling, the 3D picture waits for.
use std::cell::Cell;

thread_local! {
    static DRAWS: Cell<bool> = const { Cell::new(false) };
}

pub fn here() -> bool {
    DRAWS.get()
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
