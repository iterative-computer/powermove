//! The module's exports (wasm32 only).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::engine::Engine;

/// The default allocator with live and peak counters, so the per-window
/// memory budget reports what the mirror holds (linear memory never shrinks).
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(bytes: usize) {
    let live = LIVE.fetch_add(bytes, Ordering::Relaxed) + bytes;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

// SAFETY: every call forwards to `System` with the caller's layout unchanged;
// the counters do not affect allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            grew(layout.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            grew(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            grew(new_size);
        }
        p
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[derive(Default)]
struct State {
    engine: Engine,
    input: Vec<u8>,
    out: Vec<u8>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

fn input(state: &State, len: usize) -> &[u8] {
    &state.input[..len.min(state.input.len())]
}

fn reply(state: &mut State, text: &str) -> usize {
    state.out.clear();
    state.out.extend_from_slice(text.as_bytes());
    state.out.len()
}

fn revision(r: f64) -> Option<u64> {
    ((0.0..=9_007_199_254_740_991.0).contains(&r) && r.fract() == 0.0).then_some(r as u64)
}

/// An input buffer of at least `len` bytes.
#[unsafe(no_mangle)]
pub extern "C" fn pm_in(len: usize) -> *mut u8 {
    with(|s| {
        if len > s.input.len() {
            s.input.reserve_exact(len - s.input.len());
            s.input.resize(len, 0);
        }
        s.input.as_mut_ptr()
    })
}

/// Frees the input buffer (after a large resync).
#[unsafe(no_mangle)]
pub extern "C" fn pm_in_release() {
    with(|s| s.input = Vec::new())
}

#[unsafe(no_mangle)]
pub extern "C" fn pm_out_ptr() -> *const u8 {
    with(|s| s.out.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn pm_out_len() -> usize {
    with(|s| s.out.len())
}

/// Replaces the mirror with `input[..len]` (canonical project JSON; empty for
/// an undefined document) at `rev`. 0 on success; otherwise 1 and the
/// message in the reply buffer.
#[unsafe(no_mangle)]
pub extern "C" fn pm_resync(len: usize, rev: f64) -> u32 {
    with(|s| {
        let Some(rev) = revision(rev) else {
            reply(s, "invalid revision");
            return 1;
        };
        let len = len.min(s.input.len());
        let result = s.engine.resync(&s.input[..len], rev);
        match result {
            Ok(()) => 0,
            Err(e) => {
                reply(s, &e);
                1
            }
        }
    })
}

/// Answers the JSON request in `input[..len]`; the reply's length.
#[unsafe(no_mangle)]
pub extern "C" fn pm_query(len: usize) -> usize {
    with(|s| {
        let request = input(s, len).to_vec();
        let r = s.engine.query(&request);
        reply(s, &r.text)
    })
}

/// Merges registry answers from `input[..len]`. 0 on success.
#[unsafe(no_mangle)]
pub extern "C" fn pm_fonts_answers(len: usize) -> u32 {
    with(|s| {
        let bytes = input(s, len).to_vec();
        match s.engine.add_font_answers(&bytes) {
            Ok(()) => 0,
            Err(e) => {
                reply(s, &e);
                1
            }
        }
    })
}

/// Adds a font subset from `input[..len]`: a u32 blob key length, the key,
/// a u32 face index, then the bytes. 0 on success.
#[unsafe(no_mangle)]
pub extern "C" fn pm_fonts_add(len: usize) -> u32 {
    with(|s| {
        let bytes = input(s, len);
        let u32_at = |at: usize| -> Option<u32> {
            Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
        };
        let Some(key_len) = u32_at(0).map(|n| n as usize) else {
            return 1;
        };
        let Some(key) = bytes
            .get(4..4 + key_len)
            .and_then(|k| std::str::from_utf8(k).ok())
        else {
            return 1;
        };
        let Some(index) = u32_at(4 + key_len) else {
            return 1;
        };
        let Some(data) = bytes.get(8 + key_len..) else {
            return 1;
        };
        let (key, data) = (key.to_owned(), data.to_vec());
        s.engine.add_font(&key, index, data);
        0
    })
}

/// Declares whether the faces added carry outlines (1) or are subsets (0).
#[unsafe(no_mangle)]
pub extern "C" fn pm_fonts_outlines(outlines: u32) {
    with(|s| s.engine.set_font_outlines(outlines != 0))
}

/// The editor renderer's font cache seeds (JSON, main's
/// `engine-fonts:seeds`). Returns 0 unchanged, 1 changed (text lays out
/// again), 2 malformed (the reason is in the output buffer).
#[unsafe(no_mangle)]
pub extern "C" fn pm_fonts_seeds(len: usize) -> u32 {
    with(|s| {
        let bytes = input(s, len).to_vec();
        match s.engine.set_font_seeds(&bytes) {
            Ok(false) => 0,
            Ok(true) => 1,
            Err(e) => {
                reply(s, &e);
                2
            }
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pm_heap_live() -> f64 {
    LIVE.load(Ordering::Relaxed) as f64
}

#[unsafe(no_mangle)]
pub extern "C" fn pm_heap_peak() -> f64 {
    PEAK.load(Ordering::Relaxed) as f64
}
