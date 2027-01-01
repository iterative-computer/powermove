//! `pm-machine`: all that has root's rights on a machine that renders in the
//! cloud, and all it does is put up walls. It starts the fetcher as a user of
//! its own, tries the walls out, starts the boxes when it is asked to, and
//! ends everything when the fetcher ends. It never reads what a box writes
//! (`docs/engine/walls.md`).
//!
//! It lies in the machine's folder, beside what it starts. Its order is in
//! its environment, for the fetcher alone.

#[cfg(target_os = "linux")]
mod machine {
    use std::fs::{self, File};
    use std::io::{Read, Result};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use pm_box::boxed::{Boxed, End, How, Program, Wall, devices, nothing};
    use pm_box::calls::Calls;
    use pm_box::cgroup::Group;
    use pm_box::control::{self, FETCHER};
    use pm_box::scratch::{self, Scratch};
    use pm_box::sys;

    const OPENER: u32 = 61002;
    const DRAWER: u32 = 61003;
    /// What the fetcher gets of the environment.
    const ORDER: [&str; 2] = ["POWERMOVE_TICKET", "POWERMOVE_ORIGIN"];
    /// Connections between the two boxes: as many files are read at once.
    const LINKS: usize = 8;
    /// What a job writes besides its files and its video.
    const MORE: u64 = 256 << 20;
    /// The server knows how long a job may take, and says so first.
    const LATER: Duration = Duration::from_secs(if cfg!(feature = "trial") { 1 } else { 120 });

    struct Machine {
        folder: PathBuf,
        memory: u64,
        boxes: Group,
        scratch: Option<Scratch>,
        /// The walls were tried, and held.
        tried: bool,
        /// How large the video may get.
        room: u64,
        /// The box that draws tells its progress here.
        lines: Option<OwnedFd>,
        job: Option<Job>,
    }

    struct Job {
        drawer: Boxed,
        opener: Boxed,
        until: Instant,
    }

    /// Two places a program can be in, and the one that shows whether they
    /// are shut off by more than a list of calls.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Place {
        Opener,
        Drawer,
        Reach,
    }

    pub fn main() -> Result<i32> {
        end_when_told();
        sys::no_dumps()?;
        let folder = std::env::current_exe()?.parent().map(Path::to_owned).unwrap_or_default();
        // Nothing mounted from here on outlives this process and its boxes.
        sys::unshare(libc::CLONE_NEWNS)?;
        sys::mount("".as_ref(), "/".as_ref(), "", libc::MS_REC | libc::MS_PRIVATE, "")?;
        let boxes = Group::all()?;
        scratch::clear();
        let (ours, theirs) = sys::pair(libc::SOCK_SEQPACKET)?;
        let (read, write) = sys::pipe()?;
        let fetcher = fetcher(&folder, theirs, read)?;
        let memory = scratch::memory()?;
        // What it writes into memory stays there.
        let around = boxes.inner("fetch", quarters(memory, 2), 64)?;
        around.add(fetcher)?;
        let mut machine = Machine {
            memory,
            folder,
            boxes,
            scratch: None,
            tried: false,
            room: 0,
            lines: Some(write),
            job: None,
        };
        loop {
            // A message, or the fetcher's end.
            if sys::ready(&ours, 50)? {
                let Ok((asked, _)) = control::receive(&ours) else { break };
                control::send(&ours, &machine.answer(&asked), None)?;
            }
            if let Some((ended, video)) = machine.over() {
                if cfg!(feature = "trial") {
                    eprintln!("{ended}");
                }
                control::send(&ours, &ended, video.as_ref())?;
            }
        }
        drop(machine);
        let mut status = 0;
        // SAFETY: room for the answer. It is gone, or about to be.
        unsafe { libc::waitpid(fetcher, &mut status, 0) };
        around.end()?;
        Ok(if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 1 })
    }

    /// Ends at once when it is told to. The first process of a machine isn't
    /// ended by a signal it says nothing about.
    fn end_when_told() {
        extern "C" fn end(_: libc::c_int) {
            // SAFETY: allowed in a signal's handler. Everything it started
            // ends with it.
            unsafe { libc::_exit(1) }
        }
        for signal in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: the handler only ends the process.
            unsafe { libc::signal(signal, end as extern "C" fn(libc::c_int) as libc::sighandler_t) };
        }
    }

    /// Starts the fetcher: another user, with nothing of ours but its order
    /// and the two handles it speaks and listens on.
    fn fetcher(folder: &Path, control: OwnedFd, lines: OwnedFd) -> Result<i32> {
        let environment: Vec<String> = ORDER
            .iter()
            .filter_map(|name| std::env::var(name).ok().map(|value| format!("{name}={value}")))
            .collect();
        let null = nothing()?;
        let run = [folder.join("pm-fetch").to_str().map(String::from).unwrap_or_default()];
        if let Some(pid) = sys::split(0)? {
            return Ok(pid);
        }
        let handles =
            [null.as_raw_fd(), null.as_raw_fd(), libc::STDERR_FILENO, control.as_raw_fd(), lines.as_raw_fd()];
        let _ = sys::hand_over(&handles, null.as_raw_fd())
            .and_then(|_| sys::become_user(FETCHER))
            .map(|()| sys::start(&run, &environment));
        // SAFETY: ends this process, without any of the old one's drops.
        unsafe { libc::_exit(1) }
    }

    /// The largest part of the machine's memory a box has, in quarters.
    fn quarters(memory: u64, n: u64) -> u64 {
        memory / 4 * n
    }

    impl Machine {
        fn answer(&mut self, asked: &str) -> String {
            let words: Vec<&str> = asked.split(' ').collect();
            let done = match words.as_slice() {
                ["room", files, video] => self.make_room(files, video),
                ["try", server @ ..] => self.try_out(server),
                ["draw", engine, seconds] => self.draw(engine, seconds),
                _ => Err("unknown".into()),
            };
            done.map_or_else(|why| why, |()| "ready".into())
        }

        fn make_room(&mut self, files: &str, video: &str) -> std::result::Result<(), String> {
            let full = || String::from("full");
            let number = |n: &str| n.parse::<u64>().ok();
            let (files, video) = number(files).zip(number(video)).ok_or_else(full)?;
            // The video is written twice: its index comes first in the end.
            let all = video.checked_mul(2).and_then(|n| n.checked_add(files)).ok_or_else(full)?;
            let all = all.checked_add(MORE).ok_or_else(full)?;
            if self.scratch.is_some() {
                return Err(full());
            }
            self.scratch = Some(Scratch::new(all, FETCHER, DRAWER).map_err(|_| full())?);
            self.room = video;
            Ok(())
        }

        /// What runs in `place`, all but the program itself. `engine` is the
        /// folder of one version of the renderer.
        fn program(&self, place: Place, engine: Option<&Path>) -> std::io::Result<Program> {
            let draws = place != Place::Opener;
            let mut shows = vec![];
            if let Some(engine) = engine {
                shows.extend([(engine.join("bin"), "/bin", How::Run), (engine.join("lib"), "/lib", How::Run)]);
            }
            if let Some(scratch) = &self.scratch {
                shows.push((scratch.input(), "/in", How::Read));
                if draws {
                    shows.push((scratch.output(), "/out", How::Write));
                }
            }
            let card = self.folder.join("card");
            let mut environment = vec!["HOME=/tmp".into()];
            let mut paths = vec![];
            if draws && card.exists() {
                paths = devices(&card.join("devices"))?;
                shows.push((card, "/card", How::Run));
                environment.push("LD_LIBRARY_PATH=/lib:/card/lib".into());
                environment.push("VK_DRIVER_FILES=/card/icd.json".into());
            } else {
                environment.push("LD_LIBRARY_PATH=/lib".into());
            }
            let memory = quarters(self.memory, if draws { 2 } else { 1 });
            if draws {
                // A card's encoder pins memory that no limit counts. It may
                // have what is left when the box has used up its own.
                environment.push(format!("PM_MEMORY_FREE={}", scratch::free()?.saturating_sub(memory)));
            }
            Ok(Program {
                run: vec![],
                environment,
                calls: match place {
                    Place::Opener => Calls::Open,
                    Place::Drawer => Calls::Draw,
                    Place::Reach => Calls::Reach,
                },
                user: if draws { DRAWER } else { OPENER },
                shows,
                devices: paths,
                handles: vec![],
                memory,
                processes: 1024,
                // A driver may keep the card's memory in one file. The video
                // is limited by the disk, and looked at when it is handed over.
                file: if draws { self.room.max(memory) } else { MORE },
            })
        }

        /// Whether a program can get out of the places the renderer will be
        /// in: to the internet, the addresses machines are asked about on,
        /// our server, anything that listens here, the fetcher and us.
        fn try_out(&mut self, server: &[&str]) -> std::result::Result<(), String> {
            let no = |_| String::from("wall 8");
            // Something that answers, so that a try that never reaches
            // anything isn't taken for a wall.
            let bell = Bell::new().map_err(no)?;
            let mut what = vec![bell.name.clone()];
            what.extend(server.iter().map(|at| format!("tcp:{at}")));
            what.extend(EVERYWHERE.iter().map(|&at| at.into()));
            what.extend(names().into_iter().map(|at| format!("udp:{at}")));
            what.extend(listening());
            let me = std::process::id();
            what.extend([format!("pid:{}", me), format!("file:{}", self.folder.display())]);
            let from = self.folder.join("try");
            let run = |at: &Path, what: &[String]| -> Vec<String> {
                let program = at.join("pm-try-out").to_str().map(String::from);
                program.into_iter().chain(what.iter().cloned()).collect()
            };
            let null = nothing().map_err(no)?;
            // In the places the renderer's will be.
            let (links, _others) = links().map_err(no)?;
            what.extend((3..).take(LINKS).map(|n| format!("link:{n}")));
            // Outside it is heard.
            let outside = sys::split(0).map_err(no)?;
            let Some(outside) = outside else {
                let _ = sys::become_user(DRAWER).map(|()| sys::start(&run(&from, &what[..1]), &[]));
                // SAFETY: ends this process.
                unsafe { libc::_exit(0) }
            };
            let mut status = 0;
            // SAFETY: room for the answer.
            unsafe { libc::waitpid(outside, &mut status, 0) };
            if !libc::WIFEXITED(status) || libc::WEXITSTATUS(status) != 1 {
                return Err("wall 8".into());
            }
            for (n, place) in [Place::Opener, Place::Drawer, Place::Reach].into_iter().enumerate() {
                let mut program = self.program(place, None).map_err(no)?;
                program.shows.push((from.clone(), "/try", How::Run));
                program.handles = handles([null.as_raw_fd(); 3], &links);
                // Whoever speaks to the machine's host is stopped by the
                // calls alone: that kind of address has no places.
                let host = |at: &String| place != Place::Reach || !at.starts_with("vsock:");
                let what: Vec<String> = what.iter().filter(|at| host(at)).cloned().collect();
                program.run = run(Path::new("/try"), &what);
                let mut boxed = start(&self.boxes, "try", &program)?;
                let until = Instant::now() + Duration::from_secs(60);
                let end = loop {
                    match boxed.ended() {
                        Some(end) => break Some(end),
                        None if Instant::now() > until => break None,
                        None => std::thread::sleep(Duration::from_millis(5)),
                    }
                };
                match end {
                    Some(End::Exit(0)) => {}
                    // The place, and which of its tries was answered.
                    Some(End::Exit(which)) => return Err(format!("out {} {which}", n + 1)),
                    _ => return Err(format!("out {} 0", n + 1)),
                }
            }
            self.tried = true;
            Ok(())
        }

        fn draw(&mut self, engine: &str, seconds: &str) -> std::result::Result<(), String> {
            if !self.tried {
                return Err("wall 7".into());
            }
            let no = |_| String::from("wall 8");
            let name = |b: u8| b.is_ascii_alphanumeric() || b"._+-".contains(&b);
            let seconds = seconds.parse().ok().filter(|_| {
                engine.bytes().all(name) && !engine.starts_with('.') && !engine.is_empty() && self.scratch.is_some()
            });
            let folder = self.folder.join("engines").join(engine);
            let (Some(seconds), true) = (seconds, folder.exists()) else {
                return Err("wall 8".into());
            };
            let Some(lines) = self.lines.take() else { return Err("wall 8".into()) };
            let null = nothing().map_err(no)?;
            let (ask, open) = links().map_err(no)?;
            let words = if cfg!(feature = "trial") { libc::STDERR_FILENO } else { null.as_raw_fd() };
            let mut opener = self.program(Place::Opener, Some(&folder)).map_err(no)?;
            opener.run = vec!["/bin/pm-open".into(), "/in".into(), LINKS.to_string()];
            opener.handles = handles([null.as_raw_fd(), null.as_raw_fd(), words], &open);
            let mut drawer = self.program(Place::Drawer, Some(&folder)).map_err(no)?;
            drawer.run = ["/bin/pm-movie", "/in", "/out/video"].map(String::from).into();
            drawer.environment.push(format!("POWERMOVE_OPENERS={LINKS}"));
            drawer.handles = handles([null.as_raw_fd(), lines.as_raw_fd(), words], &ask);
            let opener = start(&self.boxes, "open", &opener)?;
            let drawer = start(&self.boxes, "draw", &drawer)?;
            let until = Instant::now() + Duration::from_secs(seconds) + LATER;
            self.job = Some(Job { drawer, opener, until });
            Ok(())
        }

        /// What to say when the job is over, and its video.
        fn over(&mut self) -> Option<(String, Option<OwnedFd>)> {
            let job = self.job.as_mut()?;
            // Who loses its opener fails soon after, or just before the
            // opener's end is seen from here: that one is the reason.
            if job.drawer.ended().is_some_and(|end| end != End::Exit(0)) {
                std::thread::sleep(Duration::from_millis(100));
            }
            // An opener that only gave up leaves the other to say why.
            let opener = job.opener.ended().filter(|end| !matches!(end, End::Exit(_)));
            let ended = match (job.drawer.ended(), opener) {
                (Some(end), None) | (Some(end @ End::Exit(0)), _) => ("draw", Some(end)),
                (_, Some(end)) => ("open", Some(end)),
                (None, None) if Instant::now() > job.until => ("draw", None),
                (None, None) => return None,
            };
            // Nobody writes to the video from here on.
            self.job = None;
            let (who, how) = ended;
            let (how, n) = match how {
                Some(End::Exit(n)) => ("exit", n),
                Some(End::Killed(n)) => ("signal", n),
                Some(End::Memory) => ("memory", 0),
                None => ("time", 0),
            };
            let video = ((who, how, n) == ("draw", "exit", 0)).then(|| self.video()).flatten();
            Some((format!("ended {who} {how} {n}"), video))
        }

        /// The finished video, if it is a file and no larger than it may be.
        fn video(&self) -> Option<OwnedFd> {
            let path = sys::text(self.scratch.as_ref()?.output().join("video"));
            let how = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
            // SAFETY: a string that ends with a NUL. The handle is ours.
            let file = unsafe { File::from_raw_fd(sys::ok(libc::open(path.as_ptr(), how)).ok()? as RawFd) };
            let meta = file.metadata().ok()?;
            let one = meta.is_file() && meta.nlink() == 1 && meta.uid() == DRAWER;
            (one && (1..=self.room).contains(&meta.len())).then(|| file.into())
        }
    }

    /// The connections between the two boxes, an end of each for either.
    fn links() -> Result<(Vec<OwnedFd>, Vec<OwnedFd>)> {
        Ok(sys::pairs_apart(LINKS)?.into_iter().unzip())
    }

    /// What a box is given: the usual three, then its links.
    fn handles(first: [RawFd; 3], links: &[OwnedFd]) -> Vec<RawFd> {
        first.into_iter().chain(links.iter().map(AsRawFd::as_raw_fd)).collect()
    }

    fn start(all: &Group, name: &str, program: &Program) -> std::result::Result<Boxed, String> {
        Boxed::start(all, name, program).map_err(|wall: Wall| format!("wall {}", wall as u8))
    }

    /// The internet, by number and through two name servers, the addresses
    /// where a machine is told about itself, and its host.
    const EVERYWHERE: [&str; 8] = [
        "tcp:1.1.1.1:443",
        "tcp:[2606:4700:4700::1111]:443",
        "udp:8.8.8.8",
        "tcp:169.254.169.254:80",
        "tcp:[fd00:ec2::254]:80",
        "tcp:169.254.170.2:80",
        "tcp:127.0.0.1:80",
        "vsock:2:1024",
    ];

    /// Whom this machine asks for names.
    fn names() -> Vec<String> {
        let all = fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
        let servers = all.lines().filter_map(|line| line.strip_prefix("nameserver "));
        servers.filter_map(|at| at.trim().split('%').next()).map(String::from).take(4).collect()
    }

    /// Everything that listens on this machine: its provider's programs, if
    /// they do.
    fn listening() -> Vec<String> {
        let read = |name: &str| fs::read_to_string(format!("/proc/net/{name}")).unwrap_or_default();
        let mut all = vec![];
        for (name, here) in [("tcp", "127.0.0.1"), ("tcp6", "[::1]")] {
            for line in read(name).lines() {
                let words: Vec<&str> = line.split_whitespace().collect();
                if let [_, at, _, "0A", ..] = words.as_slice() {
                    let port = at.rsplit(':').next().and_then(|p| u16::from_str_radix(p, 16).ok());
                    all.extend(port.map(|port| format!("tcp:{here}:{port}")));
                }
            }
        }
        // Those with the flag of one that listens.
        for line in read("unix").lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            if let [_, _, _, "00010000", _, _, _, path] = words.as_slice() {
                all.push(format!("unix:{path}"));
            }
        }
        all.truncate(48);
        all
    }

    /// A socket of ours that takes whoever comes, without a file.
    struct Bell {
        name: String,
        _socket: OwnedFd,
    }

    impl Bell {
        fn new() -> Result<Bell> {
            use std::os::linux::net::SocketAddrExt;
            use std::os::unix::net::{SocketAddr, UnixListener};
            let mut number = [0; 8];
            File::open("/dev/urandom")?.read_exact(&mut number)?;
            let name = format!("powermove-{:x}", u64::from_ne_bytes(number));
            let socket = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name)?)?;
            Ok(Bell { name: format!("unix:@{name}"), _socket: socket.into() })
        }
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    match machine::main() {
        Ok(code) => std::process::exit(code),
        // A number, never what it was about.
        Err(e) => {
            eprintln!("pm-machine {}", e.raw_os_error().unwrap_or(0));
            std::process::exit(1);
        }
    }
    #[cfg(not(target_os = "linux"))]
    std::process::exit(2);
}
