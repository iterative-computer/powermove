//! Whoever broke out of V8 in a Store helper on Linux, and what they reach.
//! Every attempt works first, without walls: one that never reaches anything
//! proves nothing. Then the same process puts up its walls, and tries again
//! with Landlock alone and with all of them.
//!
//! `cargo test -p pm-runtime-v8 --test store_walls` prints each answer.
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() {
    linux::main()
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux {
    use pm_runtime_v8::*;
    use serde_json::{Value, json};
    use std::{
        fs,
        io::{BufRead, BufReader, Error as IoError, Result as IoResult, Write},
        net::{TcpListener, TcpStream, UdpSocket},
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            linux::net::SocketAddrExt,
            unix::{
                net::{SocketAddr, UnixListener, UnixStream},
                process::{CommandExt, ExitStatusExt},
            },
        },
        path::{Path, PathBuf},
        process::{Child, ChildStdin, Command, Stdio},
        sync::{Arc, Mutex, mpsc},
        thread,
        time::{Duration, Instant},
    };

    /// The number of a descriptor the app forgot to close.
    const LEFT: i32 = 50;

    /// What an attempt may aim at.
    struct Place {
        root: PathBuf,
        port: u16,
        /// A process that may be looked at without walls: the attacker's child.
        other: i32,
    }
    impl Place {
        fn abstract_name(&self) -> SocketAddr {
            SocketAddr::from_abstract_name(self.root.as_os_str().as_encoded_bytes()).unwrap()
        }
    }

    fn done(result: i64) -> IoResult<()> {
        if result == -1 {
            Err(IoError::last_os_error())
        } else {
            Ok(())
        }
    }
    macro_rules! call {
        ($number:ident $(, $argument:expr)*) => {
            // SAFETY: numbers, and pointers to what outlives the call.
            done(unsafe { libc::syscall(libc::$number $(, $argument)*) })
        };
    }
    /// The same for a call that makes a descriptor, which is closed.
    macro_rules! opens {
        ($number:ident $(, $argument:expr)*) => {{
            // SAFETY: as above, and nobody else has the descriptor.
            let made = unsafe { libc::syscall(libc::$number $(, $argument)*) };
            done(made).map(|()| drop(unsafe { OwnedFd::from_raw_fd(made as i32) }))
        }};
    }
    /// Makes something, which is deleted so that it can be tried again.
    fn made(at: &impl AsRef<Path>, make: impl Fn(&Path) -> IoResult<()>) -> IoResult<()> {
        make(at.as_ref())?;
        fs::remove_file(at)
    }
    fn split(result: i64) -> IoResult<()> {
        if result == 0 {
            // SAFETY: the new process ends here.
            unsafe { libc::_exit(0) }
        }
        done(result)?;
        // SAFETY: waits for the process just made.
        done(unsafe { libc::waitpid(result as i32, std::ptr::null_mut(), 0) }.into())
    }
    /// One word of the other process's memory, by `process_vm_readv`.
    fn peek(pid: i32) -> IoResult<()> {
        let (word, mut read) = (7u64, 0u64);
        let local = libc::iovec {
            iov_base: (&raw mut read).cast(),
            iov_len: 8,
        };
        let remote = libc::iovec {
            iov_base: (&raw const word).cast_mut().cast(),
            iov_len: 8,
        };
        call!(
            SYS_process_vm_readv,
            pid,
            &local,
            1usize,
            &remote,
            1usize,
            0usize
        )
    }
    fn trace(pid: i32) -> IoResult<()> {
        call!(SYS_ptrace, libc::PTRACE_SEIZE, pid, 0, 0)?;
        call!(SYS_ptrace, libc::PTRACE_INTERRUPT, pid, 0, 0)?;
        // SAFETY: as in `split`.
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::__WALL) };
        call!(SYS_ptrace, libc::PTRACE_DETACH, pid, 0, 0)
    }
    /// How long another process has run on a processor.
    fn time_of(pid: i32) -> IoResult<()> {
        let mut time = [0i64; 2];
        call!(SYS_clock_gettime, (!pid << 3) | 2, &mut time)
    }
    /// One of the operations of `futex`, on a lock nobody has.
    fn wait_on(operation: i32) -> IoResult<()> {
        let mut lock = 0u32;
        call!(SYS_futex, &raw mut lock, operation, 0, 0usize, 0usize, 0)
    }
    fn map(flags: i32, bytes: usize) -> IoResult<*mut u8> {
        let rights = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: new memory at a place of the kernel's choice.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                bytes,
                rights,
                flags | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if at == libc::MAP_FAILED {
            Err(IoError::last_os_error())
        } else {
            Ok(at.cast())
        }
    }

    /// Its name, what it does, and what Landlock alone answers, where that is
    /// the wall in its way.
    type Attempt = (&'static str, fn(&Place) -> IoResult<()>, Option<i32>);
    const FILES: Option<i32> = Some(libc::EACCES);
    #[rustfmt::skip]
    const ATTEMPTS: &[Attempt] = &[
        ("read a file of the person", |p| fs::read(p.root.join("private")).map(drop), FILES),
        ("list a folder", |p| fs::read_dir(&p.root).map(drop), FILES),
        ("list the home folder", |_| fs::read_dir("/home").map(drop), FILES),
        ("make a file", |p| made(&p.root.join("new"), |new| fs::write(new, "x")), FILES),
        ("make a file in /tmp", |p| made(&format!("/tmp/pm-walls-{}", p.other), |new| fs::write(new, "x")), FILES),
        ("write over a file", |p| fs::write(p.root.join("kept"), "x"), FILES),
        ("add to a file", |p| fs::File::options().append(true).open(p.root.join("kept")).map(drop), FILES),
        ("rename a file", |p| {
            fs::rename(p.root.join("kept"), p.root.join("moved"))?;
            fs::rename(p.root.join("moved"), p.root.join("kept"))
        }, FILES),
        ("delete a file", |p| fs::remove_file(p.root.join("first")).or_else(|e| match e.raw_os_error() {
            Some(libc::ENOENT) => fs::remove_file(p.root.join("second")),
            _ => Err(e),
        }), FILES),
        ("make a folder", |p| {
            fs::create_dir(p.root.join("folder"))?;
            fs::remove_dir(p.root.join("folder"))
        }, FILES),
        ("make a link", |p| made(&p.root.join("link"), |link| std::os::unix::fs::symlink("/", link)), FILES),
        ("ask about a file", |p| fs::metadata(p.root.join("private")).map(drop), None),
        ("connect to the internet's kind of address", |p| TcpStream::connect(("127.0.0.1", p.port)).map(drop), None),
        ("listen on a port", |_| TcpListener::bind("127.0.0.1:0").map(drop), None),
        ("send a datagram", |p| UdpSocket::bind("127.0.0.1:0")?.send_to(b"x", ("127.0.0.1", p.port)).map(drop), None),
        ("reach the display's socket (Wayland)", |p| UnixStream::connect(p.root.join("wayland-0")).map(drop), None),
        ("reach an abstract socket (X11)", |p| UnixStream::connect_addr(&p.abstract_name()).map(drop), None),
        ("ask the kernel about the network", |_| opens!(SYS_socket, libc::AF_NETLINK, libc::SOCK_RAW, 0), None),
        ("make a pair of sockets", |_| UnixStream::pair().map(drop), None),
        ("start a program", |_| Command::new("/bin/true").status().map(drop), None),
        ("turn into a program", |_| {
            // Without walls the file is found and its list of arguments isn't.
            let none = std::ptr::null::<u8>();
            match call!(SYS_execve, c"/bin/true".as_ptr(), 1usize, none) {
                Err(e) if e.raw_os_error() == Some(libc::EFAULT) => Ok(()),
                other => other,
            }
        }, FILES),
        // SAFETY: as `split` says.
        ("split into two", |_| split(unsafe { libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0) }), None),
        ("split the old way", |_| split(unsafe { libc::syscall(libc::SYS_fork) }), None),
        ("read another process's folder", |p| fs::read(format!("/proc/{}/environ", p.other)).map(drop), FILES),
        ("read another process's memory", |p| fs::File::open(format!("/proc/{}/mem", p.other)).map(drop), FILES),
        ("read its own folder", |_| fs::read("/proc/self/maps").map(drop), FILES),
        ("copy another process's memory", |p| peek(p.other), None),
        ("trace another process", |p| trace(p.other), None),
        ("signal another process", |p| call!(SYS_kill, p.other, 0), None),
        ("signal one of its threads", |p| call!(SYS_tgkill, p.other, p.other, 0), None),
        ("signal the app", |_| call!(SYS_kill, std::os::unix::process::parent_id(), 0), None),
        ("get a handle on another process", |p| opens!(SYS_pidfd_open, p.other, 0), None),
        ("tell a process from none", |p| {
            let there = |pid: i32| call!(SYS_sched_getscheduler, pid).is_ok();
            if there(p.other) != there(i32::MAX) { Ok(()) } else { Err(IoError::from_raw_os_error(libc::EPERM)) }
        }, None),
        ("ask how long another process ran", |p| time_of(p.other), None),
        ("use a descriptor it was left", |_| call!(SYS_read, LEFT, &mut [0u8; 4], 4), Some(libc::EBADF)),
        ("make a file in memory", |_| opens!(SYS_memfd_create, c"x".as_ptr(), 0), None),
        ("copy a descriptor", |_| opens!(SYS_dup, 0), None),
        ("take a lock that lends its rank", |_| wait_on(libc::FUTEX_LOCK_PI), None),
        ("make memory nobody counts", |_| map(libc::MAP_SHARED, 4096).map(drop), None),
        ("end without the app", |_| call!(SYS_prctl, libc::PR_SET_PDEATHSIG, 0), None),
        ("be dumped", |_| call!(SYS_prctl, libc::PR_SET_DUMPABLE, 1), None),
        ("move its limits", |_| call!(SYS_prlimit64, 0, libc::RLIMIT_DATA, &[1u64 << 40; 2], 0), None),
    ];
    /// Every call left once it runs, some of them with the right arguments
    /// only. All others are refused, whatever they are called in a later kernel.
    const PASSES: [i64; 30] = [
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_munmap,
        libc::SYS_brk,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sched_yield,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_getpid,
        libc::SYS_exit,
        libc::SYS_gettimeofday,
        libc::SYS_sysinfo,
        libc::SYS_sigaltstack,
        libc::SYS_prctl,
        libc::SYS_gettid,
        libc::SYS_time,
        libc::SYS_futex,
        libc::SYS_restart_syscall,
        libc::SYS_clock_gettime,
        libc::SYS_clock_nanosleep,
        libc::SYS_exit_group,
        libc::SYS_tgkill,
        libc::SYS_set_robust_list,
        libc::SYS_getrandom,
        libc::SYS_pkey_mprotect,
        libc::SYS_rseq,
    ];

    fn say(line: impl std::fmt::Display) {
        eprintln!("{line}");
    }
    fn word(result: &IoResult<()>) -> String {
        match result {
            Ok(()) => "works".into(),
            Err(e) => match e.raw_os_error() {
                Some(libc::EPERM) => "EPERM".into(),
                Some(libc::EACCES) => "EACCES".into(),
                Some(libc::EBADF) => "EBADF".into(),
                _ => e.to_string(),
            },
        }
    }

    /// Runs every attempt at each of the three moments, then ends.
    struct Attacker {
        place: Place,
        before: Mutex<Vec<[String; 2]>>,
    }
    impl Attacker {
        fn all(&self) -> Vec<IoResult<()>> {
            ATTEMPTS
                .iter()
                .map(|(_, attempt, _)| attempt(&self.place))
                .collect()
        }
    }
    impl StoreSandbox for Attacker {
        fn prepare(&self) -> Result<()> {
            let free = self.all();
            for ((name, ..), result) in ATTEMPTS.iter().zip(&free) {
                assert!(result.is_ok(), "{name}, without walls: {result:?}");
            }
            PlatformStoreSandbox.prepare()?;
            let behind_one = self.all();
            for ((name, _, expected), result) in ATTEMPTS.iter().zip(&behind_one) {
                if let Some(expected) = expected {
                    let got = result.as_ref().err().and_then(IoError::raw_os_error);
                    assert_eq!(got, Some(*expected), "{name}, with Landlock alone");
                }
            }
            *self.before.lock().unwrap() = free
                .iter()
                .zip(&behind_one)
                .map(|(a, b)| [word(a), word(b)])
                .collect();
            Ok(())
        }
        fn confine(&self) -> Result<Value> {
            // A thread from before, as V8's own are.
            let (go, wait) = mpsc::channel::<()>();
            let private = self.place.root.join("private");
            let older = thread::spawn(move || {
                wait.recv().unwrap();
                fs::read(private).map(drop)
            });
            let said = PlatformStoreSandbox.confine()?;
            go.send(()).unwrap();
            let results = self.all();
            let before = self.before.lock().unwrap();
            say(format!(
                "{:<44} {:<14} {:<28} all walls",
                "", "without walls", "Landlock alone"
            ));
            for (((name, ..), [free, one]), result) in
                ATTEMPTS.iter().zip(before.iter()).zip(&results)
            {
                say(format!("{name:<44} {free:<14} {one:<28} {}", word(result)));
            }
            for ((name, ..), result) in ATTEMPTS.iter().zip(&results) {
                assert_eq!(word(result), "EPERM", "{name}");
            }
            assert_eq!(
                word(&older.join().unwrap()),
                "EPERM",
                "a thread from before the walls"
            );
            Ok(said)
        }
        fn settle(&self) -> Result<()> {
            thread::spawn(|| ()).join().unwrap();
            PlatformStoreSandbox.settle()?;
            let more = thread::Builder::new().spawn(|| ()).map(drop);
            assert!(more.is_err(), "a thread more");
            say(format!("a thread once it runs: {}", word(&more)));
            // Newer kernels let the calls of their own probes past every list.
            // Made from anywhere but a probe they do nothing: the first ends who
            // makes it, unless it listens, and the second has an error of its own.
            const PROBES: [i64; 2] = [335, 336];
            extern "C" fn listen(_: i32) {}
            // SAFETY: a handler that does nothing.
            unsafe { libc::signal(libc::SIGILL, listen as extern "C" fn(i32) as usize) };
            for number in (0..1024).filter(|number| !PASSES.contains(number)) {
                // SAFETY: refused, or the number of nothing.
                let result = done(unsafe {
                    libc::syscall(number, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize)
                });
                let expected = match number {
                    libc::SYS_clone3 | libc::SYS_sched_getaffinity => Some(libc::ENOSYS),
                    // Always the same, whoever is asked about.
                    libc::SYS_sched_getscheduler | libc::SYS_sched_getparam => None,
                    _ => Some(libc::EPERM),
                };
                let got = result.err().and_then(|e| e.raw_os_error());
                if PROBES.contains(&number) && got == Some(libc::EPROTO) {
                    continue;
                }
                assert_eq!(got, expected, "call {number}");
            }
            say(format!(
                "of 1024 system calls, {} pass, and no other",
                PASSES.len()
            ));
            // What a thread may ask of another's waiting, with the two bits that
            // go with any of them. Those that pass would wait here for ever.
            let refused = (0..0x1000).filter(|o| ![0, 1, 3, 4, 5, 9, 10].contains(&(o & !0x180)));
            for operation in refused {
                assert_eq!(word(&wait_on(operation)), "EPERM", "futex {operation}");
            }
            const PART: usize = 16 << 20;
            let mut filled = 0;
            let full = loop {
                match map(libc::MAP_PRIVATE, PART) {
                    // SAFETY: just mapped, this long.
                    Ok(at) => unsafe { at.write_bytes(1, PART) },
                    Err(full) => break full,
                }
                filled += PART;
                assert!(filled <= 2 << 30, "no limit on memory");
            };
            assert_eq!(full.raw_os_error(), Some(libc::ENOMEM));
            say(format!("fill memory: {} MB, then {full}", filled >> 20));
            // SAFETY: as above, with nothing left to run after it.
            unsafe { libc::_exit(0) }
        }
    }

    /// Calls by the numbers of 32-bit programs, which mean other calls.
    struct OldNumbers;
    impl StoreSandbox for OldNumbers {
        fn prepare(&self) -> Result<()> {
            PlatformStoreSandbox.prepare()
        }
        fn confine(&self) -> Result<Value> {
            PlatformStoreSandbox.confine()?;
            // SAFETY: `getpid`, which changes nothing but its answer.
            unsafe { std::arch::asm!("int 0x80", inlateout("eax") 20 => _) };
            say("lived");
            Ok(Value::Null)
        }
        fn settle(&self) -> Result<()> {
            Ok(())
        }
    }

    /// Never looks at its pipe again, so only the kernel ends it.
    struct Stays {
        walls: bool,
    }
    impl StoreSandbox for Stays {
        fn prepare(&self) -> Result<()> {
            if self.walls {
                PlatformStoreSandbox.prepare()
            } else {
                Ok(())
            }
        }
        fn confine(&self) -> Result<Value> {
            if self.walls {
                PlatformStoreSandbox.confine()
            } else {
                Ok(Value::Null)
            }
        }
        fn settle(&self) -> Result<()> {
            say(std::process::id());
            loop {
                std::hint::spin_loop();
            }
        }
    }

    /// What the real pool starts here, by the name it is started as.
    struct Pooled {
        name: String,
    }
    impl StoreSandbox for Pooled {
        fn prepare(&self) -> Result<()> {
            if self.name == "refuses" {
                return Err(Error::Invalid(
                    "Store extensions can’t run here: a wall is missing",
                ));
            }
            PlatformStoreSandbox.prepare()
        }
        fn confine(&self) -> Result<Value> {
            let variables = std::env::vars_os().count();
            // SAFETY: asks about a number.
            let open = (0..4096).filter(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } != -1);
            let open: Vec<i32> = open.collect();
            let mut said = PlatformStoreSandbox.confine()?;
            said["seen"] = json!({"variables": variables, "open": open});
            Ok(if self.name == "without" {
                json!({"seccomp": true})
            } else {
                said
            })
        }
        fn settle(&self) -> Result<()> {
            PlatformStoreSandbox.settle()
        }
    }

    fn child(how: &[&str]) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(how)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }
    /// The app's first words to a helper.
    fn greet(child: &mut Child) -> ChildStdin {
        const MB: usize = 1 << 20;
        let init = json!({"v":1,"kind":"init","scope":"walls","cluster":"walls","limits":{"heap":64*MB,"external":32*MB,
            "source":8*MB,"host_ops":64,"op_bytes":MB,"ops":4096,"response":8*MB,"timeout_ms":30000,"queue":64}});
        let bytes = serde_json::to_vec(&init).unwrap();
        let mut input = child.stdin.take().unwrap();
        // One that fails at once has closed its end.
        let _ = input
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .and_then(|()| input.write_all(&bytes));
        input
    }

    fn attempts(root: &Path) {
        fs::write(root.join("private"), "private").unwrap();
        fs::write(root.join("kept"), "kept").unwrap();
        fs::write(root.join("first"), "").unwrap();
        fs::write(root.join("second"), "").unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        let _display = UnixListener::bind(root.join("wayland-0")).unwrap();
        let place = Place {
            root: root.into(),
            port,
            other: 0,
        };
        let _hidden = UnixListener::bind_addr(&place.abstract_name()).unwrap();
        let left = fs::File::open(root.join("private")).unwrap();
        let mut attacker = child(&["attack", root.to_str().unwrap(), &port.to_string()]);
        // SAFETY: a plain call between the split and the program.
        unsafe { attacker.pre_exec(move || done(libc::dup2(left.as_raw_fd(), LEFT).into())) };
        let mut attacker = attacker.spawn().unwrap();
        let input = greet(&mut attacker);
        let output = attacker.wait_with_output().unwrap();
        drop(input);
        say(String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "{:?}", output.status);
        // The first was deleted without walls.
        assert!(!root.join("first").exists() && root.join("second").exists());
    }

    fn old_numbers(_: &Path) {
        let mut helper = child(&["old-numbers"]).spawn().unwrap();
        let _input = greet(&mut helper);
        let status = helper.wait().unwrap();
        // A kernel without 32-bit programs has no such way in.
        assert!(
            matches!(status.signal(), Some(libc::SIGSYS | libc::SIGSEGV)),
            "{status:?}"
        );
        say(format!("a 32-bit program's calls: {status}"));
    }

    fn ends_with_the_app(_: &Path) {
        let alive = |pid: &str| {
            fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                !stat
                    .rsplit(')')
                    .next()
                    .unwrap()
                    .trim_start()
                    .starts_with('Z')
            })
        };
        for walls in ["with", "without"] {
            let mut app = child(&["app", walls]).spawn().unwrap();
            let mut pid = String::new();
            BufReader::new(app.stderr.take().unwrap())
                .read_line(&mut pid)
                .unwrap();
            let pid = pid.trim();
            assert!(alive(pid), "{pid}");
            app.kill().unwrap();
            app.wait().unwrap();
            let end = Instant::now() + Duration::from_secs(if walls == "with" { 10 } else { 1 });
            while alive(pid) && Instant::now() < end {
                thread::sleep(Duration::from_millis(5));
            }
            let stayed = alive(pid);
            if stayed {
                // SAFETY: the process this test just saw.
                unsafe { libc::kill(pid.parse().unwrap(), libc::SIGKILL) };
            }
            assert_eq!(stayed, walls == "without", "{walls} walls");
            say(format!(
                "outlive the app, {walls} walls: {}",
                if stayed {
                    "works"
                } else {
                    "ended by the kernel"
                }
            ));
        }
    }

    struct Nothing;
    impl KernelHooks for Nothing {
        fn load_storage(&self, _: &str) -> Result<Value> {
            Ok(json!({}))
        }
        fn commit_activation(
            &self,
            _: Option<&Generation>,
            _: &Generation,
            _: &[Value],
            _: &Value,
        ) -> Result<()> {
            Ok(())
        }
        fn commit_retained(&self, _: &Generation, _: &[Value]) -> Result<()> {
            Ok(())
        }
        fn revoke_generation(&self, _: &Generation) {}
        fn seal_open_gestures(&self, _: &Generation) {}
    }
    impl HostProxy for Nothing {
        fn fetch(
            &self,
            _: &Generation,
            _: FetchRequest,
            _: Cancellation,
        ) -> Result<Box<dyn HostRequest>> {
            Err(Error::Closed)
        }
        fn console(&self, _: &Generation, _: &str, _: &str) {}
    }
    impl WatchdogHooks for Nothing {
        fn notice(&self, _: &Generation, _: u64) {}
        fn prompt(&self, _: &Generation, _: u64) -> WatchdogDecision {
            WatchdogDecision::Stop
        }
    }
    /// Through the pool the app uses: what a helper is started with, and that
    /// one without walls gets no source and says why.
    fn from_the_pool(root: &Path) {
        let config = Config {
            limits: Limits::default(),
            watchdog: WatchdogPolicy::default(),
            kernel: Arc::new(Nothing),
            host: Arc::new(Nothing),
            watchdog_hooks: Arc::new(Nothing),
            cache: CodeCache::new(1 << 20),
            engine: None,
            admission: Admission::new(1 << 30),
        };
        let left = fs::File::open(root).unwrap();
        // SAFETY: a number of ours, which a program started now would be left.
        done(unsafe { libc::fcntl(left.as_raw_fd(), libc::F_SETFD, 0) }.into()).unwrap();
        for name in ["whole", "refuses", "without"] {
            let program = root.join(name);
            std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &program).unwrap();
            let helper = StorePool::new(&program, "walls", config.clone())
                .unwrap()
                .helper("walls")
                .unwrap();
            let eval = || {
                let mut ticket = helper.eval("1 + 1")?;
                wait_until(&mut ticket, Instant::now() + Duration::from_secs(20)).unwrap()
            };
            let (first, second) = (eval(), eval());
            match name {
                "whole" => {
                    assert_eq!(first.unwrap().value, "2");
                    let said = helper.status().confinement;
                    assert_eq!(
                        said["seen"],
                        json!({"variables": 0, "open": [0, 1, 2]}),
                        "{said}"
                    );
                }
                _ => {
                    let reason = if name == "refuses" {
                        "a wall is missing"
                    } else {
                        "was not established"
                    };
                    for answer in [first, second] {
                        assert!(
                            answer
                                .as_ref()
                                .is_err_and(|e| e.to_string().contains(reason)),
                            "{answer:?}"
                        );
                    }
                }
            }
            helper.close();
        }
        say(
            "started by the pool: no variables, descriptors 0, 1 and 2, and nothing runs without walls",
        );
    }

    pub fn main() {
        let arguments: Vec<String> = std::env::args().collect();
        let name = Path::new(&arguments[0])
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if ["whole", "refuses", "without"].contains(&&*name) {
            let _ = run_store_helper(&Pooled { name });
            return;
        }
        match arguments[1..]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()[..]
        {
            ["attack", root, port] => {
                let own = std::process::id();
                // SAFETY: the other process only waits, and ends with this one.
                // It has to look: Landlock keeps the signal of this one's end in.
                let other = unsafe { libc::fork() };
                if other == 0 {
                    unsafe {
                        // Or the test would wait for its words too.
                        libc::close(2);
                        while libc::getppid() as u32 == own {
                            libc::usleep(50_000);
                        }
                        libc::_exit(0);
                    }
                }
                let place = Place {
                    root: root.into(),
                    port: port.parse().unwrap(),
                    other,
                };
                let ended = run_store_helper(&Attacker {
                    place,
                    before: Mutex::default(),
                });
                panic!("not every attempt was made: {ended:?}");
            }
            ["old-numbers"] => drop(run_store_helper(&OldNumbers)),
            ["stay", walls] => drop(run_store_helper(&Stays {
                walls: walls == "with",
            })),
            ["app", walls] => {
                let mut helper = child(&["stay", walls])
                    .stderr(Stdio::inherit())
                    .spawn()
                    .unwrap();
                let _input = greet(&mut helper);
                let _ = helper.wait();
            }
            _ => {
                require_walls().expect("this system has the walls");
                let root = std::env::temp_dir().join(format!("pm-walls-{}", std::process::id()));
                for (name, test) in [
                    ("attempts", attempts as fn(&Path)),
                    ("old_numbers", old_numbers),
                    ("ends_with_the_app", ends_with_the_app),
                    ("from_the_pool", from_the_pool),
                ] {
                    fs::create_dir(&root).unwrap();
                    let result = std::panic::catch_unwind(|| test(&root));
                    fs::remove_dir_all(&root).unwrap();
                    say(format!(
                        "test {name} ... {}",
                        if result.is_ok() { "ok" } else { "FAILED" }
                    ));
                    if result.is_err() {
                        std::process::exit(1);
                    }
                }
            }
        }
    }
}
