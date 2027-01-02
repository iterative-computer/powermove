//! The app's folder and the one beside it, where the next version waits.
//!
//! ```text
//! Apps/Powermove                   the app, wherever the person put it
//! Apps/.Powermove-update/next      the next version, or after the exchange the one before
//! Apps/.Powermove-update/refused   the version that didn't start here
//! ```
//!
//! The two are exchanged in one step of the file system (`RENAME_EXCHANGE`),
//! so the app's path always holds a whole version. A file system without that
//! step gets no updates this way: between two renames the path would hold
//! nothing, and then nothing could start to mend it.
//!
//! A version put in place has [`TRIAL`] in it until it has shown a window. The
//! launcher (`packaging/linux/powermove-native`) writes its starts there, and
//! when it finds one that died, has the version before take its place back.
use crate::{Error, Result, feed::Offer, number, package};
use std::{
    ffi::{CString, OsString},
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd as _,
        unix::{ffi::OsStrExt as _, fs::{DirBuilderExt as _, MetadataExt as _}, process::CommandExt as _},
    },
    path::{Path, PathBuf},
};

/// In a version that was put in place and hasn't shown a window yet.
const TRIAL: &str = ".trial";
/// The launcher's word to the version before.
pub const PUT_BACK: &str = "--put-back";
const LAUNCHER: &str = "bin/powermove-native";
/// What the app's program is started with when it isn't the app: an agent's
/// tools, a request's drawing, tools over a socket, a job (an export, or the
/// one kept ready for the next look) of an app or one of these, and the sandbox
/// of an agent's command. The launcher has the same list.
const HELPERS: [&str; 5] =
    ["--powermove-mcp", "--draw-request", "--listen", "--engine-job", "--sandboxed-command"];

/// Why this folder can't be replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixed {
    /// It, or the folder it is in, isn't the person's to change.
    NotTheirs,
    /// Something that isn't Powermove's is in it, which would be lost.
    Shared,
    /// Its file system can't exchange two folders.
    NoExchange,
    /// Another Powermove from this folder sees to it.
    Busy,
}

/// The folder of the app that is running.
#[derive(Clone, Debug)]
pub struct Folder {
    root: PathBuf,
    aside: PathBuf,
}
impl Folder {
    /// The packaged folder the running app is in.
    pub fn here() -> Option<Self> {
        let program = std::env::current_exe().ok()?;
        Self::at(program.parent()?.parent()?)
    }
    pub fn at(root: &Path) -> Option<Self> {
        package::info(root)?;
        let name = root.file_name()?.to_str()?;
        // The version before, running from beside the app (`put_back`).
        if root.parent().is_some_and(|parent| name == "next" && beside(parent).is_some()) {
            return None;
        }
        Some(Self { root: root.to_owned(), aside: root.with_file_name(format!(".{name}-update")) })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// Where the next version is unpacked and waits.
    pub fn next(&self) -> PathBuf {
        self.aside.join("next")
    }

    /// Makes the place for the next version, and holds it against any other
    /// process until the answer is dropped. What an earlier try left half done
    /// goes; a whole next version stays.
    pub fn claim(&self) -> std::result::Result<Claim, Fixed> {
        let parent = self.root.parent().ok_or(Fixed::NotTheirs)?;
        let (own, around) = (fs::metadata(&self.root), fs::metadata(parent));
        let (Ok(own), Ok(around)) = (own, around) else { return Err(Fixed::NotTheirs) };
        // SAFETY: takes nothing and cannot fail.
        let me = unsafe { libc::geteuid() };
        if own.uid() != me || own.dev() != around.dev() || !writable(&self.root) || !writable(parent) {
            return Err(Fixed::NotTheirs);
        }
        if !self.only_ours() {
            return Err(Fixed::Shared);
        }
        match fs::DirBuilder::new().mode(0o700).create(&self.aside) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(Fixed::NotTheirs),
            _ => {}
        }
        let lock = File::options().create(true).truncate(false).write(true).open(self.aside.join("lock"));
        let lock = lock.map_err(|_| Fixed::NotTheirs)?;
        lock.try_lock().map_err(|_| Fixed::Busy)?;
        let claim = Claim { folder: self.clone(), _lock: lock };
        claim.tidy();
        if !claim.exchanges() {
            return Err(Fixed::NoExchange);
        }
        Ok(claim)
    }
    /// Whether everything at the top of the app's folder came with it. A
    /// person may have put a project there, and the whole folder is replaced.
    fn only_ours(&self) -> bool {
        let Ok(entries) = fs::read_dir(&self.root) else { return false };
        entries.flatten().all(|entry| {
            let name = entry.file_name();
            matches!(name.to_str(), Some("bin" | "lib" | "share" | "control" | "install-desktop" | "README.txt" | TRIAL))
                // What a file manager keeps about a folder it showed.
                || name == ".directory"
        })
    }

    /// The running version has shown its window: it stays.
    pub fn started(&self) {
        let _ = fs::remove_file(self.root.join(TRIAL));
    }
    /// Whether the running version was just put here and hasn't shown a window.
    pub fn on_trial(&self) -> bool {
        self.root.join(TRIAL).exists()
    }
    /// The version that was put here and didn't start.
    pub fn refused(&self) -> Option<String> {
        fs::read_to_string(self.aside.join("refused")).ok()
    }
}

/// The right to change what lies beside the app.
#[derive(Debug)]
pub struct Claim {
    folder: Folder,
    _lock: File,
}
impl Claim {
    pub fn folder(&self) -> &Folder {
        &self.folder
    }
    /// The whole next version that waits, if it is newer than `current`.
    pub fn waiting(&self, current: &str) -> Option<String> {
        let next = self.folder.next();
        let version = package::version(&next).filter(|_| next.join(TRIAL).exists())?;
        let newer = number(&version) > number(current) && self.folder.refused().as_deref() != Some(&version);
        newer.then_some(version)
    }
    /// Unpacks into place, by way of a name that is never taken for whole.
    pub fn prepare(&self, unpack: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let (half, next) = (self.folder.aside.join("half"), self.folder.next());
        remove(&half)?;
        // Out of its name first: a folder that is half deleted isn't a version.
        if next.exists() {
            let gone = (0..).map(|n| self.folder.aside.join(format!("gone-{n}"))).find(|path| !path.exists());
            let gone = gone.ok_or(Error::Full)?;
            fs::rename(&next, &gone)?;
            if !in_use(&gone) {
                remove(&gone)?;
            }
        }
        unpack(&half)?;
        // It is in there from the start: the exchange alone puts it in place.
        let marked = File::create_new(half.join(TRIAL)).and_then(|file| file.sync_all());
        let ready = marked.and_then(|()| sync(&half)).and_then(|()| fs::rename(&half, &next));
        if let Err(error) = ready.and_then(|()| sync(&self.folder.aside)) {
            let _ = remove(&half);
            return Err(error.into());
        }
        Ok(())
    }
    /// Whether the disk has room for the version `offer` names, unpacked.
    pub fn room(&self, offer: &Offer) -> Result<()> {
        package::room(&self.folder.aside, offer)
    }
    /// Puts the version that waits in the app's place, and the app in its.
    /// While another Powermove from this folder is open, that one does it.
    pub fn install(&self) -> Result<()> {
        if self.folder.others() {
            return Err(Error::Io(io::Error::other("another Powermove from this folder is open")));
        }
        if !self.folder.only_ours() {
            return Err(Error::Io(io::Error::other("something else is in Powermove's folder")));
        }
        self.folder.exchange()?;
        Ok(())
    }
    /// Takes away what isn't needed: half a version, and one from before this
    /// one that nothing runs from any more.
    pub fn tidy(&self) {
        let Ok(entries) = fs::read_dir(&self.folder.aside) else { return };
        let ours = package::version(&self.folder.root);
        for path in entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()) {
            let waits = path == self.folder.next()
                && (self.folder.on_trial() || ours.as_ref().is_some_and(|ours| self.waiting(ours).is_some()));
            if !waits && !in_use(&path) {
                let _ = remove(&path);
            }
        }
    }
    /// Tries the one step on two empty folders.
    fn exchanges(&self) -> bool {
        let [a, b] = ["try-a", "try-b"].map(|name| self.folder.aside.join(name));
        let made = fs::create_dir(&a).is_ok() && fs::create_dir(&b).is_ok();
        let done = made && exchange(&a, &b).is_ok();
        let _ = (fs::remove_dir(&a), fs::remove_dir(&b));
        done
    }
}
impl Folder {
    /// Whether another app runs from here. Helpers don't count: an agent's
    /// keep what they have open, and a job ends with the app it belongs to.
    fn others(&self) -> bool {
        let (app, me) = (self.root.join(format!("{LAUNCHER}.bin")), std::process::id().to_string());
        processes().any(|process| {
            process.file_name().is_some_and(|pid| *pid != *me)
                && fs::read_link(process.join("exe")).is_ok_and(|exe| exe == app)
                && fs::read(process.join("cmdline"))
                    .is_ok_and(|line| !line.split(|byte| *byte == 0).any(|arg| HELPERS.iter().any(|helper| helper.as_bytes() == arg)))
        })
    }
    fn exchange(&self) -> io::Result<()> {
        exchange(&self.root, &self.next())?;
        sync(&self.aside)?;
        sync(self.root.parent().unwrap_or(&self.root))
    }
}

/// `--put-back`: this is the version before, started from beside the app
/// because the one in its place died before it showed a window. Takes the
/// place back and starts from there with the same arguments. Where that can't
/// be done it returns, and the app starts from where it is.
pub fn put_back(args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let program = std::env::current_exe()?;
    let lost = || io::Error::other("not beside an app's folder");
    let aside = program.ancestors().nth(3).ok_or_else(lost)?;
    let folder = beside(aside).filter(|folder| program.starts_with(folder.next())).ok_or_else(lost)?;
    if let Some(bad) = package::version(&folder.root) {
        fs::write(folder.aside.join("refused"), bad)?;
    }
    folder.exchange()?;
    Err(std::process::Command::new(folder.root.join(LAUNCHER)).args(args).exec())
}
/// The app's folder that `aside` belongs to.
fn beside(aside: &Path) -> Option<Folder> {
    let name = aside.file_name()?.to_str()?.strip_prefix('.')?.strip_suffix("-update")?;
    Folder::at(&aside.with_file_name(name))
}

/// The folder a person sees goes first, or GNOME Files takes it for moved away.
fn exchange(seen: &Path, private: &Path) -> io::Result<()> {
    let [a, b] = [seen, private].map(|path| CString::new(path.as_os_str().as_bytes()));
    let (a, b) = (a?, b?);
    // SAFETY: two paths that outlive the call.
    match unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}
fn writable(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: a path that outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}
fn sync(folder: &Path) -> io::Result<()> {
    let folder = File::open(folder)?;
    // SAFETY: a plain call on a handle that is open.
    match unsafe { libc::fsync(folder.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}
fn remove(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
/// Whether a program of `folder` runs: an agent app may keep Powermove's tool
/// server of the version before for as long as it is open.
fn in_use(folder: &Path) -> bool {
    processes().any(|process| fs::read_link(process.join("exe")).is_ok_and(|exe| exe.starts_with(folder)))
}
/// Each once: `/proc/self` is this one a second time, under another name.
fn processes() -> impl Iterator<Item = PathBuf> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter(|entry| entry.file_name().to_str().is_some_and(|name| name.parse::<u32>().is_ok())).map(|entry| entry.path())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_launcher_knows_the_same_helpers() {
        let launcher = include_str!("../../../packaging/linux/powermove-native");
        let line = launcher.lines().find(|line| line.contains(HELPERS[0])).unwrap();
        assert!(HELPERS.iter().all(|helper| line.contains(&format!("\" {helper} \""))));
        assert_eq!(line.matches(" --").count(), HELPERS.len());
    }
    #[test]
    fn a_process_is_seen_once() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(processes().filter(|process| fs::read_link(process.join("exe")).is_ok_and(|exe| exe == me)).count(), 1);
    }
}
