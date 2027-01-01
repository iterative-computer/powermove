"""Draws whole projects on this machine as a machine of ours would, and writes down what that took.

  sudo python3 rehearse.py KIT OUT [--until EPOCH] [--scratch DIR] [--encoder DIR] [--stand-in]

KIT has:
  machine/          what machine.sh made: base and one engine; complete when machine.here lies beside it
  machine.sh, box.py, calls.rs    of this source: the last is the list of system calls the walls allow
  tests/<name>      the engine's tests that ask the card about its pictures, as programs; may be missing
  projects/<name>/  folders a Mac packed (docs/engine/sent-folder.md). `tiny` is only for learning, see below.
A project may still be on its way here: its folder is complete when <name>.here lies beside it. `last` beside them: no more come.

For each project `pm-machine` runs as it is, as root, against a stand-in for our server on this machine. Where the walls or the
encoder can't be, the same programs run without walls, or draw a few pictures, so that something is known all the same.

Then it learns what the card's driver wants that the walls don't have: `tiny` is drawn under strace without walls, and what was used
and isn't allowed is given to a box like ours (box.py), then taken away again piece by piece, until only what it can't do
without is left. That is for this rehearsal alone: `pm-machine` has no such setting.

OUT/rehearsal.json is written after every step, the videos beside it. Only for a throwaway machine.
"""
import argparse, glob, hashlib, http.server, json, os, re, secrets, shutil, signal, socket, subprocess, sys, threading, time, urllib.parse, uuid

options = argparse.ArgumentParser(usage=__doc__)
options.add_argument("kit")
options.add_argument("out")
options.add_argument("--until", type=float, default=time.time() + 900, help="when it has to be over")
options.add_argument("--scratch", help="a folder on the large disk, for what a job keeps on disk")
options.add_argument("--encoder", help="a folder with the driver's encoder library, where the machine came without it")
options.add_argument("--stand-in", action="store_true", help="software takes the card's place: that tries this, not a card")
options = options.parse_args()
KIT, OUT = os.path.abspath(options.kit), os.path.abspath(options.out)
HERE, WORK = "/opt/powermove", "/run/rehearsal"
END = options.until
OPENERS = 8
said = {"steps": {}, "projects": {}, "walls": {}, "learned": {}, "tests": {}, "notes": []}


def save():
    with open(f"{OUT}/rehearsal.new", "w") as f:
        json.dump(said, f, indent=1)
    os.chmod(f"{OUT}/rehearsal.new", 0o644)
    os.replace(f"{OUT}/rehearsal.new", f"{OUT}/rehearsal.json")


def tell(*words):
    print(" ".join(map(str, words)), flush=True)


def left():
    return END - time.time()


def run(*command, limit=60, **more):
    """Exit code, output, errors; -1 when it took too long or couldn't start."""
    limit = min(limit, left())
    if limit <= 1:
        return -1, "", "no time left"
    try:
        r = subprocess.run(command, capture_output=True, timeout=limit, stdin=subprocess.DEVNULL, **more)
        return r.returncode, r.stdout.decode(errors="replace"), r.stderr.decode(errors="replace")
    except subprocess.TimeoutExpired:
        return -1, "", f"stopped after {limit:.0f} s"
    except OSError as e:
        return -1, "", str(e)


def text(path):
    try:
        with open(path) as f:
            return f.read()
    except OSError:
        return ""


# ---- the machine

def set_up():
    need = {"cryptsetup": "cryptsetup-bin", "mkfs.ext4": "e2fsprogs", "strace": "strace", "gcc": "gcc"}
    path = os.environ["PATH"] = os.environ.get("PATH", "") + ":/usr/sbin:/sbin"
    missing = [package for program, package in need.items() if not shutil.which(program, path=path)]
    if missing:
        install = ["env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "-o", "DPkg::Lock::Timeout=60", "-qq"]
        run(*install, "update", limit=120)
        code, _, why = run(*install, "install", "-y", "--no-install-recommends", "--no-upgrade", *missing, *(["libc6-dev"] if "gcc" in missing else []), limit=180)
        if code:
            said["notes"].append(f"packages: {why[-200:]}")
    here = lambda what: os.path.exists(f"{KIT}/{what}")
    while not here("machine.here"):
        if left() < 60 or here("projects/last"):
            raise RuntimeError("our programs never came")
        time.sleep(0.5)
    shutil.rmtree(HERE, ignore_errors=True)
    shutil.copytree(f"{KIT}/machine", HERE)
    if options.scratch:
        # pm-machine keeps a large job in /var/tmp, which may be on a small disk.
        os.makedirs(options.scratch, exist_ok=True)
        small, large = shutil.disk_usage("/var/tmp").total, shutil.disk_usage(options.scratch).total
        if large > small and run("mount", "--bind", options.scratch, "/var/tmp")[0] == 0:
            said["notes"].append(f"/var/tmp has {small / 2**30:.0f} GiB; the scratch disk was put on one of {large / 2**30:.0f} GiB")
    # Some of the card's device files are only there after something used it, and no box can make them.
    cards = lambda: sorted(d for d in glob.glob("/dev/nvidia*") if not os.path.isdir(d))
    before, wait = cards(), min(time.time() + 120, END - 120)
    while not here("projects/tiny.here") and not here("projects/last") and time.time() < wait:
        time.sleep(0.5)
    warm = without_walls(f"{KIT}/projects/tiny", f"{WORK}/open/warm.mp4", limit=90) if here("projects/tiny.here") else {}
    code, _, why = run("bash", f"{KIT}/machine.sh", "card", HERE, limit=120)
    if options.encoder and os.path.isdir(options.encoder) and not glob.glob(f"{HERE}/card/lib/libnvidia-encode.so*"):
        os.makedirs(f"{HERE}/card/lib", exist_ok=True)
        shutil.copy(f"{options.encoder}/libnvidia-encode.so.1", f"{HERE}/card/lib/")
        said["notes"].append("the driver's encoder library was missing here and came from its own package")
    # Boxes aren't started where dumps go through a socket (docs/engine/walls.md), and the server would hear nothing. Here that is put aside.
    dumps = text("/proc/sys/kernel/core_pattern").strip()
    if dumps.startswith("@"):
        code_, _, why_ = run("sh", "-c", "echo core >/proc/sys/kernel/core_pattern")
        said["notes"].append("this machine hands dumps to a program through a socket: pm-machine doesn't start there" + (f", and it could not be changed: {why_[-100:]}" if code_ else ". It was changed for this rehearsal; a machine of ours needs it changed too"))
    if not warm.get("finished"):
        said["notes"].append("nothing was drawn before the card's device files were listed: some may be missing from the list")
    said["card"] = {"code": code, "why": why[-300:], "before": before, "after": cards(), "warm": {k: warm.get(k) for k in ("finished", "said")}, "devices": text(f"{HERE}/card/devices").split(),
                    "libraries": len(os.listdir(f"{HERE}/card/lib")) if os.path.isdir(f"{HERE}/card/lib") else 0}
    said["machine"] = {"cores": os.cpu_count(), "memory": int(re.search(r"MemTotal:\s+(\d+)", text("/proc/meminfo"))[1]) * 1024, "kernel": os.uname().release,
                       "groups": os.path.exists("/sys/fs/cgroup/cgroup.controllers"), "dumps": dumps[:200], "mapper": os.path.exists("/dev/mapper/control")}


def ask_tests():
    """Whether the card's own compiler gets our shaders right: a driver has given wrong colours without an error."""
    engine, = glob.glob(f"{HERE}/engines/*")
    env = {"HOME": "/tmp", "LD_LIBRARY_PATH": f"{engine}/lib", "PATH": os.environ["PATH"], "POWERMOVE_GLSL_COMPILER": f"{engine}/bin/pm-glsl-compiler"}
    for path in sorted(glob.glob(f"{KIT}/tests/*")):
        began = time.time()
        # Those of the tests' own helpers want the source beside them.
        code, out, why = run(path, "--test-threads", "1", "--skip", "support::", limit=min(150, left() / 4), env=env)
        said["tests"][os.path.basename(path)] = {
            "code": code, "passed": len(re.findall(r"\.\.\. ok$", out, re.M)), "failed": re.findall(r"^    (\w[\w:]*)$", out.rpartition("failures:")[2], re.M)[:60],
            "why": "" if code == 0 else (out[-1500:] + why[-500:]), "seconds": time.time() - began}
        save()


class Watch(threading.Thread):
    """The card, the processor and the two boxes, twice a second."""

    def __init__(self):
        super().__init__(daemon=True)
        self.rows, self.peaks, self.machine, self.disk, self.off = [], {}, None, False, threading.Event()
        self.start()

    def run(self):
        smi = None
        if shutil.which("nvidia-smi"):
            smi = subprocess.Popen(["nvidia-smi", "--query-gpu=memory.used,utilization.gpu,utilization.encoder", "--format=csv,noheader,nounits", "-lms", "500"],
                                   stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
            threading.Thread(target=self.card, args=(smi,), daemon=True).start()
        before = self.processor()
        while not self.off.wait(0.5):
            now = self.processor()
            self.rows.append((time.time(), "cores", (now - before) / 0.5))
            before = now
            # Only the job's own mounts say where its files are; the disk's name is taken away at once.
            self.disk |= " /run/powermove ext4 " in text(f"/proc/{self.machine}/mounts")
            for box in ("open", "draw", "fetch"):
                peak = text(f"/sys/fs/cgroup/powermove/{box}/memory.peak").strip()
                if peak.isdigit():
                    self.peaks[box] = max(self.peaks.get(box, 0), int(peak))
        if smi:
            smi.kill()

    def card(self, smi):
        for line in smi.stdout:
            values = [int(v) if v.strip().isdigit() else 0 for v in line.split(",")]
            if len(values) == 3:
                self.rows += [(time.time(), name, v) for name, v in zip(("card_memory", "card_use", "encoder_use"), values)]

    @staticmethod
    def processor():
        ticks = list(map(int, text("/proc/stat").splitlines()[0].split()[1:9]))
        return (sum(ticks) - ticks[3] - ticks[4]) / os.sysconf("SC_CLK_TCK")

    def between(self, start, end):
        """Average and most of each, over a stretch of time."""
        out = {}
        for name in ("cores", "card_memory", "card_use", "encoder_use"):
            values = [v for at, what, v in self.rows if what == name and start <= at <= end]
            if values:
                out[name] = {"average": sum(values) / len(values), "most": max(values)}
        return out

    def end(self):
        self.off.set()
        self.join()


# ---- a stand-in for our server: packages/registry/src/wire/cloud-renders.ts, under `Machine`

class Server:
    """One render, one machine. What it hears it writes down with the time."""
    PAGE, PART = 5000, 16 << 20

    def __init__(self, folder, video, seconds, room=2 << 30):
        self.ticket, self.pass_, self.upload = secrets.token_urlsafe(32), secrets.token_urlsafe(32), str(uuid.uuid4())
        self.heard, self.key, self.sha, self.size, self.stopped, self.done, self.wrong = [], None, None, 0, None, False, []
        self.video, self.lock, self.parts = video, threading.Lock(), set()
        with open(f"{folder}/manifest.json", "rb") as f:
            manifest = f.read()
        self.manifest = hashlib.sha256(manifest).hexdigest()
        self.files = {name: f"{folder}/files/{name}" for name in os.listdir(f"{folder}/files")}
        self.files[self.manifest] = f"{folder}/manifest.json"
        self.sizes = {name: os.path.getsize(path) for name, path in self.files.items()}
        engine, = os.listdir(f"{HERE}/engines")
        self.order = {"pass": self.pass_, "holds": 180, "engine": engine, "manifest": self.manifest, "files": len(self.files), "bytes": sum(self.sizes.values()),
                      "seconds": seconds, "room": room}
        ours = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            def log_message(self, *_): pass
            def answer(self):
                try:
                    ours.answer(self)
                except (ConnectionError, OSError):
                    self.close_connection = True
                except Exception as e:  # what our server would call a bad request
                    ours.wrong.append(f"{self.command} {self.path.split('?')[0][:80]}: {type(e).__name__}")
                    self.close_connection = True
            do_GET = do_POST = do_PUT = answer

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.origin = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def reply(self, h, status, body=None):
        data = b"" if body is None else json.dumps(body).encode()
        h.send_response(status)
        if status != 204:
            h.send_header("Content-Length", str(len(data)))
        h.end_headers()
        h.wfile.write(data)

    def answer(self, h):
        url = urllib.parse.urlsplit(h.path)
        assert url.path.startswith("/v2/machine/")
        what = url.path.removeprefix("/v2/machine/").split("/")
        length = int(h.headers.get("Content-Length") or 0)
        if what[0] != "exchange" and h.headers.get("X-Powermove-Pass") != self.pass_:
            h.rfile.read(length)
            return self.reply(h, 401, {"error": "unauthorized"})
        now = time.time()
        match (h.command, *what):
            case ("POST", "exchange"):
                asked = json.loads(h.rfile.read(length))
                assert asked["ticket"] == self.ticket and len(asked["key"]) == 87 and len(asked["signature"]) == 86 and self.key in (None, asked["key"])
                self.key = asked["key"]
                self.heard.append((now, "exchange"))
                self.reply(h, 200, self.order)
            case ("GET", "files"):
                self.heard.append((now, "files"))
                after = urllib.parse.parse_qs(url.query).get("after", [""])[0]
                rest = sorted(name for name in self.files if name > after)
                self.reply(h, 200, {"files": [{"sha256": n, "size": self.sizes[n]} for n in rest[:self.PAGE]], "more": len(rest) > self.PAGE})
            case ("GET", "files", name):
                self.give(h, name)
            case ("POST", "alive"):
                body = json.loads(h.rfile.read(length))
                self.heard.append((now, body["stage"], body["drawn"]))
                self.reply(h, 204)
            case ("POST", "uploads"):
                body = json.loads(h.rfile.read(length))
                assert self.sha in (None, body["sha"]) and 0 < body["size"] <= self.order["room"]
                if self.sha is None:
                    self.sha, self.size = body["sha"], body["size"]
                    self.heard.append((now, "upload"))
                    with open(self.video, "wb") as f:
                        f.truncate(self.size)
                self.reply(h, 200, {"state": "open", "id": self.upload, "partBytes": self.PART, "partCount": -(-self.size // self.PART), "parts": sorted(self.parts),
                                    "expiresAt": "2100-01-01T00:00:00.000Z"})
            case ("PUT", "uploads", self.upload, "parts", part):
                at = (int(part) - 1) * self.PART
                assert length == min(self.PART, self.size - at)
                with open(self.video, "r+b") as f:
                    f.seek(at)
                    while length:
                        some = h.rfile.read(min(length, 1 << 20))
                        if not some:
                            raise ConnectionError()
                        f.write(some)
                        length -= len(some)
                with self.lock:
                    self.parts.add(int(part))
                self.reply(h, 204)
            case ("POST", "uploads", self.upload, "finish"):
                with open(self.video, "rb") as f:
                    assert hashlib.file_digest(f, "sha256").hexdigest() == self.sha
                self.reply(h, 200, {"state": "stored"})
            case ("POST", "finish"):
                assert json.loads(h.rfile.read(length))["uploadId"] == self.upload and any(w[1] == "checking" for w in self.heard)
                self.done = True
                self.heard.append((now, "finish"))
                self.reply(h, 204)
            case ("POST", "stop"):
                self.stopped = json.loads(h.rfile.read(length))
                self.heard.append((now, "stop"))
                self.reply(h, 204)
            case _:
                raise ValueError()

    def give(self, h, name):
        size = self.sizes[name]
        start, end = re.fullmatch(r"bytes=(\d+)-(\d+)", h.headers["Range"]).groups() if h.headers.get("Range") else (0, size - 1)
        start, end = int(start), min(int(end), size - 1)
        h.send_response(206)
        h.send_header("Content-Length", str(end - start + 1))
        h.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        h.end_headers()
        with open(self.files[name], "rb") as f:
            f.seek(start)
            h.connection.sendfile(f, start, end - start + 1)

    def first(self, what):
        return next((w[0] for w in self.heard if w[1] == what), None)

    def end(self):
        self.server.shutdown()
        self.server.server_close()


# ---- a project, behind the walls

def behind_walls(name, folder, watch):
    """The shipped `pm-machine`, from its ticket to the video in our hands."""
    video = f"{OUT}/{name}.mp4"
    # What needs more than a quarter of the memory is kept on the disk, encrypted. One job is made to, where there is room enough.
    large, room = said["machine"]["memory"] // 7, 2 << 30
    if name == "footage-hevc" and large > room and shutil.disk_usage("/var/tmp").free > 4 * large:
        room = large
    server = Server(folder, video, max(int(left()), 60), room)
    began = time.time()
    machine = subprocess.Popen([f"{HERE}/pm-machine"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                               env={"PATH": os.environ["PATH"], "POWERMOVE_TICKET": server.ticket, "POWERMOVE_ORIGIN": server.origin})
    watch.machine = machine.pid
    try:
        _, words = machine.communicate(timeout=max(left() - 15, 1))
        late = False
    except subprocess.TimeoutExpired:
        machine.terminate()  # its boxes end with it
        _, words = machine.communicate()
        late = True
    ended = time.time()
    server.end()
    at = {"start": began, **{w: server.first(w) for w in ("exchange", "files", "drawing", "checking", "upload", "finish", "stop")}, "end": ended}
    drawn = [w for w in server.heard if w[1] == "drawing"]
    took = lambda a, b: at[b] - at[a] if at.get(a) and at.get(b) else None
    r = {"finished": server.done, "seconds": {"start": took("start", "exchange"), "try_out": took("exchange", "files"), "bring": took("files", "drawing"),
                                                "draw_and_encode": took("drawing", "checking"), "check_and_hand_over": took("checking", "upload"),
                                                "send": took("upload", "finish"), "all": ended - began},
         "bytes": server.size if server.done else None, "stopped": server.stopped, "late": late, "code": machine.returncode,
         # Numbers of walls (docs/engine/walls.md), never a name.
         "said": re.findall(r"^(pm-fetch (?:wall \d+|out \d+ \d+)|pm-machine \d+)$", words.decode(errors="replace"), re.M),
         "drawn": drawn[-1][2] if drawn else 0, "wrong": server.wrong, "peaks": dict(watch.peaks), "on_disk": watch.disk}
    if at["drawing"]:
        r["use"] = watch.between(at["drawing"], at["checking"] or ended)
    if not server.done and os.path.exists(video):
        os.remove(video)
    watch.peaks.clear()
    watch.machine, watch.disk = None, False
    return r


# ---- the same programs without walls

def without_walls(folder, video, prefix=(), box=None, limit=300, only_pictures=None):
    """`pm-movie` and `pm-open` as pm-machine starts them, in the open or, with `box`, in a box of box.py."""
    engine, = glob.glob(f"{HERE}/engines/*")
    env = {"HOME": "/tmp", "LD_LIBRARY_PATH": f"{engine}/lib" + (f":{options.encoder}" if options.encoder else ""), "PATH": os.environ["PATH"]}
    draw = [f"{engine}/bin/pm-movie", folder, video]
    if only_pictures:
        code, out, why = run(f"{KIT}/pm-frames", folder, video, *only_pictures, limit=limit, env=env)
        return {"finished": code == 0, "said": out.splitlines()[-1:] if code == 0 else [], "code": code}
    links = [socket.socketpair() for _ in range(OPENERS)]

    def handles(side):
        def take():
            held = [os.dup2(pair[side].fileno(), 200 + n) for n, pair in enumerate(links)]
            for n, fd in enumerate(held):
                os.dup2(fd, 3 + n)
                os.close(fd)
        return take
    # strace needs the machine's own libraries, not the engine's.
    traced = [*prefix, *(x for k, v in {**env, "POWERMOVE_OPENERS": str(OPENERS)}.items() for x in ("-E", f"{k}={v}"))] if prefix else []
    outside = dict(os.environ) if traced else env
    opener = subprocess.Popen([*[t.replace("/draw", "/open") for t in traced], f"{engine}/bin/pm-open", folder, str(OPENERS)], preexec_fn=handles(1), close_fds=False, env=outside, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, process_group=0)
    began = time.time()
    drawer = subprocess.Popen(box or [*traced, *draw], preexec_fn=handles(0), close_fds=False, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              env={**(dict(os.environ) if box else outside), "POWERMOVE_OPENERS": str(OPENERS)}, text=True, process_group=0)
    for pair in links:
        pair[0].close()
        pair[1].close()
    lines, words = [], []
    hear = threading.Thread(target=lambda: words.extend(drawer.stderr.read(4000).splitlines()), daemon=True)
    hear.start()
    # All of its group: strace and box.py have the drawer below them.
    alarm = threading.Timer(max(min(limit, left() - 10), 1), lambda: os.killpg(drawer.pid, signal.SIGKILL))
    alarm.start()
    for line in drawer.stdout:
        lines.append((time.time() - began, *line.split()))
    code = drawer.wait()
    alarm.cancel()
    try:
        opener.wait(5)  # it ends when nobody asks any more
    except subprocess.TimeoutExpired:
        os.killpg(opener.pid, signal.SIGKILL)
        opener.wait()
    at = lambda word, last=False: next((l[0] for l in (reversed(lines) if last else lines) if l[1] == word), None)
    # Only numbers and codes of what it says, and the box's own complaint.
    end = next((" ".join(l[1:]) for l in lines if l[1] in ("stopped", "finished")), "")
    r = {"finished": code == 0, "code": code, "said": [end] if end else [], "seconds": {}, "box": [w for w in words if w.startswith("box: ")][:1]}
    if at("frames") is not None:
        r["frames"] = int(next(l[2] for l in lines if l[1] == "frames"))
        done = at("finished") or time.time() - began
        r["seconds"] = {"open": at("frames"), "draw_and_encode": (at("drawn", True) or done) - at("frames"), "check": done - (at("drawn", True) or done), "all": done}
    return r


# ---- what the driver wants

def allowed_calls():
    """The drawer's list and the opener's, out of the source they are written in."""
    source = text(f"{KIT}/calls.rs")
    lists = {m[1]: re.findall(r"SYS_(\w+)", m[2]) for m in re.finditer(r"^const (\w+): &\[[^=]*\] = &\[\n(.*?)^\];", source, re.M | re.S)}
    if not {"ALL", "OLD", "DRAW", "OPEN"} <= set(lists) or "read" not in lists["ALL"] or "ioctl" not in lists["DRAW"] or lists["OLD"][:2] != ["openat", "open"]:
        raise ValueError("calls.rs doesn't read as it did")
    older = list(zip(lists["OLD"][::2], lists["OLD"][1::2])) if os.uname().machine == "x86_64" else []
    whole = lambda more: {*lists["ALL"], *more, "prctl:PR_SET_NAME"} | {old for new, old in older if new in lists["ALL"] + more}
    return whole(lists["DRAW"]), whole(lists["OPEN"]) | {"fork", "socketpair", "ioctl"}


QUIET = {"/dev/null", "/dev/zero", "/dev/urandom", "/dev/tty"}


def used(log):
    """Which calls, files, devices and places the traced program used, and with what it asked for sockets and processes."""
    found = {"calls": {}, "files": set(), "devices": set(), "proc": set(), "sys": set(), "missing": set(), "programs": set(), "sockets": set()}
    open_ = re.compile(r'(?:open|openat|stat|lstat|access|newfstatat|statx|readlink|readlinkat|faccessat2?)\((?:AT_FDCWD, )?"(/[^"]*)"')
    for path in glob.glob(f"{log}*"):
        with open(path, errors="replace") as f:
            for line in f:
                line = re.sub(r"^\d+\s+", "", line)
                call = re.match(r"(\w+)\(", line)
                if not call or call[1] == "exit_group":
                    continue
                name, failed = call[1], re.search(r"= -1 (E\w+)", line)
                if name == "prctl":
                    name = "prctl:" + line[6:].split(",")[0].split(")")[0]
                elif name == "ioctl":
                    # A socket's questions are refused whatever is listed.
                    name = "ioctl:socket" if re.match(r"ioctl\(\d+, (SIOC|_IOC\([^)]*, 0x8[9b],|0x8[9b]..\b)", line) else name
                elif name in ("clone", "clone3", "vfork"):
                    if "CLONE_THREAD" in line:
                        continue
                    name = "fork"
                elif name in ("socket", "connect"):
                    found["sockets"].add(re.sub(r"\s+", " ", line.split(") =")[0])[:120])
                elif name == "execve":
                    found["programs"].update(re.findall(r'execve\("([^"]+)"', line))
                found["calls"].setdefault(name, "works" if not failed else failed[1])
                if not failed:
                    found["calls"][name] = "works"
                place = open_.match(line)
                if not place:
                    continue
                place = os.path.normpath(re.sub(r"^/proc/\d+", "/proc/self", place[1]))
                if failed:
                    if place.startswith(("/dev/", "/proc/", "/sys/")):
                        found["missing"].add(place)
                elif place.startswith("/dev/"):
                    if place not in QUIET and not os.path.isdir(place) and os.path.exists(place):
                        found["devices"].add(place)
                elif place.startswith("/proc/"):
                    if not re.match(r"/proc/(self|thread-self)(/|$)", place):
                        found["proc"].add(place)
                elif place.startswith("/sys/"):
                    found["sys"].add(place)
                elif os.path.isfile(place):
                    found["files"].add(place)
    return found


def learn(folder):
    """What the drawer wants and wouldn't get, and which of it it can't do without."""
    engine, = glob.glob(f"{HERE}/engines/*")
    learned = said["learned"]
    allowed, allowed_open = allowed_calls()
    trace = f"{WORK}/trace"
    os.makedirs(trace, exist_ok=True)
    video = f"{WORK}/out/video"
    clear = lambda: [os.remove(f) for f in glob.glob(f"{WORK}/out/*")]
    clear()
    strace = ["strace", "-f", "-qq", "-s", "300", "-o", f"{trace}/draw"]
    r = without_walls(folder, video, strace, limit=180)
    learned["traced"] = {k: r[k] for k in ("finished", "code", "said")}
    u, o = used(f"{trace}/draw"), used(f"{trace}/open")
    learned["opener_wants"] = {c: why for c, why in sorted(o["calls"].items()) if c not in allowed_open}
    own = {os.path.basename(f) for d in (f"{engine}/lib", f"{HERE}/card/lib") for f in glob.glob(f"{d}/*")}
    shown = (engine, f"{HERE}/card", folder, WORK, "/tmp")
    files = sorted(f for f in u["files"] if not f.startswith(shown) and f != "/etc/ld.so.cache")
    wants = {
        "calls": sorted(c for c in u["calls"] if c not in allowed),
        "devices": sorted(u["devices"] - set(said["card"]["devices"])),
        "libraries": [f for f in files if ".so" in os.path.basename(f) and os.path.basename(f) not in own],
        "files": [f for f in files if ".so" not in os.path.basename(f)],
        "proc": sorted(u["proc"]),
        "sys": sorted(u["sys"]),
    }
    learned.update(wants=wants, not_there=sorted(u["missing"])[:200], programs=sorted(u["programs"]), sockets=sorted(u["sockets"])[:40],
                   failed_calls={c: why for c, why in u["calls"].items() if why != "works"}, all_calls=sorted(u["calls"]))
    save()
    if not r["finished"]:
        learned["needs"] = None
        return tell("the tiny project isn't drawn here even without walls: nothing to learn from")

    def attempt(given, without=(), limit=60):
        """The drawer in a box with our list and `given`, and nothing else."""
        clear()
        # Libraries are found by name, so a folder of them will do.
        more = f"{WORK}/more"
        shutil.rmtree(more, ignore_errors=True)
        os.makedirs(more)
        for path in given["libraries"]:
            shutil.copy(path, f"{more}/{os.path.basename(path)}")
        job = {"run": ["/bin/pm-movie", "/in", "/out/video"], "in": folder, "out": f"{WORK}/out", "files": given["files"],
               "devices": said["card"]["devices"] + given["devices"], "only": sorted(allowed) + given["calls"],
               "show": [[f"{engine}/bin", "/bin"], [f"{engine}/lib", "/lib"], [more, "/more"]] + ([[f"{HERE}/card", "/card"]] if os.path.isdir(f"{HERE}/card") else []),
               "proc": "all" if given["proc"] else "own", "sys": given["sys"], "memory": said["machine"]["memory"] // 2, "processes": 1024, "file": 2 << 30,
               "without": list(without), "env": {"LD_LIBRARY_PATH": "/lib:/card/lib:/more", "VK_DRIVER_FILES": "/card/icd.json", "POWERMOVE_OPENERS": str(OPENERS)}}
        with open(f"{WORK}/job.json", "w") as f:
            json.dump(job, f)
        got = without_walls(folder, video, box=[sys.executable, f"{KIT}/box.py", f"{WORK}/job.json"], limit=limit)
        attempts.append(got["finished"])
        return got
    attempts = []
    nothing = {k: [] for k in wants}
    plain = attempt(nothing)
    learned["as_the_walls_are"] = {k: plain[k] for k in ("finished", "code", "said", "box")}
    if plain["finished"]:
        learned["needs"] = nothing
        return tell("the driver has all it needs behind the walls as they are")
    began = time.time()
    full = attempt(wants)
    if not full["finished"]:
        ways = [w for w in ("calls", "user", "limits", "processes", "network", "files") if left() > 60 and attempt(wants, [w])["finished"]]
        learned["needs"], learned["with_all_it_wants"] = None, {"said": full["said"], "box": full["box"], "works_without": ways}
        return tell("not even with everything it used; it works without:", ", ".join(ways) or "nothing")
    # All of a kind goes first, then halves of it, down to one. What isn't missed stays away. /proc is given whole or not.
    given = {k: list(v) for k, v in wants.items()}
    whole, patience = True, max(10, 5 * (time.time() - began))

    def drop(kind, some):
        nonlocal given, whole
        if not some:
            return
        if left() < 30:
            whole = False
            return
        fewer = {**given, kind: [x for x in given[kind] if x not in some]}
        if attempt(fewer, limit=patience)["finished"]:
            given = fewer
        elif len(some) > 1 and kind != "proc":
            drop(kind, some[:len(some) // 2])
            drop(kind, some[len(some) // 2:])
    for kind in ("proc", "sys", "files", "libraries", "devices", "calls"):
        drop(kind, wants[kind])
    learned["needs"], learned["whole"], learned["attempts"] = given, whole, len(attempts)
    tell(f"what the walls lack: {sum(map(len, given.values()))} things, found in {len(attempts)} attempts")


# ---- all of it

def step(name, part, *given):
    began = time.time()
    try:
        return part(*given)
    except Exception as e:
        said["notes"].append(f"{name}: {type(e).__name__}: {e}"[:300])
        tell(f"{name} broke: {type(e).__name__}: {e}")
    finally:
        said["steps"][name] = time.time() - began
        save()


def arrivals():
    """The projects in the order they come."""
    given = set()
    while left() > 60:
        last = os.path.exists(f"{KIT}/projects/last")
        new = sorted((p for p in glob.glob(f"{KIT}/projects/*.here") if p not in given), key=os.path.getmtime)
        for path in new:
            given.add(path)
            yield os.path.basename(path).removesuffix(".here")
        if last and not new:
            return
        if not new:
            time.sleep(0.5)
    if not os.path.exists(f"{KIT}/projects/last") or set(glob.glob(f"{KIT}/projects/*.here")) - given:
        said["notes"].append("time ran out before every project was drawn")


def project(name, watch):
    folder = f"{KIT}/projects/{name}"
    r = said["projects"][name] = {"walls": None, "open": None}
    tell(f"{name}: behind the walls")
    r["walls"] = behind_walls(name, folder, watch)
    save()
    stopped = r["walls"]["stopped"]
    tell(f"{name}: " + (f"done behind the walls in {r['walls']['seconds']['all']:.0f} s" if r["walls"]["finished"] else
                       f"no video behind the walls ({stopped['reason'] if stopped else 'late' if r['walls']['late'] else r['walls']['code']})"))
    # Once in the open too: only there every moment is known. And always where the walls gave nothing.
    kind = name.split("-")[0]
    if r["walls"]["finished"] and any(o["open"] for n, o in said["projects"].items() if n != name and n.split("-")[0] == kind):
        return
    if left() < 45:
        return
    video = f"{WORK}/open/{name}.mp4"
    began = time.time()
    r["open"] = without_walls(folder, video)
    r["open"]["use"] = watch.between(began + r["open"]["seconds"].get("open", 0), time.time() - r["open"]["seconds"].get("check", 0))
    if r["open"]["finished"] and not r["walls"]["finished"]:
        shutil.move(video, f"{OUT}/{name}.mp4")
    elif not r["open"]["finished"] and os.path.exists(f"{KIT}/pm-frames"):
        # No encoder, perhaps: pictures say that the card draws.
        pictures = f"{OUT}/{name}"
        os.makedirs(pictures, exist_ok=True)
        r["pictures"] = without_walls(folder, pictures, only_pictures=["1", "3", "5"], limit=120)
    tell(f"{name}: without walls " + (f"in {r['open']['seconds'].get('all', 0):.0f} s" if r["open"]["finished"] else f"no video either ({' '.join(r['open']['said']) or r['open']['code']})"))
    save()


def main():
    for folder in (OUT, WORK, f"{WORK}/open", f"{WORK}/out"):
        os.makedirs(folder, exist_ok=True)
    os.chmod(f"{WORK}/out", 0o777)
    if left() < 90:
        said["notes"].append("no time was left for it")
        return save()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    if options.stand_in:
        os.environ["VK_DRIVER_FILES"] = glob.glob("/usr/share/vulkan/icd.d/lvp*.json")[0]
    said["began"] = time.time()
    step("set_up", set_up)
    tell("the machine is set up")
    step("tests", ask_tests)
    watch = Watch()
    for name in arrivals():
        if name == "tiny":
            continue
        step(name, project, name, watch)
    watch.end()
    if os.path.exists(f"{KIT}/projects/tiny.here"):
        tell("learning what the driver wants")
        step("learn", learn, f"{KIT}/projects/tiny")
    said["ended"] = time.time()
    save()
    tell("rehearsed")


main()
