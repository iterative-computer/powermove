//! How Powermove starts and ends an agent's processes: what one must not
//! inherit from the thread that starts it, and a group of its own, so that
//! ending it ends what it started too.
use std::{
    process::{Child, Command},
    time::{Duration, Instant},
};

/// Start `command` with no signal blocked.
///
/// A child keeps its parent thread's signal mask, through every program it
/// runs in turn. The app blocks SIGTERM on every thread (`route_sigterm`), and
/// a dispatch queue's threads block nearly all of them. An agent started from
/// one never hears SIGCHLD: Codex then reported no shell command as finished
/// and left each one a zombie. Nor could SIGTERM stop it.
///
/// The mask is cleared in the child, between fork and exec: clearing it on
/// this thread around the spawn could deliver the app's own signals to it.
pub fn own_signals(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: only async-signal-safe calls on a local set.
        unsafe {
            command.pre_exec(|| {
                let mut none = std::mem::zeroed();
                if libc::sigemptyset(&mut none) != 0
                    || libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut()) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command
}

/// Start `command` with its own signals (`own_signals`) and as the leader of
/// a process group, which `end` ends whole.
pub fn own_group(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    own_signals(command)
}
/// Ends a child started with `own_group` and everything left in its group:
/// asked first, for as long as `grace`, then killed.
pub fn end(child: &mut Child, grace: Duration) {
    // A group outlives its leader while anything is left in it, and its id
    // isn't given to another process for that long.
    let group = child.id() as i32;
    let signal = |signal| {
        #[cfg(unix)]
        // SAFETY: signals only the group this child leads.
        unsafe {
            libc::kill(-group, signal);
        }
    };
    if !grace.is_zero() {
        signal(libc::SIGTERM);
        let end = Instant::now() + grace;
        while Instant::now() < end && !child.try_wait().is_ok_and(|status| status.is_some()) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    signal(libc::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    /// `sh` asks to be terminated: it lives on only where SIGTERM is blocked.
    fn ended(fix: bool) -> std::process::Output {
        std::thread::spawn(move || {
            // As on one of a dispatch queue's threads.
            unsafe {
                let mut all = std::mem::zeroed();
                libc::sigfillset(&mut all);
                assert_eq!(libc::pthread_sigmask(libc::SIG_SETMASK, &all, std::ptr::null_mut()), 0);
            }
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "kill -TERM $$; echo survived"]);
            if fix {
                own_signals(&mut command);
            }
            command.output().unwrap()
        })
        .join()
        .unwrap()
    }

    #[test]
    fn a_child_hears_signals_its_starting_thread_blocks() {
        assert_eq!(ended(false).stdout, b"survived\n", "the mask is inherited");
        let own = ended(true);
        assert_eq!(own.status.signal(), Some(libc::SIGTERM), "{own:?}");
        assert!(own.stdout.is_empty());
    }

    /// What the child started ends with it, also when that ignores SIGTERM.
    #[test]
    fn ending_a_child_ends_what_it_started() {
        use std::io::{BufRead as _, BufReader};
        for grace in [Duration::ZERO, Duration::from_millis(200)] {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", "(trap '' TERM; sleep 60) & echo $!; wait"])
                .stdout(std::process::Stdio::piped());
            let mut child = own_group(&mut command).spawn().unwrap();
            let mut line = String::new();
            BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
            let started: i32 = line.trim().parse().unwrap();
            let gone = || unsafe { libc::kill(started, 0) } != 0;
            assert!(!gone());
            end(&mut child, grace);
            // Nobody's child now: the system reaps it in its own time.
            let limit = Instant::now() + Duration::from_secs(5);
            while !gone() && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(gone(), "{grace:?}");
        }
    }
}
