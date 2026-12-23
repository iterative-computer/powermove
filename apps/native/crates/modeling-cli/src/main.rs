//! Ultra-small standalone `#![no_std]` + `alloc` Powermove 3D agent modeling CLI (`pm-forge`).
//! Uses a coalescing mmap allocator and links directly to the system runtime.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::{self, copy_nonoverlapping};
use pm_modeling_core::{dsl, export, glb};

// With no_std the linker does not receive the usual system libraries.
#[cfg_attr(target_vendor = "apple", link(name = "System"))]
#[cfg_attr(not(target_vendor = "apple"), link(name = "c"))]
#[cfg_attr(not(target_vendor = "apple"), link(name = "m"))]
unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
    fn open(path: *const u8, oflag: i32, ...) -> i32;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
    fn writev(fd: i32, parts: *const IoVec, count: i32) -> isize;
    fn clock_gettime(clock: i32, time: *mut [i64; 2]) -> i32;
    fn close(fd: i32) -> i32;
    fn exit(code: i32) -> !;
    fn fork() -> i32;
    fn pipe(ends: *mut [i32; 2]) -> i32;
    fn sysconf(name: i32) -> isize;
}

#[repr(C)]
struct IoVec {
    base: *const u8,
    len: usize,
}

const O_RDONLY: i32 = 0;
#[cfg(target_os = "macos")]
const O_WRONLY_CREAT_TRUNC: i32 = 0x0601;
#[cfg(not(target_os = "macos"))]
const O_WRONLY_CREAT_TRUNC: i32 = 0x0241;

#[cfg(target_os = "macos")]
const CLOCK_MONOTONIC: i32 = 6;
#[cfg(not(target_os = "macos"))]
const CLOCK_MONOTONIC: i32 = 1;

const PROT_RW: i32 = 3;
#[cfg(target_os = "macos")]
const MAP_PRIV_ANON: i32 = 0x1002;
#[cfg(not(target_os = "macos"))]
const MAP_PRIV_ANON: i32 = 0x0022;

/// The name `sysconf` has for the number of processor cores.
#[cfg(target_os = "macos")]
const CORES: i32 = 58;
#[cfg(not(target_os = "macos"))]
const CORES: i32 = 84;

const HEAP_CAP: usize = 256 * 1024 * 1024; // 256 MiB virtual reservation (0 physical RAM until touched)

#[repr(C)]
struct Hdr {
    size_flags: usize, // bit 0 = USED; upper bits = total block size incl. 16-byte Hdr
    prev_size: usize,
}

#[repr(C)]
struct FreeNode {
    next: *mut Hdr,
    prev: *mut Hdr,
}

/// Free blocks are kept in lists by size: four lists per power of two.
const BINS: usize = 28 * 4;

struct ArenaState {
    base: *mut u8,
    top: usize,
    last_size: usize,
    bins: [*mut Hdr; BINS],
    /// One bit per list that has a block in it.
    filled: [u64; 2],
}

/// The list a block of `size` bytes belongs to. Sizes in a list are at least
/// `2^k (1 + j / 4)` and less than the next step.
#[inline(always)]
fn bin_of(size: usize) -> usize {
    let k = (usize::BITS - 1 - size.leading_zeros()) as usize;
    ((k - 5) * 4 + ((size >> (k - 2)) & 3)).min(BINS - 1)
}

impl ArenaState {
    const fn new() -> Self {
        Self {
            base: ptr::null_mut(),
            top: 0,
            last_size: 0,
            bins: [ptr::null_mut(); BINS],
            filled: [0; 2],
        }
    }

    #[inline(always)]
    unsafe fn ensure_init(&mut self) -> bool {
        if !self.base.is_null() {
            return true;
        }
        let p = unsafe { mmap(ptr::null_mut(), HEAP_CAP, PROT_RW, MAP_PRIV_ANON, -1, 0) };
        if p.is_null() || (p as isize) == -1 {
            return false;
        }
        self.base = p;
        true
    }

    #[inline(always)]
    unsafe fn node(h: *mut Hdr) -> *mut FreeNode {
        unsafe { (h as *mut u8).add(16) as *mut FreeNode }
    }

    #[inline(always)]
    unsafe fn link(&mut self, h: *mut Hdr) {
        let bin = bin_of(unsafe { (*h).size_flags & !1 });
        let head = self.bins[bin];
        unsafe {
            (*Self::node(h)).next = head;
            (*Self::node(h)).prev = ptr::null_mut();
            if !head.is_null() {
                (*Self::node(head)).prev = h;
            }
        }
        self.bins[bin] = h;
        self.filled[bin / 64] |= 1 << (bin % 64);
    }

    /// Takes a block out of its list. Its size must not have changed since `link`.
    #[inline(always)]
    unsafe fn unlink(&mut self, h: *mut Hdr) {
        unsafe {
            let (next, prev) = ((*Self::node(h)).next, (*Self::node(h)).prev);
            if !next.is_null() {
                (*Self::node(next)).prev = prev;
            }
            if !prev.is_null() {
                (*Self::node(prev)).next = next;
            } else {
                let bin = bin_of((*h).size_flags & !1);
                self.bins[bin] = next;
                if next.is_null() {
                    self.filled[bin / 64] &= !(1 << (bin % 64));
                }
            }
        }
    }

    /// A free block of at least `total` bytes, from the closest size there is.
    #[inline(always)]
    unsafe fn fit(&self, total: usize) -> *mut Hdr {
        let bin = bin_of(total);
        // Blocks in the same list may still be too small, so look at a few.
        let mut h = self.bins[bin];
        for _ in 0..8 {
            if h.is_null() {
                break;
            }
            if unsafe { (*h).size_flags & !1 } >= total {
                return h;
            }
            h = unsafe { (*Self::node(h)).next };
        }
        let mut w = (bin + 1) / 64;
        if w >= self.filled.len() {
            return ptr::null_mut();
        }
        let mut bits = self.filled[w] & (!0u64 << ((bin + 1) % 64));
        loop {
            if bits != 0 {
                return self.bins[w * 64 + bits.trailing_zeros() as usize];
            }
            w += 1;
            if w >= self.filled.len() {
                return ptr::null_mut();
            }
            bits = self.filled[w];
        }
    }

    /// Gives back what a used block of `size` bytes has beyond `total`.
    #[inline(always)]
    unsafe fn trim(&mut self, h: *mut Hdr, size: usize, total: usize) {
        if size < total + 32 {
            unsafe { (*h).size_flags = size | 1 };
            return;
        }
        let rest = size - total;
        unsafe {
            (*h).size_flags = total | 1;
            let r = (h as *mut u8).add(total) as *mut Hdr;
            (*r).size_flags = rest;
            (*r).prev_size = total;
            // A free block never ends at the top, so there is one after it.
            (*((r as *mut u8).add(rest) as *mut Hdr)).prev_size = rest;
            self.link(r);
        }
    }

    unsafe fn alloc_bytes(&mut self, size: usize) -> *mut u8 {
        if !unsafe { self.ensure_init() } || size > HEAP_CAP {
            return ptr::null_mut();
        }
        let total = ((size.max(16) + 15) & !15) + 16;
        let h = unsafe { self.fit(total) };
        if !h.is_null() {
            unsafe {
                self.unlink(h);
                self.trim(h, (*h).size_flags & !1, total);
                return (h as *mut u8).add(16);
            }
        }
        if self.top + total > HEAP_CAP {
            return ptr::null_mut();
        }
        let h = unsafe { self.base.add(self.top) as *mut Hdr };
        unsafe {
            (*h).size_flags = total | 1;
            (*h).prev_size = self.last_size;
        }
        self.top += total;
        self.last_size = total;
        unsafe { (h as *mut u8).add(16) }
    }

    unsafe fn dealloc_ptr(&mut self, p: *mut u8) {
        if p.is_null() {
            return;
        }
        unsafe {
            let mut h = p.sub(16) as *mut Hdr;
            let mut size = (*h).size_flags & !1;
            // Join with the free neighbours on both sides.
            if h as usize - self.base as usize + size < self.top {
                let next = (h as *mut u8).add(size) as *mut Hdr;
                if (*next).size_flags & 1 == 0 {
                    self.unlink(next);
                    size += (*next).size_flags;
                }
            }
            let before = (*h).prev_size;
            if before != 0 {
                let prev = (h as *mut u8).sub(before) as *mut Hdr;
                if (*prev).size_flags & 1 == 0 {
                    self.unlink(prev);
                    size += before;
                    h = prev;
                }
            }
            (*h).size_flags = size;
            let at = h as usize - self.base as usize;
            if at + size == self.top {
                self.top = at;
                self.last_size = (*h).prev_size;
            } else {
                (*((h as *mut u8).add(size) as *mut Hdr)).prev_size = size;
                self.link(h);
            }
        }
    }

    unsafe fn realloc_ptr(&mut self, p: *mut u8, old_size: usize, new_size: usize) -> *mut u8 {
        if new_size > HEAP_CAP {
            return ptr::null_mut();
        }
        let h = unsafe { p.sub(16) as *mut Hdr };
        let size = unsafe { (*h).size_flags & !1 };
        let total = ((new_size.max(16) + 15) & !15) + 16;
        if total <= size {
            return p;
        }
        let at = h as usize - self.base as usize;
        if at + size == self.top {
            if at + total <= HEAP_CAP {
                self.top = at + total;
                unsafe { (*h).size_flags = total | 1 };
                self.last_size = total;
                return p;
            }
        } else {
            unsafe {
                // Grow into the block after this one if it is free and big enough.
                let next = (h as *mut u8).add(size) as *mut Hdr;
                let joined = size + (*next).size_flags;
                if (*next).size_flags & 1 == 0 && joined >= total {
                    self.unlink(next);
                    (*((h as *mut u8).add(joined) as *mut Hdr)).prev_size = joined;
                    self.trim(h, joined, total);
                    return p;
                }
            }
        }
        let np = unsafe { self.alloc_bytes(new_size) };
        if !np.is_null() {
            unsafe {
                copy_nonoverlapping(p, np, old_size.min(new_size));
                self.dealloc_ptr(p);
            }
        }
        np
    }
}

struct ArenaAlloc(UnsafeCell<ArenaState>);
unsafe impl Sync for ArenaAlloc {}

unsafe impl GlobalAlloc for ArenaAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { (*self.0.get()).alloc_bytes(layout.size()) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        unsafe { (*self.0.get()).dealloc_ptr(ptr) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe { (*self.0.get()).realloc_ptr(ptr, layout.size(), new_size) }
    }
}

#[global_allocator]
static ALLOC: ArenaAlloc = ArenaAlloc(UnsafeCell::new(ArenaState::new()));

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    write_fd(2, b"pm-forge: internal error\n");
    unsafe { exit(2) }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}

fn write_fd(fd: i32, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        let n = unsafe { write(fd, data.as_ptr(), data.len()) };
        if n <= 0 {
            return false;
        }
        data = &data[n as usize..];
    }
    true
}

/// Writes several pieces with one call where the system takes them all at once.
fn write_all(fd: i32, parts: &[&[u8]; 5]) -> bool {
    let list = parts.map(|p| IoVec { base: p.as_ptr(), len: p.len() });
    let mut done = unsafe { writev(fd, list.as_ptr(), list.len() as i32) }.max(0) as usize;
    parts.iter().all(|p| {
        let skip = done.min(p.len());
        done -= skip;
        write_fd(fd, &p[skip..])
    })
}

fn cstr_slice<'a>(ptr: *const u8) -> &'a [u8] {
    let mut len = 0;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        core::slice::from_raw_parts(ptr, len)
    }
}

fn read_all_fd(fd: i32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let n = unsafe { read(fd, chunk.as_mut_ptr(), chunk.len()) };
        if n <= 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n as usize]);
    }
    buf
}

fn open_path(path: &[u8], flags: i32) -> i32 {
    let mut z = [0u8; 512];
    if path.len() < z.len() {
        z[..path.len()].copy_from_slice(path);
        unsafe { open(z.as_ptr(), flags, 0o644u32) }
    } else {
        let mut v = Vec::with_capacity(path.len() + 1);
        v.extend_from_slice(path);
        v.push(0);
        unsafe { open(v.as_ptr(), flags, 0o644u32) }
    }
}

fn read_file(path: &[u8]) -> Option<Vec<u8>> {
    if path == b"-" {
        return Some(read_all_fd(0));
    }
    let fd = open_path(path, O_RDONLY);
    if fd < 0 {
        return None;
    }
    let data = read_all_fd(fd);
    unsafe { close(fd) };
    Some(data)
}

fn write_glb_chunks(path: &[u8], chunks: &glb::GlbChunks) -> bool {
    let fd = open_path(path, O_WRONLY_CREAT_TRUNC);
    if fd < 0 {
        return false;
    }
    let hdr = chunks.header_bytes();
    let mut jh = [0u8; 8];
    jh[0..4].copy_from_slice(&(chunks.json.len() as u32).to_le_bytes());
    jh[4..8].copy_from_slice(&0x4E4F_534Au32.to_le_bytes());
    let mut bh = [0u8; 8];
    bh[0..4].copy_from_slice(&(chunks.bin.len() as u32).to_le_bytes());
    bh[4..8].copy_from_slice(&0x004E_4942u32.to_le_bytes());
    let parts: [&[u8]; 5] = [&hdr, &jh, &chunks.json, &bh, &chunks.bin];
    let ok = write_all(fd, &parts);
    unsafe { close(fd) };
    ok
}

fn write_file(path: &[u8], data: &[u8]) -> bool {
    let fd = open_path(path, O_WRONLY_CREAT_TRUNC);
    if fd < 0 {
        return false;
    }
    let ok = write_fd(fd, data);
    unsafe { close(fd) };
    ok
}

fn parse_usize(b: &[u8]) -> usize {
    let mut v = 0usize;
    for &c in b {
        if c.is_ascii_digit() {
            v = v * 10 + (c - b'0') as usize;
        }
    }
    v
}

const USAGE: &[u8] = b"\
usage: pm-forge build file.pmm... [-o out.glb|out.stl|out.3mf|out.obj|folder/] [--preview out.png]
  build    build and check each file ('-' reads standard input) and print one line for it
  eval     the same, printing JSON
  spec     print the language guide
  --parts          also print each part's place, volume and holes
  --view V         quad (default) front right left back top iso
  --size N         preview size in pixels, 640
  --raw-glb        GLB without compression
  --strict         check every part for faces that cross
";

struct Options<'a> {
    out: Option<&'a [u8]>,
    png: Option<&'a [u8]>,
    view: &'a str,
    size: usize,
    compress: bool,
    strict: bool,
    json: bool,
    parts: bool,
    many: bool,
}

/// What building one file has to say, kept until it is that file's turn.
#[derive(Default)]
struct Said {
    out: Vec<u8>,
    err: Vec<u8>,
}

impl Said {
    /// Note a problem with a file. Returns `false`.
    fn complain(&mut self, o: &Options, path: &[u8], msg: &[u8]) -> bool {
        self.note(o, path, b"error: ", msg)
    }

    fn note(&mut self, o: &Options, path: &[u8], kind: &[u8], msg: &[u8]) -> bool {
        self.err.extend_from_slice(kind);
        if o.many {
            self.err.extend_from_slice(path);
            self.err.push(b':');
        }
        self.err.extend_from_slice(msg);
        self.err.push(b'\n');
        false
    }

    fn print(&self) {
        write_fd(2, &self.err);
        write_fd(1, &self.out);
    }
}

fn now() -> f64 {
    let mut t = [0i64; 2];
    unsafe { clock_gettime(CLOCK_MONOTONIC, &mut t) };
    t[0] as f64 * 1e3 + t[1] as f64 * 1e-6
}

/// `folder/` and `a/name.pmm` give `folder/name.glb`.
fn target(out: &[u8], input: &[u8]) -> Vec<u8> {
    let mut v = out.to_vec();
    if out.ends_with(b"/") {
        let name = input.rsplit(|&c| c == b'/').next().unwrap_or(input);
        let stem = name.iter().rposition(|&c| c == b'.').filter(|&i| i > 0).unwrap_or(name.len());
        v.extend_from_slice(&name[..stem]);
        v.extend_from_slice(b".glb");
    }
    v
}

fn run(path: &[u8], o: &Options, said: &mut Said) -> bool {
    let start = now();
    let Some(bytes) = read_file(path) else {
        return said.complain(o, path, b"failed to read input file");
    };
    let Ok(src) = core::str::from_utf8(&bytes) else {
        return said.complain(o, path, b"input is not valid UTF-8");
    };
    let out = o.out.map(|out| target(out, path));
    let write: Option<fn(&dsl::BuiltScene) -> Vec<u8>> = match out.as_deref() {
        Some(p) if p.ends_with(b".stl") => Some(export::stl),
        Some(p) if p.ends_with(b".3mf") => Some(export::three_mf),
        Some(p) if p.ends_with(b".obj") => Some(export::obj),
        _ => None,
    };
    let glb = (out.is_some() && write.is_none()).then_some(o.compress);
    let (scene, chunks) = match dsl::build(src, o.strict, glb, write.is_some() || o.png.is_some()) {
        Ok(v) => v,
        Err(e) => return said.complain(o, path, e.describe(src).as_bytes()),
    };
    if let Some(out) = &out {
        let ok = match (&chunks, write) {
            (Some(c), _) => write_glb_chunks(out, c),
            (_, Some(write)) => write_file(out, &write(&scene)),
            _ => false,
        };
        if !ok {
            return said.complain(o, path, b"failed to write the model");
        }
    }
    if let Some(png) = o.png {
        match scene.preview_png(o.view, o.size) {
            Ok(data) if write_file(png, &data) => {}
            Ok(_) => return said.complain(o, path, b"failed to write PNG preview"),
            Err(e) => return said.complain(o, path, e.as_bytes()),
        }
    }
    for w in &scene.warnings {
        said.note(o, path, b"warning: ", w.describe(src).as_bytes());
    }
    let mut s = match (o.json, o.parts) {
        (true, _) => scene.to_report_json(),
        // The only part's own line already says how big the model is.
        (_, true) if scene.parts.len() == 1 => Default::default(),
        _ => scene.summary(),
    };
    if o.parts {
        if !s.is_empty() {
            s.push('\n');
        }
        s.push_str(&scene.part_lines());
        if !o.json && scene.parts.len() == 1 {
            s.pop();
            s.push_str(", ");
            glb::push_usize(&mut s, scene.total_triangles);
            s.push_str(" triangles,");
            s.push_str(scene.unit());
            s.push('\n');
        }
    } else {
        if !o.json {
            s.push_str(", ");
            glb::push_f64(&mut s, ((now() - start) * 100.0) as u64 as f64 / 100.0);
            s.push_str(" ms");
        }
        s.push('\n');
    }
    if o.many {
        said.out.extend_from_slice(path);
        said.out.extend_from_slice(b": ");
    }
    said.out.extend_from_slice(s.as_bytes());
    true
}

/// Read exactly as much as `buf` holds.
fn read_exact(fd: i32, mut buf: &mut [u8]) -> bool {
    while !buf.is_empty() {
        let n = unsafe { read(fd, buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            return false;
        }
        buf = &mut buf[n as usize..];
    }
    true
}

/// Start a process that builds every `step`th file from `first` on. Returns the
/// pipe with its reports, or `None` when the system has no process to spare.
fn worker(inputs: &[&[u8]], o: &Options, first: usize, step: usize) -> Option<i32> {
    let mut ends = [0i32; 2];
    if unsafe { pipe(&mut ends) } != 0 {
        return None;
    }
    let child = unsafe { fork() };
    if child != 0 {
        unsafe { close(ends[1]) };
        if child < 0 {
            unsafe { close(ends[0]) };
            return None;
        }
        return Some(ends[0]);
    }
    for path in inputs.iter().skip(first).step_by(step) {
        let mut said = Said::default();
        let ok = run(path, o, &mut said);
        let head = [ok as u32, said.out.len() as u32, said.err.len() as u32].map(u32::to_ne_bytes);
        if !(write_fd(ends[1], head.as_flattened()) && write_fd(ends[1], &said.out) && write_fd(ends[1], &said.err)) {
            break;
        }
    }
    unsafe { exit(0) }
}

/// Build all files, several at a time, and report on them in order.
fn run_all(inputs: &[&[u8]], o: &Options) -> bool {
    let cores = unsafe { sysconf(CORES) }.clamp(1, 8) as usize;
    let step = if inputs.contains(&&b"-"[..]) { 1 } else { cores.min(inputs.len() / 3).max(1) };
    let mut pipes: Vec<Option<i32>> = Vec::new();
    if step > 1 {
        pipes.extend((0..step).map(|k| worker(inputs, o, k, step)));
    }
    let mut good = true;
    for (i, path) in inputs.iter().enumerate() {
        let mut said = Said::default();
        good &= match pipes.get(i % step).copied().flatten() {
            None => run(path, o, &mut said),
            Some(fd) => {
                let mut head = [[0u8; 4]; 3];
                let mut whole = read_exact(fd, head.as_flattened_mut());
                let [ok, out, err] = head.map(u32::from_ne_bytes);
                said.out.resize(out as usize, 0);
                said.err.resize(err as usize, 0);
                whole = whole && read_exact(fd, &mut said.out) && read_exact(fd, &mut said.err);
                if whole { ok != 0 } else { said.complain(o, path, b"internal error") }
            }
        };
        said.print();
    }
    good
}

#[unsafe(no_mangle)]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let arg = |idx: usize| cstr_slice(unsafe { *argv.add(idx) });
    let n = argc as usize;
    if n < 2 {
        write_fd(2, USAGE);
        return 1;
    }
    let mut o = Options {
        out: None,
        png: None,
        view: "quad",
        size: 640,
        compress: true,
        strict: false,
        json: false,
        parts: false,
        many: false,
    };
    let mut inputs: Vec<&[u8]> = Vec::new();
    let mut i = 2;
    match arg(1) {
        b"build" => {}
        b"eval" | b"inspect" => o.json = true,
        b"spec" => {
            write_fd(1, include_bytes!("spec.txt"));
            return 0;
        }
        b"help" | b"-h" | b"--help" => {
            write_fd(1, USAGE);
            return 0;
        }
        _ => i = 1,
    }
    while i < n {
        let a = arg(i);
        i += 1;
        let takes_value = matches!(a, b"-o" | b"--out" | b"--preview" | b"--view" | b"--size");
        if takes_value && i >= n {
            write_fd(2, b"error: ");
            write_fd(2, a);
            write_fd(2, b" needs a value\n");
            return 1;
        }
        match a {
            b"-o" | b"--out" => o.out = Some(arg(i)),
            b"--preview" => o.png = Some(arg(i)),
            b"--view" => o.view = core::str::from_utf8(arg(i)).unwrap_or(""),
            b"--size" => o.size = parse_usize(arg(i)).clamp(64, 4096),
            b"--raw-glb" => o.compress = false,
            b"--strict" => o.strict = true,
            b"--json" => o.json = true,
            b"--parts" => o.parts = true,
            _ if a.starts_with(b"--") => {
                write_fd(2, b"error: unknown option ");
                write_fd(2, a);
                write_fd(2, b"\n");
                return 1;
            }
            _ => inputs.push(a),
        }
        i += takes_value as usize;
    }
    o.many = inputs.len() > 1;
    if inputs.is_empty() {
        write_fd(2, b"error: missing input .pmm file\n");
        return 1;
    }
    if o.many && (o.png.is_some() || o.out.is_some_and(|p| !p.ends_with(b"/"))) {
        write_fd(2, b"error: several files need -o folder/ and take no --preview\n");
        return 1;
    }
    !run_all(&inputs, &o) as i32
}
