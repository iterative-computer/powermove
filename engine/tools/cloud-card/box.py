"""Runs one program in an empty box: no network, nobody else's files or processes, limits, a list of system calls.

  sudo python3 box.py JOB.json      exit code of the program, or 125 if the box could not be built

JOB is {"run": [...], "files": [...], "devices": [...], "in": DIR, "out": DIR, "calls": [...] or null,
        "memory": bytes, "processes": n, "file": bytes, "without": [walls to leave out], "sys": true to show /sys, or a list of places in it}.
Walls: files, processes, network, user, calls, limits.
To be like the walls of pm-box (docs/engine/walls.md) it may have "only": the whole list of system calls (any other is one the kernel doesn't have), "fork" among them if it may
start programs, "ioctl:socket" if it may ask sockets things, and "prctl:NAME" for each thing prctl may do; "show": [[folder, where the box has it], ...]; and "proc": "own" for a
/proc with nothing but its own processes.
"""
import ctypes, json, os, resource, shutil, struct, subprocess, sys

libc = ctypes.CDLL(None, use_errno=True)
NEW = {"processes": 0x20000000, "network": 0x40000000}
MOUNTS_IPC_NAMES = 0x20000 | 0x08000000 | 0x04000000
BIND, REC, PRIVATE, REMOUNT, RDONLY, NOSUID, NODEV, NOEXEC = 0x1000, 0x4000, 0x40000, 0x20, 1, 2, 4, 8
NOBODY = 61234
# What any program needs, beside what the traced one used.
BASE = """read write readv writev pread64 pwrite64 openat close lseek mmap munmap mprotect mremap madvise brk fstat newfstatat statx
faccessat faccessat2 readlinkat readlink access getdents64 dup dup3 pipe2 fcntl ioctl poll ppoll clone clone3 execve wait4 exit exit_group
futex set_tid_address set_robust_list rseq rt_sigaction rt_sigprocmask rt_sigreturn sigaltstack getpid gettid getppid getuid geteuid
getgid getegid tgkill sched_yield sched_getaffinity clock_gettime clock_nanosleep nanosleep getrandom prlimit64 uname arch_prctl
getcwd ftruncate restart_syscall""".split()
# Never, whatever the program tried: each is a way out, or a way at the kernel that drawing has no use for.
NEVER = set("""socket socketpair connect bind listen accept accept4 ptrace process_vm_readv process_vm_writev pidfd_getfd mount umount2
move_mount open_tree fsopen fsmount fsconfig fspick pivot_root chroot unshare setns bpf perf_event_open keyctl add_key request_key
io_uring_setup io_uring_enter io_uring_register userfaultfd init_module finit_module delete_module kexec_load kexec_file_load reboot
swapon swapoff mknod mknodat open_by_handle_at name_to_handle_at personality syslog acct quotactl iopl ioperm""".split())


def call(result, what):
    if result != 0:
        raise OSError(ctypes.get_errno(), f"{what}: {os.strerror(ctypes.get_errno())}")


def mount(source, target, kind=None, flags=0, data=None):
    e = lambda s: s.encode() if s else None
    call(libc.mount(e(source), e(target), e(kind), ctypes.c_ulong(flags), e(data)), f"mount {target}")


def numbers():
    out = subprocess.run(["gcc", "-E", "-dM", "-include", "sys/syscall.h", "-x", "c", "/dev/null"], capture_output=True, text=True, check=True)
    return {p[1][5:]: int(p[2]) for p in map(str.split, out.stdout.splitlines()) if len(p) == 3 and p[1].startswith("__NR_") and p[2].isdigit()}


PRCTL = {"PR_SET_PDEATHSIG": 1, "PR_GET_DUMPABLE": 3, "PR_SET_DUMPABLE": 4, "PR_SET_NAME": 15, "PR_GET_NAME": 16, "PR_CAPBSET_READ": 23, "PR_SET_TIMERSLACK": 29,
         "PR_SET_THP_DISABLE": 41, "PR_SET_VMA": 0x53564D41}


def call_filter(names, only=None):
    """A seccomp program: listed calls pass, all others get "not permitted"; no new namespaces through clone."""
    known = numbers()
    names = {*BASE, *names} - NEVER if only is None else set(only)
    allowed = sorted({known[n] for n in names - {"clone", "clone3"} if n in known})
    refuse, allow, missing = 0x00050001, 0x7FFF0000, 0x00050026
    arch = {"x86_64": 0xC000003E, "aarch64": 0xC00000B7}[os.uname().machine]
    op = lambda code, k, t=0, f=0: struct.pack("HBBI", code, t, f, k)
    # Load the architecture and the number; every other architecture (and x32's high numbers) falls through to a refusal.
    code = [op(0x20, 4), op(0x15, arch, 1, 0), op(0x06, 0x80000000), op(0x20, 0)]
    code += [op(0x15, known["clone3"], 0, 1), op(0x06, missing)]
    # Nothing more to ask, or only threads.
    end = [op(0x06, allow)] if only is None or "fork" in only else [op(0x45, 0x10000, 0, 1), op(0x06, allow), op(0x06, refuse)]
    code += [op(0x15, known["clone"], 0, 3 + len(end)), op(0x20, 16), op(0x45, 0x7E020000, 0, 1), op(0x06, refuse), *end]
    for name in names:
        if name.startswith("prctl:") and name[6:] in PRCTL:
            code += [op(0x15, known["prctl"], 0, 4), op(0x20, 16), op(0x15, PRCTL[name[6:]], 0, 1), op(0x06, allow), op(0x20, 0)]
    if only is not None and "ioctl:socket" not in only:
        # Their letters are 0x89 and 0x8b.
        code += [op(0x15, known["ioctl"], 0, 5), op(0x20, 24), op(0x54, 0xFF00), op(0x15, 0x8900, 1, 0), op(0x15, 0x8B00, 0, 1), op(0x06, refuse), op(0x20, 0)]
    for n in allowed:
        code += [op(0x15, n, 0, 1), op(0x06, allow)]
    code.append(op(0x06, refuse if only is None else missing))
    return b"".join(code), len(code)


def limit(job):
    """Memory and processes, through a control group. 0 in cgroup.procs is this process."""
    group = "/sys/fs/cgroup/cloud-card"
    try:
        os.makedirs(group, exist_ok=True)
        for name, value in (("memory.max", job["memory"]), ("pids.max", job["processes"]), ("cgroup.procs", 0)):
            with open(f"{group}/{name}", "w") as f:
                f.write(str(value))
        if os.path.exists(f"{group}/memory.swap.max"):
            with open(f"{group}/memory.swap.max", "w") as f:
                f.write("0")
        return
    except OSError as e:
        print(f"box: no control group ({e}); only the process count is limited", file=sys.stderr)
    resource.setrlimit(resource.RLIMIT_NPROC, (job["processes"],) * 2)


def fill(root, job):
    """Copies what the program opens into the empty root, and puts its devices there."""
    for path in job["files"]:
        real = os.path.realpath(path)
        if not os.path.isfile(real):
            continue
        for place in {path, real}:
            target = root + os.path.normpath(place)
            os.makedirs(os.path.dirname(target), exist_ok=True)
            if not os.path.exists(target):
                shutil.copy(real, target)
                os.chmod(target, 0o755 if os.access(real, os.X_OK) else 0o644)
    for path in ["/dev/null", "/dev/zero", "/dev/urandom", *job["devices"]]:
        if os.path.exists(path):
            os.makedirs(os.path.dirname(root + path), exist_ok=True)
            open(root + path, "w").close()
            mount(path, root + path, flags=BIND)
    for name in ("tmp", "dev/shm", "proc", "sys"):
        os.makedirs(f"{root}/{name}", exist_ok=True)
    for place in ["/sys"] if job.get("sys") is True else job.get("sys") or []:
        if os.path.isdir(place):
            os.makedirs(root + place, exist_ok=True)
        elif os.path.isfile(place):
            os.makedirs(os.path.dirname(root + place), exist_ok=True)
            open(root + place, "w").close()
        else:
            continue
        mount(place, root + place, flags=BIND)
        mount(None, root + place, flags=BIND | REMOUNT | RDONLY | NOSUID | NODEV | NOEXEC)
    for folder, place in job.get("show", []):
        os.makedirs(root + place, exist_ok=True)
        mount(folder, root + place, flags=BIND)
        mount(None, root + place, flags=BIND | REMOUNT | RDONLY | NOSUID | NODEV)
    if job.get("show") and not os.path.lexists(f"{root}/lib64"):
        os.symlink("lib", f"{root}/lib64")
    mount("tmpfs", f"{root}/tmp", "tmpfs", NOSUID | NODEV, "size=1g,mode=1777")
    mount("tmpfs", f"{root}/dev/shm", "tmpfs", NOSUID | NODEV | NOEXEC, "size=1g,mode=1777")


def give(root, job):
    """The job's folder to read, at /in, and the one to write, at /out."""
    for name, flags in (("in", RDONLY), ("out", 0)):
        os.makedirs(f"{root}/{name}", exist_ok=True)
        mount(job[name], f"{root}/{name}", flags=BIND)
        mount(None, f"{root}/{name}", flags=BIND | REMOUNT | NOSUID | NODEV | flags)


def main(job):
    walls = {"files", "processes", "network", "user", "calls", "limits"} - set(job.get("without", []))
    program = call_filter(job.get("calls") or [], job.get("only")) if "calls" in walls else None
    call(libc.unshare(sum(flag for wall, flag in NEW.items() if wall in walls) | MOUNTS_IPC_NAMES), "unshare")
    child = os.fork()
    if child:
        status = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
        sys.exit(status if status >= 0 else 128 - status)
    mount(None, "/", flags=REC | PRIVATE)
    root = "/mnt" if "files" in walls else ""
    if root:
        mount("tmpfs", root, "tmpfs", NOSUID, "mode=755")
        fill(root, job)
    give(root, job)
    if "limits" in walls:
        limit(job)
        resource.setrlimit(resource.RLIMIT_FSIZE, (job["file"],) * 2)
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_NOFILE, (1024, 1024))
    if root:
        # A fresh /proc shows only this box's processes. Without that wall it would show everyone's, so there is none.
        if "processes" in walls:
            mount("proc", f"{root}/proc", "proc", NOSUID | NODEV | NOEXEC, "subset=pid,hidepid=invisible" if job.get("proc") == "own" else None)
        os.makedirs(f"{root}/old")
        os.chdir(root)
        call(libc.pivot_root(b".", b"old"), "pivot_root")
        os.chdir("/")
        call(libc.umount2(b"/old", 2), "umount")
        os.rmdir("/old")
        mount(None, "/", flags=REMOUNT | RDONLY | NOSUID)
    call(libc.prctl(38, 1, 0, 0, 0), "no_new_privs")
    if "user" in walls:
        os.setgroups([])
        os.setresgid(NOBODY, NOBODY, NOBODY)
        os.setresuid(NOBODY, NOBODY, NOBODY)
    if program:
        code, n = program
        held = ctypes.create_string_buffer(code)
        call(libc.prctl(22, 2, ctypes.byref(struct_fprog(n, ctypes.addressof(held))), 0, 0), "seccomp")
    os.execve(job["run"][0], job["run"], {"PATH": "/usr/bin:/bin", "HOME": "/tmp", **job.get("env", {})})


class struct_fprog(ctypes.Structure):
    _fields_ = [("n", ctypes.c_ushort), ("filter", ctypes.c_void_p)]


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    try:
        with open(sys.argv[1]) as f:
            main(json.load(f))
    except Exception as e:
        print(f"box: {type(e).__name__}: {e}", file=sys.stderr)
        os._exit(125)
