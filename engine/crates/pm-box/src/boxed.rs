//! One program in a place of its own: no network, no process and no user but
//! its own, no file but what it is shown, no right to more, limits, and a
//! list of system calls. The walls are put up from inside, looked at from
//! outside, and only then does the program start. When one of them can't be
//! put up, it doesn't.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::fs::{self, File};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::calls::{self, Calls};
use crate::cgroup::Group;
use crate::sys;

/// Which wall wasn't there. The numbers are fixed: they are told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Wall {
    /// Memory and processes.
    Limits = 1,
    /// A place of its own: network, processes, mounts, names.
    Place = 2,
    /// The empty root and what is shown in it.
    Files = 3,
    /// Handles, file sizes, dumps.
    Handles = 4,
    /// A user without rights.
    User = 5,
    Calls = 6,
    /// All were put up, and one of them isn't seen from outside.
    Seen = 7,
    /// The program isn't there.
    Program = 8,
}

/// How a folder is shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// Programs and libraries.
    Run,
    Read,
    Write,
}

/// A program, and all it gets.
pub struct Program {
    /// Its path in the box, and its arguments.
    pub run: Vec<String>,
    pub environment: Vec<String>,
    pub calls: Calls,
    pub user: u32,
    /// Folders of the machine, and where the box has them.
    pub shows: Vec<(PathBuf, &'static str, How)>,
    pub devices: Vec<PathBuf>,
    /// They become its handles 0, 1, 2 and so on. It has no others.
    pub handles: Vec<RawFd>,
    pub memory: u64,
    pub processes: u64,
    /// How large one file of its may get.
    pub file: u64,
}

/// What a box's own `/tmp` holds at most. It counts as its memory.
const TMP: &str = "size=1g,nr_inodes=300k,mode=1777";
const DEVICES: [&str; 3] = ["/dev/null", "/dev/zero", "/dev/urandom"];
const PLACES: [(i32, &str); 6] = [
    (libc::CLONE_NEWNET, "net"),
    (libc::CLONE_NEWPID, "pid"),
    (libc::CLONE_NEWNS, "mnt"),
    (libc::CLONE_NEWIPC, "ipc"),
    (libc::CLONE_NEWUTS, "uts"),
    (libc::CLONE_NEWCGROUP, "cgroup"),
];

/// A program that runs in its box. Dropped, all of it ends.
pub struct Boxed {
    pid: i32,
    group: Group,
    ended: Option<End>,
}

/// How it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Exit(i32),
    Killed(i32),
    /// It wanted more memory than it may have.
    Memory,
}

impl Boxed {
    /// Starts `program` in a box called `name`.
    pub fn start(all: &Group, name: &str, program: &Program) -> std::result::Result<Boxed, Wall> {
        // Nothing takes a dump through a socket: no limit says so of that way.
        let dumps = fs::read_to_string("/proc/sys/kernel/core_pattern").unwrap_or("@".into());
        if dumps.starts_with('@') {
            return Err(Wall::Handles);
        }
        let group = all.inner(name, program.memory, program.processes).map_err(|_| Wall::Limits)?;
        let (ours, theirs) = sys::pair(libc::SOCK_STREAM).map_err(|_| Wall::Handles)?;
        // Its groups are its own only after it is in one.
        let places = PLACES.iter().map(|p| p.0).filter(|&p| p != libc::CLONE_NEWCGROUP);
        let Some(pid) = sys::split(places.sum()).map_err(|_| Wall::Place)? else {
            drop(ours);
            let mut theirs = File::from(theirs);
            let Err(wall) = inside(program, &mut theirs);
            let _ = theirs.write_all(&[wall as u8]);
            // SAFETY: ends this process, without any of the old one's drops.
            unsafe { libc::_exit(1) }
        };
        drop(theirs);
        let mut boxed = Boxed { pid, group, ended: None };
        let mut ours = File::from(ours);
        boxed.group.add(pid).map_err(|_| Wall::Limits)?;
        let mut told = [0; 1];
        ours.write_all(&told).and_then(|()| ours.read_exact(&mut told)).map_err(|_| Wall::Place)?;
        if told != [0] {
            return Err(wall(told[0]));
        }
        if !boxed.stands(program) {
            return Err(Wall::Seen);
        }
        // Nothing more is heard when the program starts: that closes the
        // other end.
        ours.write_all(&told).map_err(|_| Wall::Program)?;
        match ours.read(&mut told) {
            Ok(0) => {}
            _ => return Err(Wall::Program),
        }
        if boxed.ended().is_some_and(|end| end == End::Killed(libc::SIGKILL)) {
            return Err(Wall::Program);
        }
        Ok(boxed)
    }

    /// Looks at the box from outside, before anything runs in it: is every
    /// wall there?
    fn stands(&self, program: &Program) -> bool {
        let own = |name: &str| format!("/proc/{}/{name}", self.pid);
        let places = PLACES.iter().all(|(_, name)| {
            let place = |of: &str| fs::read_link(format!("/proc/{of}/ns/{name}"));
            matches!((place(&self.pid.to_string()), place("self")), (Ok(a), Ok(b)) if a != b)
        });
        let status = fs::read_to_string(own("status")).unwrap_or_default();
        let is = |name: &str, value: &str| {
            status.lines().any(|line| {
                line.strip_prefix(name).is_some_and(|rest| rest.split_whitespace().eq(value.split_whitespace()))
            })
        };
        let user = format!("{0} {0} {0} {0}", program.user);
        let rights = ["CapInh:", "CapPrm:", "CapEff:", "CapBnd:", "CapAmb:"];
        let nobody = is("Uid:", &user)
            && is("Gid:", &user)
            && is("Groups:", "")
            && rights.iter().all(|right| is(right, "0000000000000000"))
            && is("NoNewPrivs:", "1")
            && is("Seccomp:", "2");
        // Its handles are the ones it was given, and the one to us.
        let handles = fs::read_dir(own("fd")).map_or(0, |all| all.count()) == program.handles.len() + 1;
        // Nothing is mounted that it wasn't given.
        let mounts = fs::read_to_string(own("mountinfo")).unwrap_or_default();
        let seen: BTreeSet<&str> = mounts.lines().filter_map(|line| line.split(' ').nth(4)).collect();
        let given = program.shows.iter().map(|(_, at, _)| *at);
        let devices = program.devices.iter().filter_map(|path| path.to_str());
        let expected: BTreeSet<&str> =
            ["/", "/proc", "/tmp"].into_iter().chain(DEVICES).chain(given).chain(devices).collect();
        places && nobody && handles && seen == expected && self.group.holds(self.pid)
    }

    /// How it ended, once it has.
    pub fn ended(&mut self) -> Option<End> {
        if self.ended.is_none() {
            let mut status = 0;
            // SAFETY: room for the answer.
            let gone = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) } == self.pid;
            self.ended = gone.then(|| match () {
                () if self.group.ran_out() => End::Memory,
                () if libc::WIFEXITED(status) => End::Exit(libc::WEXITSTATUS(status)),
                () => End::Killed(libc::WTERMSIG(status)),
            });
        }
        self.ended
    }

    pub fn peak(&self) -> u64 {
        self.group.peak()
    }
}

impl Drop for Boxed {
    fn drop(&mut self) {
        let _ = self.group.end();
        if self.ended.is_none() {
            // SAFETY: waits for a process of ours that was just ended.
            unsafe { libc::waitpid(self.pid, std::ptr::null_mut(), 0) };
        }
    }
}

fn wall(number: u8) -> Wall {
    use Wall::*;
    let all = [Limits, Place, Files, Handles, User, Calls, Seen, Program];
    all.into_iter().find(|w| *w as u8 == number).unwrap_or(Place)
}

/// In the new process: puts up the walls, waits for the word, and turns into
/// the program.
fn inside(program: &Program, outside: &mut File) -> std::result::Result<Infallible, Wall> {
    let mut word = [0; 1];
    // Whoever started this puts it under its limits first.
    outside.read_exact(&mut word).map_err(|_| Wall::Place)?;
    sys::unshare(libc::CLONE_NEWCGROUP).map_err(|_| Wall::Place)?;
    // SAFETY: a name and its length. The machine's own isn't told.
    sys::ok(unsafe { libc::sethostname(c"box".as_ptr(), 3) }).map_err(|_| Wall::Place)?;
    root(program).map_err(|_| Wall::Files)?;
    for (what, most) in [
        // A dump would write what is in memory outside of the box. 0 still
        // hands one to a program, 1 doesn't, and is too small for a file.
        (libc::RLIMIT_CORE, 1),
        (libc::RLIMIT_FSIZE, program.file),
        (libc::RLIMIT_NOFILE, 4096),
        (libc::RLIMIT_MSGQUEUE, 0),
    ] {
        sys::limit(what as i32, most).map_err(|_| Wall::Handles)?;
    }
    let last = sys::hand_over(&program.handles, outside.as_raw_fd()).map_err(|_| Wall::Handles)?;
    // SAFETY: `hand_over` closed the old handle and made this one. Neither is
    // dropped: this process turns into another program, or ends.
    let outside = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(last) });
    let mut outside: &File = &outside;
    let up = sys::become_user(program.user).map_err(|_| Wall::User);
    let up = up.and_then(|()| calls::only(program.calls).map_err(|_| Wall::Calls));
    let wall = match up {
        Ok(()) => {
            if outside.write_all(&[0]).and_then(|()| outside.read_exact(&mut word)).is_ok() {
                sys::start(&program.run, &program.environment);
            }
            Wall::Program
        }
        Err(wall) => wall,
    };
    let _ = outside.write_all(&[wall as u8]);
    // SAFETY: ends this process.
    unsafe { libc::_exit(1) }
}

/// Turns the machine's files into an empty root with only what `program` is
/// shown.
fn root(program: &Program) -> Result<()> {
    const PLAIN: u64 = libc::MS_NOSUID | libc::MS_NODEV;
    sys::mount(Path::new(""), Path::new("/"), "", libc::MS_REC | libc::MS_PRIVATE, "")?;
    // Any folder does: it is only looked at in here.
    let root = Path::new("/mnt");
    sys::mount(Path::new("box"), root, "tmpfs", PLAIN, "size=1m,mode=755")?;
    let at = |inside: &Path| root.join(inside.strip_prefix("/").unwrap_or(inside));
    let folder = |path: &Path| fs::DirBuilder::new().recursive(true).mode(0o755).create(path);
    for (from, to, how) in &program.shows {
        let to = at(Path::new(to));
        folder(&to)?;
        sys::bind(from, &to, PLAIN | match how {
            How::Run => libc::MS_RDONLY,
            How::Read => libc::MS_RDONLY | libc::MS_NOEXEC,
            How::Write => libc::MS_NOEXEC,
        })?;
    }
    // Where x86 programs ask for what loads their libraries.
    if at(Path::new("/lib")).exists() {
        std::os::unix::fs::symlink("lib", root.join("lib64"))?;
    }
    folder(&root.join("dev"))?;
    for device in DEVICES.iter().map(Path::new).chain(program.devices.iter().map(PathBuf::as_path)) {
        if fs::symlink_metadata(device)?.mode() & libc::S_IFMT != libc::S_IFCHR {
            return Err(ErrorKind::InvalidInput.into());
        }
        folder(at(device).parent().unwrap_or(root))?;
        File::create(at(device))?;
        sys::bind(device, &at(device), libc::MS_NOSUID | libc::MS_NOEXEC)?;
    }
    folder(&root.join("tmp"))?;
    sys::mount(Path::new("tmp"), &root.join("tmp"), "tmpfs", PLAIN | libc::MS_NOEXEC, TMP)?;
    // Its own processes, and nothing the kernel says about the machine.
    folder(&root.join("proc"))?;
    let own = "subset=pid,hidepid=invisible";
    sys::mount(Path::new("proc"), &root.join("proc"), "proc", PLAIN | libc::MS_NOEXEC, own)?;
    folder(&root.join("old"))?;
    let (new, old) = (sys::text(root), sys::text(root.join("old")));
    // SAFETY: two strings that end with a NUL.
    sys::ok(unsafe { libc::syscall(libc::SYS_pivot_root, new.as_ptr(), old.as_ptr()) })?;
    std::env::set_current_dir("/")?;
    sys::unmount(Path::new("/old"))?;
    fs::remove_dir("/old")?;
    let shut = libc::MS_REMOUNT | libc::MS_RDONLY | PLAIN;
    sys::mount(Path::new(""), Path::new("/"), "", shut, "size=1m,mode=755")
}

/// A handle that says nothing and takes everything.
pub fn nothing() -> Result<OwnedFd> {
    let null = File::options().read(true).write(true).open("/dev/null")?;
    Ok(null.into())
}

/// The device files of a folder's list, one path a line.
pub fn devices(list: &Path) -> Result<Vec<PathBuf>> {
    match fs::read_to_string(list) {
        Ok(all) => Ok(all.lines().filter(|line| !line.is_empty()).map(PathBuf::from).collect()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(Error::other(e)),
    }
}
