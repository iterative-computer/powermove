//! Powermove P-HOT-STATE: a hot patch keeps the running app's state.
//!
//! A patch is a dylib with its own copy of every crate it recompiled, and so of
//! their statics and thread-locals, back at their initial values. New code would
//! then read an Objective-C class's ivar offsets as zero, or find none of the
//! windows it opened. Here, before any patched function can run:
//!
//! - a thread-local of the patch is pointed at the storage of the one it
//!   replaces, which both then share;
//! - a static gets the bytes of the one it replaces. What it points to then has
//!   two owners, and code from before the patch that still runs (a task, a
//!   timer) keeps using the old one. So this is only for what the linker could
//!   not give the patch the app's own static for (`tools/dev-ui-bin/cc`): one
//!   whose type changed, or that an earlier patch brought in. It says so, and
//!   the app is best restarted.
//!
//! Development builds only (`hot-patching` with debug assertions).

use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
use std::{
    collections::HashMap,
    ffi::{CString, c_char, c_int, c_void},
    os::unix::ffi::OsStrExt as _,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};
use subsecond::JumpTable;

use crate::ForegroundExecutor;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Static,
    ThreadLocal,
}

#[derive(Clone, Copy)]
struct Variable {
    kind: Kind,
    /// In the file until `Image::place` makes it the one in memory.
    address: usize,
    /// Up to the next symbol, so padding may be counted in.
    size: usize,
}

struct Image {
    variables: HashMap<String, Variable>,
    /// Where `main` is in the file.
    main: usize,
    /// What a patch takes from the app's crates it did not recompile, at the
    /// addresses it expects them.
    expected: Vec<(String, usize)>,
}

fn read(path: &Path) -> anyhow::Result<Image> {
    let file = std::fs::File::open(path)?;
    // SAFETY: the linker replaces these files, it never writes into one.
    let bytes = unsafe { memmap2::Mmap::map(&file)? };
    let file = object::File::parse(&*bytes)?;
    let mut sections = HashMap::new();
    for section in file.sections() {
        let kind = match section.name()? {
            "__data" | "__bss" | "__common" => Kind::Static,
            "__thread_vars" => Kind::ThreadLocal,
            _ => continue,
        };
        let end = (section.address() + section.size()) as usize;
        sections.insert(section.index(), (kind, end));
    }
    let mut main = None;
    let mut found = Vec::new();
    let mut expected = Vec::new();
    for symbol in file.symbols() {
        if symbol.name_bytes()? == b"_main" {
            main = Some(symbol.address() as usize);
        }
        if symbol.section() == object::SymbolSection::Absolute {
            expected.push((symbol.name()?.to_owned(), symbol.address() as usize));
        }
        let Some(&(kind, end)) = symbol.section_index().and_then(|i| sections.get(&i)) else {
            continue;
        };
        found.push((symbol.address() as usize, kind, end, symbol.name()?));
    }
    found.sort_unstable_by_key(|(address, ..)| *address);
    let mut variables = HashMap::with_capacity(found.len());
    let mut ambiguous = vec!["__dyld_private"];
    let mut next = usize::MAX;
    let mut following = usize::MAX;
    for (address, kind, end, name) in found.into_iter().rev() {
        // Names that share an address share its size.
        if address != following {
            next = following;
            following = address;
        }
        let variable = Variable {
            kind,
            address,
            size: next.min(end) - address,
        };
        if variables.insert(name.to_owned(), variable).is_some() {
            ambiguous.push(name);
        }
    }
    for name in ambiguous {
        variables.remove(name);
    }
    Ok(Image {
        variables,
        main: main.ok_or_else(|| anyhow::anyhow!("{} has no main", path.display()))?,
        expected,
    })
}

impl Image {
    /// Moves the variables from the file to memory, where its `main` is at `main`.
    fn place(&mut self, main: usize) {
        for variable in self.variables.values_mut() {
            variable.address = variable.address - self.main + main;
        }
    }
}

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}
const RTLD_NOW: c_int = 2;

/// What a thread-local's descriptor calls for its address (`tlv_get_addr`'s
/// convention: the descriptor in, the address out, every other register kept).
/// The descriptor's second word is the one it stands in for.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn forward_thread_local() {
    core::arch::naked_asm!("ldr x0, [x0, #8]", "ldr x16, [x0]", "br x16")
}
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn forward_thread_local() {
    core::arch::naked_asm!(
        "push rdi",
        "mov rdi, [rdi + 8]",
        "call [rdi]",
        "pop rdi",
        "ret"
    )
}

static TAKEN: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn taken() -> usize {
    TAKEN.load(Ordering::Relaxed)
}

/// The newest copy of every variable: the app's own, then each patch's.
struct State(HashMap<String, Variable>);

/// A loaded patch whose state is not carried over yet.
struct Patch {
    table: JumpTable,
    image: Image,
}

impl State {
    /// Loads the patch. Reading the symbols takes a while: off the main thread.
    fn load(table: JumpTable) -> anyhow::Result<Patch> {
        let mut image = read(&table.lib)?;
        let path = CString::new(table.lib.as_os_str().as_bytes())?;
        // SAFETY: the development server built this dylib for this process.
        let main = unsafe {
            let library = dlopen(path.as_ptr(), RTLD_NOW);
            anyhow::ensure!(!library.is_null(), "cannot load {}", table.lib.display());
            dlsym(library, c"main".as_ptr()) as usize
        };
        anyhow::ensure!(main != 0, "the patch exports no main");
        image.place(main);
        Ok(Patch { table, image })
    }

    /// The app's own variables, before its first patch.
    fn of_app() -> anyhow::Result<Self> {
        let mut image = read(&std::env::current_exe()?)?;
        image.place(subsecond::aslr_reference());
        Ok(Self(image.variables))
    }

    /// Carries the state over and switches to the patched functions.
    ///
    /// # Safety
    /// On the main thread, between events, with a patch made for this process.
    unsafe fn apply(&mut self, patch: Patch) -> anyhow::Result<()> {
        // A file saved during a full rebuild is patched as the new app starts,
        // before the server knows where that one is loaded: the patch would
        // call into the addresses of the app that quit.
        let mut known = patch.image.expected.iter().filter_map(|(name, address)| {
            self.0.get(name).map(|live| live.address == *address)
        });
        if let Some(first) = known.next()
            && !first
            && !known.any(|here| here)
        {
            anyhow::bail!("it was made for the app before the restart, save the file again");
        }
        let mut copied = 0;
        for (name, new) in patch.image.variables {
            if let Some(old) = self.0.get(&name).filter(|old| old.kind == new.kind) {
                // SAFETY: both are live variables of one name and type, in
                // writable sections; `new` is unused so far.
                unsafe {
                    match new.kind {
                        Kind::ThreadLocal => {
                            let descriptor = new.address as *mut usize;
                            descriptor.add(1).write(old.address);
                            descriptor.write(forward_thread_local as *const () as usize);
                        }
                        Kind::Static => {
                            copied += 1;
                            std::ptr::copy_nonoverlapping(
                                old.address as *const u8,
                                new.address as *mut u8,
                                old.size.min(new.size),
                            )
                        }
                    }
                }
            }
            self.0.insert(name, new);
        }
        if copied > 0 {
            eprintln!(
                "Hot patch: {copied} statics are new or changed and were copied. Press r if the app misbehaves."
            );
        }
        // Before the switch, which redraws the windows.
        TAKEN.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as above; the library is loaded already.
        unsafe { subsecond::apply_patch(patch.table) }?;
        Ok(())
    }
}

/// Receives the patches of the development server (`dx serve --hot-patch`) for
/// as long as the app runs. Without one, this does nothing.
pub(crate) fn connect(foreground: &ForegroundExecutor) {
    let (patches, received) = async_channel::unbounded();
    // Read now: a full rebuild replaces the file.
    let state = thread::spawn(State::of_app);
    dioxus_devtools::connect(move |message| {
        let dioxus_devtools::DevserverMsg::HotReload(message) = message else {
            return;
        };
        if message.for_pid != Some(std::process::id()) {
            return;
        }
        if let Some(table) = message.jump_table {
            let _ = patches.try_send(State::load(table));
        }
    });
    foreground
        .spawn(async move {
            let mut state = Some(state);
            let mut current = None;
            while let Ok(patch) = received.recv().await {
                if let Some(reading) = state.take() {
                    current = reading.join().ok().and_then(Result::ok);
                }
                let applied = match (&mut current, patch) {
                    (_, Err(error)) => Err(error),
                    (None, _) => Err(anyhow::anyhow!("the app's own symbols cannot be read")),
                    // SAFETY: the main thread's executor, between two events.
                    (Some(state), Ok(patch)) => {
                        unsafe { state.apply(patch) }
                    }
                };
                if let Err(error) = applied {
                    eprintln!("Hot patch not taken: {error:#}");
                }
            }
        })
        .detach();
}
