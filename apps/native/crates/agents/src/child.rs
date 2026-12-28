//! What a process Powermove starts must not inherit from the thread that
//! starts it.
use std::process::Command;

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
}
