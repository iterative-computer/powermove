//! Ultra-small standalone `#![no_std]` + `alloc` Powermove 3D agent modeling CLI (`pm-forge`).
//! Uses a coalescing mmap allocator and links directly to the system runtime.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::{self, copy_nonoverlapping};
use pm_modeling_core::dsl::eval_dsl_cli;

// With no_std the linker does not receive the usual system libraries.
#[cfg_attr(target_vendor = "apple", link(name = "System"))]
#[cfg_attr(not(target_vendor = "apple"), link(name = "c"))]
#[cfg_attr(not(target_vendor = "apple"), link(name = "m"))]
unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
    fn open(path: *const u8, oflag: i32, ...) -> i32;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
    fn close(fd: i32) -> i32;
    fn exit(code: i32) -> !;
}

const O_RDONLY: i32 = 0;
#[cfg(target_os = "macos")]
const O_WRONLY_CREAT_TRUNC: i32 = 0x0601;
#[cfg(not(target_os = "macos"))]
const O_WRONLY_CREAT_TRUNC: i32 = 0x0241;

const PROT_RW: i32 = 3;
#[cfg(target_os = "macos")]
const MAP_PRIV_ANON: i32 = 0x1002;
#[cfg(not(target_os = "macos"))]
const MAP_PRIV_ANON: i32 = 0x0022;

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

struct ArenaState {
    base: *mut u8,
    top: usize,
    last_size: usize,
    free_head: *mut Hdr,
}

impl ArenaState {
    const fn new() -> Self {
        Self {
            base: ptr::null_mut(),
            top: 0,
            last_size: 0,
            free_head: ptr::null_mut(),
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
    unsafe fn link(&mut self, h: *mut Hdr) {
        let f = unsafe { (h as *mut u8).add(16) as *mut FreeNode };
        let head = self.free_head;
        unsafe {
            (*f).next = head;
            (*f).prev = ptr::null_mut();
            if !head.is_null() {
                (*((head as *mut u8).add(16) as *mut FreeNode)).prev = h;
            }
        }
        self.free_head = h;
    }

    #[inline(always)]
    unsafe fn unlink(&mut self, h: *mut Hdr) {
        let f = unsafe { (h as *mut u8).add(16) as *mut FreeNode };
        unsafe {
            let nxt = (*f).next;
            let prv = (*f).prev;
            if !prv.is_null() {
                (*((prv as *mut u8).add(16) as *mut FreeNode)).next = nxt;
            } else {
                self.free_head = nxt;
            }
            if !nxt.is_null() {
                (*((nxt as *mut u8).add(16) as *mut FreeNode)).prev = prv;
            }
        }
    }

    unsafe fn alloc_bytes(&mut self, size: usize) -> *mut u8 {
        if !unsafe { self.ensure_init() } {
            return ptr::null_mut();
        }
        let total = ((size.max(16) + 15) & !15) + 16;
        // Lowest-address first-fit keeps physical page footprint at theoretical minimum!
        let mut best: *mut Hdr = ptr::null_mut();
        let mut cur = self.free_head;
        while !cur.is_null() {
            let sz = unsafe { (*cur).size_flags & !1 };
            if sz >= total && (best.is_null() || (cur as usize) < (best as usize)) {
                best = cur;
            }
            cur = unsafe { (*((cur as *mut u8).add(16) as *mut FreeNode)).next };
        }
        if !best.is_null() {
            unsafe { self.unlink(best) };
            let sz = unsafe { (*best).size_flags & !1 };
            if sz >= total + 32 {
                let rem_sz = sz - total;
                unsafe {
                    (*best).size_flags = total | 1;
                    let rem = (best as *mut u8).add(total) as *mut Hdr;
                    (*rem).size_flags = rem_sz;
                    (*rem).prev_size = total;
                    let end_off = (rem as usize - self.base as usize) + rem_sz;
                    if end_off < self.top {
                        let after = (rem as *mut u8).add(rem_sz) as *mut Hdr;
                        (*after).prev_size = rem_sz;
                    } else {
                        self.last_size = rem_sz;
                    }
                    self.link(rem);
                }
            } else {
                unsafe { (*best).size_flags = sz | 1 };
            }
            return unsafe { (best as *mut u8).add(16) };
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
        let mut h = unsafe { p.sub(16) as *mut Hdr };
        let mut sz = unsafe { (*h).size_flags & !1 };
        unsafe { (*h).size_flags = sz };
        let h_off = h as usize - self.base as usize;
        // Coalesce forward
        if h_off + sz < self.top {
            let nxt = unsafe { (h as *mut u8).add(sz) as *mut Hdr };
            if unsafe { ((*nxt).size_flags & 1) == 0 } {
                unsafe { self.unlink(nxt) };
                sz += unsafe { (*nxt).size_flags & !1 };
                unsafe { (*h).size_flags = sz };
            }
        }
        // Coalesce backward
        let prev_sz = unsafe { (*h).prev_size };
        if prev_sz != 0 {
            let prv = unsafe { (h as *mut u8).sub(prev_sz) as *mut Hdr };
            if unsafe { ((*prv).size_flags & 1) == 0 } {
                unsafe { self.unlink(prv) };
                sz += unsafe { (*prv).size_flags & !1 };
                h = prv;
                unsafe { (*h).size_flags = sz };
            }
        }
        let new_off = h as usize - self.base as usize;
        if new_off + sz == self.top {
            self.top = new_off;
            self.last_size = unsafe { (*h).prev_size };
        } else {
            let after = unsafe { (h as *mut u8).add(sz) as *mut Hdr };
            unsafe { (*after).prev_size = sz };
            unsafe { self.link(h) };
        }
    }

    unsafe fn realloc_ptr(&mut self, p: *mut u8, old_size: usize, new_size: usize) -> *mut u8 {
        let h = unsafe { p.sub(16) as *mut Hdr };
        let sz = unsafe { (*h).size_flags & !1 };
        let total = ((new_size.max(16) + 15) & !15) + 16;
        if total <= sz {
            return p;
        }
        let h_off = h as usize - self.base as usize;
        if h_off + sz == self.top && h_off + total <= HEAP_CAP {
            self.top = h_off + total;
            unsafe { (*h).size_flags = total | 1 };
            self.last_size = total;
            return p;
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

fn write_glb_chunks(path: &[u8], chunks: &pm_modeling_core::glb::GlbChunks) -> bool {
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
    let ok = write_fd(fd, &hdr)
        && write_fd(fd, &jh)
        && write_fd(fd, &chunks.json)
        && write_fd(fd, &bh)
        && write_fd(fd, &chunks.bin);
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

#[unsafe(no_mangle)]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc < 2 {
        write_fd(2, b"usage: pm-forge <build|eval|inspect> <file.pmm|-> [-o out.glb] [--preview out.png] [--view quad|front|iso] [--size 640] [--raw-glb] [--strict] [--json]\n");
        return 1;
    }

    let mut input: Option<&[u8]> = None;
    let mut out_glb: Option<&[u8]> = None;
    let mut out_png: Option<&[u8]> = None;
    let mut view: &str = "quad";
    let mut size: usize = 640;
    let mut compress = true;
    let mut strict = false;
    let mut json = false;

    let arg = |idx: usize| cstr_slice(unsafe { *argv.add(idx) });
    let n = argc as usize;
    let mut i = 1usize;
    let first = arg(1);
    if first == b"build" || first == b"inspect" || first == b"eval" {
        json = first != b"build";
        i = 2;
    }
    while i < n {
        let a = arg(i);
        if (a == b"-o" || a == b"--out") && i + 1 < n {
            out_glb = Some(arg(i + 1));
            i += 2;
        } else if a == b"--preview" && i + 1 < n {
            out_png = Some(arg(i + 1));
            i += 2;
        } else if a == b"--view" && i + 1 < n {
            if let Ok(v) = core::str::from_utf8(arg(i + 1)) {
                view = v;
            }
            i += 2;
        } else if a == b"--size" && i + 1 < n {
            let s = parse_usize(arg(i + 1));
            if (64..=4096).contains(&s) {
                size = s;
            }
            i += 2;
        } else if a == b"--raw-glb" {
            compress = false;
            i += 1;
        } else if a == b"--strict" {
            strict = true;
            i += 1;
        } else if a == b"--json" {
            json = true;
            i += 1;
        } else {
            if input.is_none() {
                input = Some(a);
            }
            i += 1;
        }
    }

    let Some(in_path) = input else {
        write_fd(2, b"error: missing input .pmm file\n");
        return 1;
    };
    let Some(bytes) = read_file(in_path) else {
        write_fd(2, b"error: failed to read input file\n");
        return 1;
    };
    let Ok(src) = core::str::from_utf8(&bytes) else {
        write_fd(2, b"error: input is not valid UTF-8\n");
        return 1;
    };

    let preview_req = out_png.map(|_| (view, size));
    let (chunks, png, mut rep) = match eval_dsl_cli(src, strict, compress, out_glb.is_some(), preview_req) {
        Ok(v) => v,
        Err(e) => {
            write_fd(2, b"error: ");
            write_fd(2, e.as_bytes());
            write_fd(2, b"\n");
            return 1;
        }
    };

    if let (Some(glb_path), Some(ch)) = (out_glb, chunks.as_ref()) {
        if !write_glb_chunks(glb_path, ch) {
            write_fd(2, b"error: failed to write GLB output\n");
            return 1;
        }
    }
    if let (Some(png_path), Some(data)) = (out_png, png.as_ref()) {
        if !write_file(png_path, data) {
            write_fd(2, b"error: failed to write PNG preview\n");
            return 1;
        }
    }
    if json {
        rep.push('\n');
        write_fd(1, rep.as_bytes());
    }
    0
}
