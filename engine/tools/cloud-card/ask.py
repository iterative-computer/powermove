"""Asks a machine's graphics card what cloud rendering needs to know. Run it as an ordinary user with sudo.

  python3 ask.py OUTDIR [--minutes N] [--parts encode,namespaces,walls,denoise] [--stand-in]

Writes OUTDIR/answers.json after every answer, and the card's tables beside it. Without a card it says "not here".
--stand-in lets software take the card's place: that tries these tests, not a card.
"""
import argparse, glob, hashlib, json, os, random, re, shutil, struct, subprocess, sys, time, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
PACKAGES = "gcc libc6-dev libvulkan-dev glslang-tools ffmpeg strace iproute2".split()
OIDN = ("https://github.com/RenderKit/oidn/releases/download/v2.5.1/oidn-2.5.1.x86_64.linux.tar.gz",
        "743c3e2aff8c220d5d70fe6cb970fb3d36f2702d2693c61d1d148e404cf37cd6")
MEMORY, PROCESSES = 8 << 30, 512
FRAMES = 30

options = argparse.ArgumentParser(usage=__doc__)
options.add_argument("out")
options.add_argument("--minutes", type=float, default=12)
options.add_argument("--stand-in", action="store_true")
options.add_argument("--parts", default="encode,namespaces,walls,denoise", help="which of the slower parts to run")
options = options.parse_args()
OUT = os.path.abspath(options.out)
WORK = OUT + "-work"
END = time.time() + options.minutes * 60
EXTRA = {"CARD_STAND_IN": "1"} if options.stand_in else {}  # environment for every program, in the box too
HERE_IS_A_CARD = options.stand_in or os.path.exists("/dev/nvidiactl")
answers = []


def say(key, question, answer, detail="", **numbers):
    """answer: yes, no, "not here" (nothing to ask), "unknown" (the question could not be put)."""
    answers.append({"key": key, "question": question, "answer": answer, "detail": " ".join(str(detail).split())[:1500], **numbers})
    with open(f"{OUT}/answers.new", "w") as f:
        json.dump(answers, f, indent=1)
    os.replace(f"{OUT}/answers.new", f"{OUT}/answers.json")
    print(f"{answer:9} {question}  {answers[-1]['detail'][:150]}", flush=True)


class Ran:
    def __init__(self, code, out, err, seconds):
        self.code, self.out, self.err, self.seconds = code, out, err, seconds
        self.ok = code == 0
        self.why = (err.strip() or out.strip() or f"exit code {code}")[-400:]


def run(*command, limit=60, env=None):
    limit = min(limit, END - time.time())
    if limit <= 1:
        return Ran(-1, "", "no time left", 0)
    began = time.time()
    try:
        r = subprocess.run(command, capture_output=True, timeout=limit, env={**os.environ, **EXTRA, **(env or {})}, stdin=subprocess.DEVNULL)
        return Ran(r.returncode, r.stdout.decode(errors="replace"), r.stderr.decode(errors="replace"), time.time() - began)
    except subprocess.TimeoutExpired:
        return Ran(-1, "", f"stopped after {limit:.0f} s", time.time() - began)
    except OSError as e:
        return Ran(-1, "", str(e), 0)


def text(path):
    try:
        with open(path) as f:
            return f.read()
    except OSError:
        return ""


def set_up():
    install = ["sudo", "-n", "env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "-o", "DPkg::Lock::Timeout=60", "-qq"]
    if not all(map(shutil.which, ("gcc", "glslangValidator", "ffmpeg", "strace", "ss"))) or not os.path.exists("/usr/include/vulkan/vulkan.h"):
        run(*install, "update", limit=120)
        # What is installed stays as it is, or the card's driver could go. Without recommendations no software card comes along.
        r = run(*install, "install", "-y", "--no-install-recommends", "--no-upgrade", *PACKAGES, limit=300)
        if not r.ok:
            for package in PACKAGES:
                run(*install, "install", "-y", "--no-install-recommends", "--no-upgrade", package, limit=120)
    os.chdir(WORK)
    for name in ("table", "ray"):
        run("glslangValidator", "-V", "--target-env", "vulkan1.2", "--vn", f"{name}_spv", f"{HERE}/{name}.comp", "-o", f"{name}.h")
    card = run("gcc", "-O1", "-I.", "-o", "card", f"{HERE}/card.c", "-lvulkan")
    out = run("gcc", "-O1", "-static", "-o", "try_out", f"{HERE}/try_out.c")
    run(sys.executable, f"{HERE}/tables.py", "ask", "in/x.f32")
    say("tests", "Could the tests be built here?", "yes" if card.ok and out.ok else "no", "" if card.ok and out.ok else card.why + out.why)


def machine():
    memory = re.search(r"MemTotal:\s+(\d+)", text("/proc/meminfo"))
    disk = shutil.disk_usage(WORK)
    system = re.search(r'PRETTY_NAME="(.*)"', text("/etc/os-release"))
    say("machine", "What is the machine?", "yes", f"{os.cpu_count()} cores, {int(memory[1]) / 2**20:.0f} GiB memory, "
        f"{disk.free / 2**30:.0f} of {disk.total / 2**30:.0f} GiB disk free, {system and system[1]}, Linux {os.uname().release} {os.uname().machine}")
    there = ", ".join(sorted(glob.glob("/dev/nvidia*"))) or "none"
    say("device-files", "Which device files has the card before anything used it?", "yes" if HERE_IS_A_CARD else "not here", there)
    smi = run("nvidia-smi", "--query-gpu=name,driver_version,memory.total,vbios_version", "--format=csv,noheader")
    say("driver", "Which card and driver?", "yes" if smi.ok else "not here", smi.out if smi.ok else "no nvidia-smi answer")


def about():
    """What pm-gpu and pm-studio ask of a device, as wgpu sees it."""
    r = run("./card", "about")
    if not r.ok:
        say("vulkan", "Does Vulkan see the card?", {3: "not here", -1: "unknown"}.get(r.code, "no"), r.why)
        return False
    a = json.loads(r.out)
    say("vulkan", "Does Vulkan see the card?", "yes", f"{a['name']}, {a['driver']}, Vulkan {a['vulkan']}, {a['memory'] / 2**30:.1f} GiB", about=a)
    for key, question in (("norm16", "16-bit norm formats, also for storage"), ("float32_filter", "32-bit float filtering"),
                          ("float32_blend", "32-bit float blending")):
        say(key, question, "yes" if a[key] else "no")
    say("limits", "Textures of 16384, 16 storage buffers and 8 storage textures a stage",
        "yes" if a["texture"] >= 16384 and a["storage_buffers"] >= 16 and a["storage_textures"] >= 8 else "no",
        f"{a['texture']}, {a['storage_buffers']}, {a['storage_textures']}; one buffer up to {a['storage_range'] / 2**30:.1f} GiB, one allocation up to {a['allocation'] / 2**30:.1f} GiB")
    r = run("./card", "ray")
    traced = json.loads(r.out) if r.ok else {}
    say("rays", "Ray queries, really traced", "yes" if traced.get("rays") and not traced["wrong"] else "no",
        f"{traced['rays']} rays, {traced['wrong']} wrong" if traced.get("rays") else "not offered" if r.ok else r.why)
    r = run("./card", "table", "in/x.f32", OUT)
    say("table", "The table for sin and noise", "yes" if r.ok else "no", "" if r.ok else r.why)
    return True


# Codec, bits, width, height. The last two find the edges: H.264 is said to end at 4096, HEVC at 8192.
SIZES = [("h264", 8, 1920, 1080), ("h264", 8, 3840, 2160), ("hevc", 8, 1920, 1080), ("hevc", 8, 3840, 2160),
         ("hevc", 10, 1920, 1080), ("hevc", 10, 3840, 2160), ("h264", 10, 1920, 1080), ("h264", 10, 3840, 2160),
         ("h264", 8, 4096, 4096), ("h264", 8, 4352, 2448), ("hevc", 10, 8192, 4320)]


def encoder(codec):
    return {"h264": "libx264", "hevc": "libx265"}[codec] if options.stand_in else f"{codec}_nvenc"


def encode_command(codec, bits, width, height, picture, film, loops):
    rate = width * height * 6 // 1_000_000 + 4
    fast = ["-preset", "ultrafast"] if options.stand_in else ["-preset", "p5", "-tune", "hq", "-bf", "3"]
    return ["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-stream_loop", str(loops - 1), "-f", "rawvideo",
            "-pix_fmt", "p010le" if bits == 10 else "nv12", "-s", f"{width}x{height}", "-r", "30", "-i", picture,
            "-c:v", encoder(codec), *fast, "-g", "60", "-b:v", f"{rate}M", film]


def moving_picture(bits, width, height):
    path = f"{WORK}/in/{width}x{height}-{bits}.raw"
    if not os.path.exists(path):
        run("ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=size={width}x{height}:rate=30", "-frames:v", str(FRAMES),
            "-pix_fmt", "p010le" if bits == 10 else "nv12", "-f", "rawvideo", path)
    return path


def check_film(film, bits, width, height, picture, loops):
    """Opens the film again, counts its frames and compares them with what went in."""
    r = run("ffprobe", "-v", "error", "-select_streams", "v:0", "-count_frames", "-show_entries",
            "stream=profile,width,height,pix_fmt,nb_read_frames", "-of", "json", film, limit=90)
    try:
        s = json.loads(r.out)["streams"][0]
    except (ValueError, LookupError):
        return False, r.why
    right = (s["width"], s["height"], int(s["nb_read_frames"])) == (width, height, FRAMES * loops) and ("10" in s["pix_fmt"]) == (bits == 10)
    like = run("ffmpeg", "-hide_banner", "-nostdin", "-i", film, "-f", "rawvideo", "-pix_fmt", "p010le" if bits == 10 else "nv12",
               "-s", f"{width}x{height}", "-r", "30", "-i", picture, "-frames:v", str(FRAMES), "-lavfi", "psnr", "-f", "null", "-", limit=90)
    average = re.search(r"average:(\S+)", like.err)
    good = average and float(average[1]) > 30
    return bool(right and good), f"{s['nb_read_frames']} frames of {s['width']}x{s['height']} {s['pix_fmt']} {s['profile']}, likeness {average[1] if average else '?'} dB"


def borrow_encoder():
    """The machine's driver may come without its encoder library. Then NVIDIA's own package of that very driver has it."""
    if "libnvidia-encode.so.1" in run("/sbin/ldconfig", "-p").out:
        return
    version = run("nvidia-smi", "--query-gpu=driver_version", "--format=csv,noheader").out.strip()
    package = f"NVIDIA-Linux-x86_64-{version}"
    got = run("curl", "-sfLo", f"{WORK}/driver.run", f"https://us.download.nvidia.com/XFree86/Linux-x86_64/{version}/{package}.run", limit=120)
    if got.ok:
        got = run("sh", f"{WORK}/driver.run", "--extract-only", "--target", f"{WORK}/driver", limit=120)
    library = f"{WORK}/driver/libnvidia-encode.so.{version}"
    if os.path.exists(library):
        # It stays when the tests are over, for a rehearsal on the same machine (cloud-machine/rehearse.py).
        os.makedirs(f"{OUT}-encoder", exist_ok=True)
        shutil.copy(library, f"{OUT}-encoder/libnvidia-encode.so.1")
        EXTRA["LD_LIBRARY_PATH"] = f"{OUT}-encoder"
    say("encoder-library", "Does the machine have the driver's encoder library?", "no", "borrowed from NVIDIA's package of the same driver" if "LD_LIBRARY_PATH" in EXTRA else f"and it could not be fetched: {got.why}")


def encode():
    if not HERE_IS_A_CARD:
        return say("encode", "Does the card encode?", "not here", "no card")
    if not options.stand_in:
        borrow_encoder()
    for codec, bits, width, height in SIZES if not options.stand_in else [s for s in SIZES if s[2] == 1920]:
        loops = 2 if options.stand_in or width > 3840 else 10
        key, question = f"{codec}-{bits}-{width}x{height}", f"{codec.replace('h264', 'H.264').replace('hevc', 'HEVC')} {bits} bits, {width}x{height}"
        picture, film = moving_picture(bits, width, height), f"{WORK}/out/film.mp4"
        r = run(*encode_command(codec, bits, width, height, picture, film, loops), limit=90)
        if r.ok:
            good, what = check_film(film, bits, width, height, picture, loops)
            say(key, question, "yes" if good else "no", f"{FRAMES * loops / r.seconds:.0f} frames a second, start included; {what}", fps=FRAMES * loops / r.seconds)
        else:
            say(key, question, "unknown" if "no time left" in r.why else "no", r.why)
        if width > 3840:
            os.remove(picture)


def namespaces():
    for flag, name in (("--user", "user"), ("--mount", "mount"), ("--pid", "process"), ("--net", "network")):
        extra = ["--fork"] if flag == "--pid" else []
        mine, root = run("unshare", flag, *extra, "true"), run("sudo", "-n", "unshare", flag, *extra, "true")
        say(f"ns-{name}", f"A {name} namespace", "yes" if root.ok or mine.ok else "no",
            f"as root: {'yes' if root.ok else root.why}; as anyone: {'yes' if mine.ok else mine.why}")
    status = text("/proc/self/status")
    say("seccomp", "Lists of allowed system calls", "yes" if "Seccomp:" in status else "no", "the kernel offers them" if "Seccomp:" in status else "")


def places():
    """Where a program could go from here: the internet, name servers, metadata, and whatever listens on this machine."""
    to = ["tcp:1.1.1.1:443", "tcp:8.8.8.8:53", "tcp:2606:4700:4700::1111:443", "udp:8.8.8.8", "tcp:169.254.169.254:80"]
    to += [f"udp:{n}" for n in re.findall(r"^nameserver\s+([\d.]+)$", text("/etc/resolv.conf"), re.M)]
    listening = run("sudo", "-n", "ss", "-H", "-l", "-n", "-t").out
    for line in listening.splitlines():
        address, port = line.split()[3].rsplit(":", 1)
        address = address.strip("[]").split("%")[0]
        to.append(f"tcp:{'127.0.0.1' if address in ('*', '0.0.0.0', '::') else address}:{port}")
    for line in run("sudo", "-n", "ss", "-H", "-l", "-n", "-x").out.splitlines():
        name = line.split()[4]
        if line.startswith("u_str") and name != "*":
            to.append(f"unix:{name}")
    ports = {l.split()[4].rsplit(":", 1)[-1] for l in run("sudo", "-n", "ss", "-H", "-l", "-n", "--vsock").out.splitlines() if len(l.split()) > 4}
    to += [f"vsock:{who}:{port}" for who in (1, 2) for port in sorted(ports | {"1024"}) if port.isdigit()]
    return list(dict.fromkeys(to))


def box(command, trace, **other):
    job = {"run": command, "files": trace["files"], "devices": trace["devices"], "calls": trace["calls"], "in": f"{WORK}/in", "out": f"{WORK}/out",
           "memory": MEMORY, "processes": PROCESSES, "file": 4 << 30, "without": [], "env": EXTRA, **other}
    with open(f"{WORK}/job.json", "w") as f:
        json.dump(job, f)
    return run("sudo", "-n", sys.executable, f"{HERE}/box.py", f"{WORK}/job.json", limit=90)


def traced(command):
    """Runs a program in the open and writes down which files, devices and system calls it uses."""
    log = f"{WORK}/trace"
    r = run("strace", "-f", "-qq", "-o", log, "-s", "4096", *command, limit=120)
    files, devices, calls = set(), set(), set()
    for line in text(log).splitlines():
        call = re.match(r"\d+\s+(\w+)\(", line)
        if not call:
            continue
        calls.add(call[1])
        used = re.match(r'\d+\s+(?:open|openat|execve|stat|access|newfstatat|statx|readlink)\((?:[A-Z_0-9]+, )?"(/[^"]+)"', line)
        path = used and used[1]
        if path and path.startswith("/dev/") and os.path.exists(path) and not os.path.isdir(path):
            devices.add(path)
        elif path and not path.startswith(("/proc", "/sys", "/dev", WORK + "/in", WORK + "/out")) and os.path.isfile(path):
            files.add(path)
    return r, {"files": sorted(files), "devices": sorted(devices - {"/dev/null", "/dev/zero", "/dev/urandom"}), "calls": sorted(calls)}


def boxed(key, name, command, inside, done):
    """Does this program still do its work inside every wall? If not, which wall is in its way? `done` checks the result."""
    clear = lambda: run("sudo", "-n", "find", f"{WORK}/out", "-mindepth", "1", "-delete")
    clear()
    r, trace = traced(command)
    if not r.ok:
        return say(key, f"{name} inside the walls", "unknown", f"it could not be traced: {r.why}")
    program = os.path.abspath(shutil.which(command[0]))
    trace["files"] += [program, *glob.glob("/lib*/ld-linux*")]  # the kernel opens these two itself
    inside = [program, *inside]
    def attempt(**other):
        clear()
        r = box(inside, trace, **other)
        return r, r.ok and done()
    shown = {}
    r, good = attempt()
    if not good and attempt(sys=True)[1]:
        shown, good = {"sys": True}, True
    if not good:
        ways = [w for w in ("calls", "user", "limits", "processes", "network", "files") if attempt(without=[w])[1]]
        everything = attempt(without=["calls", "user", "limits", "processes", "network", "files"])[1]
        return say(key, f"{name} inside the walls", "no", f"{r.why}. It works without: {', '.join(ways) or ('all walls together' if everything else 'nothing, not even with no walls')}",
                   devices=trace["devices"], calls=trace["calls"])
    needed = [d for d in trace["devices"] if not attempt(devices=[x for x in trace["devices"] if x != d], **shown)[1]]
    forbidden = sorted(set(trace["calls"]) & {"socket", "connect", "bind", "mknod", "mknodat", "ptrace", "unshare", "mount"})
    say(key, f"{name} inside the walls", "yes", ("only if it may read /sys; " if shown else "") + f"device files it can't do without: {', '.join(needed) or 'none'}; opened too: "
        f"{', '.join(d for d in trace['devices'] if d not in needed) or 'none'}; {len(trace['files'])} files, {len(trace['calls'])} system calls"
        + (f"; refused and not missed: {', '.join(forbidden)}" if forbidden else ""), devices=trace["devices"], needed=needed, calls=trace["calls"])


def same_as_outside():
    try:
        return all(open(f"{WORK}/out/{n}.f32", "rb").read() == open(f"{OUT}/{n}.f32", "rb").read() for n in ("sin", "dot", "hash", "fused"))
    except OSError:
        return False


def walls(vulkan):
    root = run("sudo", "-n", "true")
    if not root.ok:
        return say("held", "Does everything fail from inside, with every wall?", "unknown", f"the walls need root here: {root.why}")
    secret = f"{WORK}/someone-elses-file"
    with open(secret, "w") as f:
        f.write("not for the box")
    neighbour = subprocess.Popen(["sleep", "600"])
    try:
        limits = ["536870912", "64"]
        tries = [*places(), f"file:{secret}", "file:/etc/shadow", "file:/etc/hostname", "file:/run", "file:/root", f"file:/proc/{neighbour.pid}/environ", f"pid:{neighbour.pid}"]
        lines = lambda r: {p[0]: p[1:] for p in (l.split("\t") for l in r.out.splitlines()) if len(p) == 3}
        free = lines(run("sudo", "-n", "./try_out", *limits, *tries, limit=120))
        small = {"memory": int(limits[0]), "processes": int(limits[1])}
        empty = {"files": [f"{WORK}/try_out"], "devices": [], "calls": ["socket"]}
        for key, name, without in (("held", "with every wall", []), ("held-without-calls", "without the list of system calls", ["calls"])):
            r = box([f"{WORK}/try_out", *limits, *tries], empty, without=without, **small)
            inside = lines(r)
            missing = [t for t in free if t not in inside]
            opened = [f"{t} ({inside[t][1]})" for t in inside if inside[t][0] == "open"]
            proven = [t for t in free if free[t][0] == "open" and inside.get(t, ["open"])[0] == "held"]
            unproven = [t for t in free if free[t][0] == "held" and inside.get(t, ["open"])[0] == "held"]
            if not inside or missing:
                say(key, f"Does everything fail from inside, {name}?", "unknown", f"the box did not finish: {r.why}; not tried: {missing[:5]}", inside=inside, outside=free)
            else:
                say(key, f"Does everything fail from inside, {name}?", "no" if opened else "yes",
                    (f"still open: {'; '.join(opened)}. " if opened else "") + f"{len(proven)} of {len(free)} tries worked outside and fail inside; "
                    f"failing outside too, so they prove nothing: {', '.join(unproven) or 'none'}. {r.err}", inside=inside, outside=free)
    finally:
        neighbour.kill()
        neighbour.wait()
    if not HERE_IS_A_CARD:
        return say("box-vulkan", "The card inside the walls", "not here", "no card")
    if vulkan:
        boxed("box-vulkan", "Drawing with the card", ["./card", "table", f"{WORK}/in/x.f32", f"{WORK}/out"], ["table", "/in/x.f32", "/out"], same_as_outside)
    picture = moving_picture(8, 1920, 1080)
    inside = encode_command("h264", 8, 1920, 1080, "/in/" + os.path.basename(picture), "/out/film.mp4", 2)[1:]
    boxed("box-encode", "Encoding", encode_command("h264", 8, 1920, 1080, picture, f"{WORK}/out/film.mp4", 2), inside,
          lambda: check_film(f"{WORK}/out/film.mp4", 8, 1920, 1080, picture, 2)[0])


def denoise():
    question = "OIDN on the card (CUDA)"
    if not HERE_IS_A_CARD:
        return say("oidn", question, "not here", "no card")
    if os.uname().machine != "x86_64":
        return say("oidn", question, "not here", "its Linux build is for x86-64")
    archive = f"{WORK}/oidn.tgz"
    try:
        with urllib.request.urlopen(OIDN[0], timeout=60) as r, open(archive, "wb") as f:
            shutil.copyfileobj(r, f)
    except OSError as e:
        return say("oidn", question, "unknown", f"could not be fetched: {e}")
    if hashlib.sha256(open(archive, "rb").read()).hexdigest() != OIDN[1]:
        return say("oidn", question, "unknown", "the download is not the file we know")
    run("tar", "xzf", archive, "-C", WORK)
    program = glob.glob(f"{WORK}/oidn-*/bin/oidnDenoise")[0]
    # A smooth picture, and the same with grain. PFM: 32-bit floats, bottom row first.
    width, height = 1920, 1080
    noise = random.Random(1)
    row = [[(x / width + y / height) / 2 for x in range(width) for _ in range(3)] for y in range(0, height)]
    clean = [v for r in row for v in r]
    grain = [max(0.0, v + noise.gauss(0, 0.15)) for v in clean]
    with open("in/grain.pfm", "wb") as f:
        f.write(f"PF\n{width} {height}\n-1.0\n".encode() + struct.pack(f"<{len(grain)}f", *grain))
    device = "cpu" if options.stand_in else "cuda"
    command = lambda i, o: ["-d", device, "--hdr", f"{i}/grain.pfm", "-o", f"{o}/calm.pfm", "-n", "1" if options.stand_in else "20", "-v", "2"]
    r = run(program, *command(f"{WORK}/in", f"{WORK}/out"), limit=120)
    off = lambda values: (sum((a - b) ** 2 for a, b in zip(values[::7], clean[::7])) / len(clean[::7])) ** 0.5

    def calm():
        try:
            data = open(f"{WORK}/out/calm.pfm", "rb").read()[-len(clean) * 4:]
            return off(struct.unpack(f"<{len(clean)}f", data))
        except (OSError, struct.error):
            return 1.0
    left, before = calm(), off(grain)
    times = re.findall(r"msec=([\d.]+)|([\d.]+) msec", r.out + r.err)
    each = [float(a or b) for a, b in times]
    say("oidn", question, "yes" if r.ok and left < before / 4 else "no", f"one 1080p picture: {each[-1] if each else '?'} ms; grain {before:.3f} before, {left:.3f} after"
        if r.ok else r.why, said=(r.out + r.err)[-1500:])
    if r.ok:
        boxed("box-oidn", "OIDN", [program, *command(f"{WORK}/in", f"{WORK}/out")], command("/in", "/out"), lambda: calm() < before / 4)


def main():
    shutil.rmtree(WORK, ignore_errors=True)
    for folder in (OUT, WORK, f"{WORK}/in", f"{WORK}/out"):
        os.makedirs(folder, exist_ok=True)
    os.chmod(f"{WORK}/out", 0o777)
    vulkan = []
    chosen = {"set_up", "machine", "about", *options.parts.split(",")}
    for name, part in (("set_up", set_up), ("machine", machine), ("about", lambda: vulkan.append(about())), ("encode", encode),
                       ("namespaces", namespaces), ("walls", lambda: walls(any(vulkan))), ("denoise", denoise)):
        if name not in chosen:
            continue
        began = time.time()
        try:
            part()
        except Exception as e:
            say(f"broke-{name}", f"The test itself broke ({name})", "unknown", f"{type(e).__name__}: {e}")
        print(f"          {name}: {time.time() - began:.0f} s", flush=True)
    run("sudo", "-n", "rm", "-rf", WORK)
    with open(f"{OUT}/done", "w") as f:
        f.write("done\n")


main()
