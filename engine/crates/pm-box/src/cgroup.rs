//! What a box may use: memory and processes, held by the kernel for
//! everything in it together. And its end: all of it at once.

use std::fs;
use std::io::{Error, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ALL: &str = "/sys/fs/cgroup";

pub struct Group(PathBuf);

impl Group {
    /// The group of all boxes, empty: whatever an earlier one left is ended.
    pub fn all() -> Result<Group> {
        let limits = || fs::write(format!("{ALL}/cgroup.subtree_control"), "+memory +pids");
        // In a container this process may be in the topmost group itself,
        // which then can't have others with limits in it: it goes aside.
        if limits().is_err() {
            let aside = format!("{ALL}/machine");
            fs::create_dir_all(&aside)?;
            fs::write(format!("{aside}/cgroup.procs"), "0")?;
            limits()?;
        }
        let group = Group(Path::new(ALL).join("powermove"));
        if group.0.exists() {
            for left in fs::read_dir(&group.0)?.flatten().filter(|e| e.path().is_dir()) {
                Group(left.path()).end()?;
            }
            group.end()?;
        }
        fs::create_dir(&group.0)?;
        fs::write(group.0.join("cgroup.subtree_control"), "+memory +pids")?;
        // Nothing of a job is ever swapped out to a disk.
        group.set("memory.swap.max", 0)?;
        Ok(group)
    }

    /// A group in this one, with `memory` bytes and `processes` threads and
    /// processes at most.
    pub fn inner(&self, name: &str, memory: u64, processes: u64) -> Result<Group> {
        let group = Group(self.0.join(name));
        fs::create_dir(&group.0)?;
        group.set("memory.max", memory & !0xffff)?;
        group.set("memory.swap.max", 0)?;
        group.set("memory.oom.group", 1)?;
        group.set("pids.max", processes)?;
        Ok(group)
    }

    /// Sets a limit, and sees that it is one now.
    fn set(&self, name: &str, value: u64) -> Result<()> {
        let path = self.0.join(name);
        fs::write(&path, value.to_string())?;
        match fs::read_to_string(&path)?.trim().parse() {
            Ok(now) if value == now => Ok(()),
            _ => Err(Error::other(format!("{name} didn't take"))),
        }
    }

    pub fn add(&self, pid: i32) -> Result<()> {
        fs::write(self.0.join("cgroup.procs"), pid.to_string())
    }

    /// Whether `pid` is in here.
    pub fn holds(&self, pid: i32) -> bool {
        fs::read_to_string(self.0.join("cgroup.procs"))
            .is_ok_and(|all| all.lines().any(|line| line.parse() == Ok(pid)))
    }

    /// Whether the kernel ended it for want of memory.
    pub fn ran_out(&self) -> bool {
        fs::read_to_string(self.0.join("memory.events")).is_ok_and(|all| {
            all.lines().any(|line| line.starts_with("oom_kill ") && !line.ends_with(" 0"))
        })
    }

    /// The most memory it had at once.
    pub fn peak(&self) -> u64 {
        fs::read_to_string(self.0.join("memory.peak"))
            .ok()
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Ends everything in here, waits until it is gone, and removes the group.
    pub fn end(&self) -> Result<()> {
        fs::write(self.0.join("cgroup.kill"), "1")?;
        let until = Instant::now() + Duration::from_secs(10);
        // A process is only gone from its group once whoever started it knows.
        loop {
            match fs::remove_dir(&self.0) {
                Ok(()) => return Ok(()),
                Err(e) if Instant::now() > until => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}
