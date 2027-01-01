"""Pick, check and sign the Claude Code and Codex versions Powermove approves.

The app side is crates/agents/src/approved.rs; the job is
.github/workflows/runtime-updates.yml; docs/native/runtime-updates.md explains both.

  runtime_updates.py <claude|codex> candidate   choose a release, check it, say whether it is due
  runtime_updates.py <claude|codex> linux       check the Linux build of that release
  runtime_updates.py <claude|codex> approve     sign it and publish it to the runtime's branch
  runtime_updates.py <claude|codex> setup       once, on the owner's Mac: the key and environment
"""
import base64
import dataclasses
import datetime
import functools
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import urllib.request

NATIVE = Path(__file__).resolve().parent.parent
PINS = NATIVE / "crates/agents/fixtures/runtime-pins.json"
FILE = "approved.json"
REGISTRY = "https://registry.npmjs.org/"
ARCHES = ("arm64", "x64")
LINUX = "linux-x64"
# The folder of Codex's archive that holds each.
FOLDERS = {"arm64": "aarch64-apple-darwin", "x64": "x86_64-apple-darwin", LINUX: "x86_64-unknown-linux-musl"}
# A release the npm registry pulls is usually pulled within hours.
SETTLE = datetime.timedelta(days=1)
# Each version is a large download for everyone: without new models, this often.
AT_MOST_EVERY = datetime.timedelta(days=14)
# The public fingerprint of "Anthropic Claude Code Release Signing".
ANTHROPIC_SIGNER = "31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE"
HOMEBREW = "/opt/homebrew/opt/openssl@3/bin/openssl"
OPENSSL = os.environ.get("PM_OPENSSL") or (HOMEBREW if Path(HOMEBREW).exists() else "openssl")


def fail(why):
    sys.exit(f"runtime_updates: {why}")


@dataclasses.dataclass(frozen=True)
class Runtime:
    """What differs between the two. Everything else is the same for both."""
    name: str
    title: str
    # Who signs its code: the executable's identifier, and the team of every file.
    identifier: str
    team: str

    @property
    def branch(self):
        """Its approvals' branch, and the GitHub environment that may sign them."""
        return f"{self.name}-runtime"

    @property
    def secret(self):
        return f"{self.name.upper()}_APPROVAL_PRIVATE_KEY"

    @property
    def domain(self):
        return f"powermove-{self.name}-runtime-v1\n".encode()

    @property
    def key(self):
        return NATIVE / f"crates/agents/fixtures/{self.name}-approval-key.txt"

    @property
    def gate(self):
        return f"apps/native/crates/agents/tests/{self.name}_release.rs"

    def package(self, arch):
        return f"@anthropic-ai/claude-code-{system(arch)}" if self.name == "claude" else "@openai/codex"

    def published(self, version, arch):
        """How npm numbers the build for this machine."""
        return version if self.name == "claude" else f"{version}-{system(arch)}"

    def installs(self, member, arch):
        """Where the app puts an archive's file (runtime.rs, `extract`), or None."""
        if self.name == "claude":
            return "bin/claude" if member == "package/claude" else None
        inside = f"package/vendor/{FOLDERS[arch]}/"
        path = member.removeprefix(inside)
        voice = path == "codex-resources/voice" or path.startswith("codex-resources/voice/")
        return path if path and path != member and not voice else None


CLAUDE = Runtime("claude", "Claude Code", "com.anthropic.claude-code", "Q6L2SF6YDW")
CODEX = Runtime("codex", "Codex", "codex", "2DC432GLL2")
RUNTIMES = {runtime.name: runtime for runtime in (CLAUDE, CODEX)}


def system(arch):
    return arch if arch == LINUX else f"darwin-{arch}"


def number(version):
    """2.1.354 in order; None for anything but a plain release."""
    if not re.fullmatch(r"\d{1,9}\.\d{1,9}\.\d{1,9}", version or ""):
        return None
    return tuple(int(part) for part in version.split("."))


@functools.cache
def npm(package):
    with urllib.request.urlopen(REGISTRY + package.replace("/", "%2F"), timeout=60) as reply:
        return json.load(reply)


def packument(runtime, arch):
    return npm(runtime.package(arch))


def when(text):
    return datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))


def choose(runtime, packuments, now):
    """The newest release up to npm's `latest`, out a day, on each kind of machine."""
    def ready(arch, doc, version):
        published = runtime.published(version, arch)
        entry = doc["versions"].get(published)
        return (entry and not entry.get("deprecated") and number(version) <= number(doc["dist-tags"]["latest"])
                and now - when(doc["time"][published]) >= SETTLE)
    versions = [v for v in packuments["arm64"]["versions"]
                if number(v) and all(ready(arch, doc, v) for arch, doc in packuments.items())]
    return max(versions, key=number, default=None)


def integrity(runtime, doc, arch, version):
    """The release's SHA-512, from its own npm entry."""
    published = runtime.published(version, arch)
    dist = (doc["versions"].get(published) or fail(f"npm has no {runtime.package(arch)} {published}"))["dist"]
    value = dist["integrity"]
    if not value.startswith("sha512-") or len(base64.b64decode(value[7:], validate=True)) != 64:
        fail(f"{arch}: npm gives no SHA-512")
    if not dist["tarball"].startswith(REGISTRY):
        fail(f"{arch}: the archive isn't on npm")
    return value, dist["tarball"]


def newer(runtime, version, approved):
    """Newer than what apps already run."""
    current = ((approved or {}).get(runtime.name) or {}).get("version")
    return number(version) > max(number(json.loads(PINS.read_text())[runtime.name]), number(current) or (0, 0, 0))


def due(models, approved, now):
    """Whether a newer version is worth everyone's download."""
    if not approved or models != approved.get("models"):
        return True
    return now - when(approved["issued"]) >= AT_MOST_EVERY


def fetch(url, expected, target):
    digest, size = hashlib.sha512(), 0
    with urllib.request.urlopen(url, timeout=60) as reply, open(target, "wb") as out:
        while chunk := reply.read(1 << 20):
            digest.update(chunk)
            size += len(chunk)
            if size > 512 << 20:
                fail("the archive is larger than the app accepts")
            out.write(chunk)
    if "sha512-" + base64.b64encode(digest.digest()).decode() != expected:
        fail("the archive doesn't match its npm checksum")
    return size


def unpack(runtime, archive, arch, target):
    """The files the app takes, as its installer takes them."""
    wrong = "the archive isn't laid out as the app expects"
    with tarfile.open(archive) as tar:
        members = tar.getmembers()
        if sum(m.size for m in members) > 1 << 30:
            fail("the archive is larger than the app accepts")
        for member in members:
            path = runtime.installs(member.name, arch)
            if not path or member.isdir():
                continue
            file = target / path
            if not member.isreg() or any(part in ("", ".", "..") for part in path.split("/")) or file.exists():
                fail(wrong)
            file.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(member) as source, open(file, "wb") as out:
                shutil.copyfileobj(source, out, 1 << 20)
            file.chmod(0o755 if member.mode & 0o111 else 0o600)
    if not (target / "bin" / runtime.name).is_file():
        fail(wrong)


def runnable(tree):
    """The executable and every helper."""
    return sorted(f for f in tree.rglob("*") if f.is_file() and f.stat().st_mode & 0o111)


def signed(runtime, tree):
    """Its maker signed the executable and every helper, as the app requires."""
    main = tree / "bin" / runtime.name
    for file in runnable(tree):
        requirement = f'=anchor apple generic and certificate leaf[subject.OU] = "{runtime.team}"'
        if file == main:
            requirement += f' and identifier "{runtime.identifier}"'
        if subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "-R", requirement, "--", file]).returncode:
            fail(f"{file.relative_to(tree)} isn't signed by its maker")


def sha256(file):
    with open(file, "rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def download(url, target):
    with urllib.request.urlopen(url, timeout=60) as reply, open(target, "wb") as out:
        shutil.copyfileobj(reply, out, 1 << 20)


def vouched(runtime, version, tree, folder):
    """A Linux program has no signature inside it. Its maker signs the
    checksums (Claude Code) or the same files as a package (Codex) instead."""
    if runtime is CLAUDE:
        for name in ("manifest.json", "manifest.json.sig"):
            download(f"https://downloads.claude.ai/claude-code-releases/{version}/{name}", folder / name)
        download("https://downloads.claude.ai/keys/claude-code.asc", folder / "key")
        home = folder / "gnupg"
        home.mkdir(mode=0o700)
        gpg = ["gpg", "--homedir", home, "--batch", "--status-fd", "1"]
        subprocess.run([*gpg, "--import", folder / "key"], capture_output=True)
        said = subprocess.run([*gpg, "--verify", folder / "manifest.json.sig", folder / "manifest.json"],
                              capture_output=True, text=True)
        # VALIDSIG ends with the fingerprint of the key's owner.
        valid = [line.split()[-1] for line in said.stdout.splitlines() if line.startswith("[GNUPG:] VALIDSIG ")]
        if said.returncode or valid != [ANTHROPIC_SIGNER]:
            fail("the release's checksums aren't signed by Anthropic")
        manifest = json.loads((folder / "manifest.json").read_text())
        named = {"bin/claude": manifest["platforms"][LINUX]["checksum"]} if manifest["version"] == version else {}
    else:
        package = f"codex-package-{FOLDERS[LINUX]}.tar.gz"
        for name in (package, f"{package}.sigstore"):
            download(f"https://github.com/openai/codex/releases/download/rust-v{version}/{name}", folder / name)
        who = f"https://github.com/openai/codex/.github/workflows/rust-release.yml@refs/tags/rust-v{version}"
        if subprocess.run(["cosign", "verify-blob", "--bundle", folder / f"{package}.sigstore",
                           "--certificate-identity", who, "--certificate-oidc-issuer",
                           "https://token.actions.githubusercontent.com", folder / package]).returncode:
            fail("the release isn't signed by OpenAI")
        with tarfile.open(folder / package) as tar:
            named = {member.name.removeprefix("./"): hashlib.file_digest(tar.extractfile(member), "sha256").hexdigest()
                     for member in tar if member.isreg()}
    for file in runnable(tree):
        path = str(file.relative_to(tree))
        if named.get(path) != sha256(file):
            fail(f"{path} isn't the one its maker signed")


def models(runtime, binary):
    """The models it offers with nobody signed in."""
    with tempfile.TemporaryDirectory() as home:
        env = {"HOME": home, "PATH": "/usr/bin:/bin"}
        return clean(runtime, (claude_models if runtime is CLAUDE else codex_models)(binary, home, env))


def claude_models(binary, home, env):
    """Menu name to model."""
    ask = {"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}}
    out = subprocess.run(
        [binary, "--print", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
         "--tools", "", "--setting-sources", ""],
        input=json.dumps(ask) + "\n", capture_output=True, text=True, timeout=60,
        env=env | {"CLAUDE_CONFIG_DIR": home}).stdout
    for line in out.splitlines():
        reply = json.loads(line).get("response", {}) if line.startswith("{") else {}
        if reply.get("request_id") == "models":
            return {m["value"]: m.get("resolvedModel") or m["value"] for m in reply["response"]["models"]}
    fail("Claude Code didn't list its models")


def codex_models(binary, home, env):
    """Model to name, and which is the default."""
    server = subprocess.Popen([binary, "app-server"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True, env=env | {"CODEX_HOME": home})
    stop = threading.Timer(60, server.kill)
    stop.start()

    def ask(method, params):
        server.stdin.write(json.dumps({"id": method, "method": method, "params": params}) + "\n")
        server.stdin.flush()
        for line in server.stdout:
            reply = json.loads(line)
            if reply.get("id") == method:
                return reply.get("result") or fail(f"Codex refused {method}")
        fail(f"Codex didn't answer {method}")

    try:
        ask("initialize", {"clientInfo": {"name": "powermove", "version": "1"},
                           "capabilities": {"experimentalApi": True}})
        listed = ask("model/list", {"limit": 100, "includeHidden": False})["data"]
    finally:
        stop.cancel()
        server.kill()
        server.communicate()
    default = [m["model"] for m in listed if m.get("isDefault")]
    return {m["model"]: m.get("displayName") or m["model"] for m in listed} | {"default": m for m in default[:1]}


def clean(runtime, listed):
    needed = {"opus", "sonnet"} if runtime is CLAUDE else {"default"}
    if not needed <= set(listed):
        fail(f"{runtime.title} no longer offers {' and '.join(sorted(needed))}")
    if not all(re.fullmatch(r"[A-Za-z0-9.\[\]_ -]{1,80}", text) for pair in listed.items() for text in pair):
        fail("unexpected model names")
    return dict(sorted(listed.items()))


def git(*args, **options):
    return subprocess.run(["git", *args], check=True, capture_output=True, **options).stdout


def approved(runtime):
    """(payload, commit) on the branch, or (None, None) before the first."""
    if not git("ls-remote", "--heads", "origin", f"refs/heads/{runtime.branch}"):
        return None, None
    git("fetch", "--no-tags", "origin", f"refs/heads/{runtime.branch}")
    commit = git("rev-parse", "FETCH_HEAD", text=True).strip()
    return opened(runtime, git("show", f"{commit}:{FILE}")), commit


def opened(runtime, blob):
    envelope = json.loads(blob)
    check(runtime, envelope["payload"].encode(), base64.b64decode(envelope["signature"]))
    return json.loads(envelope["payload"])


def openssl(*args, **options):
    return subprocess.run([OPENSSL, *args], capture_output=True, **options)


def check(runtime, payload, signature):
    # SubjectPublicKeyInfo for Ed25519 is this prefix and the raw key.
    der = bytes.fromhex("302a300506032b6570032100") + base64.b64decode(runtime.key.read_text())
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "key").write_bytes(der)
        (folder / "message").write_bytes(runtime.domain + payload)
        (folder / "signature").write_bytes(signature)
        done = openssl("pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER", "-inkey", folder / "key",
                       "-in", folder / "message", "-sigfile", folder / "signature")
    if done.returncode:
        fail("the approval isn't signed by this repository's key")


def sign(runtime, payload, private):
    payload = json.dumps(payload, separators=(",", ":"))
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "message").write_bytes(runtime.domain + payload.encode())
        fd = os.open(folder / "key", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as key:
            key.write(private)
        done = openssl("pkeyutl", "-sign", "-rawin", "-inkey", folder / "key", "-in", folder / "message")
    if done.returncode:
        fail("signing failed")
    check(runtime, payload.encode(), done.stdout)
    return json.dumps({"payload": payload, "signature": base64.b64encode(done.stdout).decode()}) + "\n"


def output(**values):
    lines = "".join(f"{name}={value}\n" for name, value in values.items())
    print(lines, end="")
    if path := os.environ.get("GITHUB_OUTPUT"):
        with open(path, "a") as out:
            out.write(lines)


def candidate(runtime):
    if not runtime.key.read_text().strip():
        print(f"::notice::{runtime.title} updates aren't set up: run runtime_updates.py {runtime.name} setup")
        return output(due="false")
    now = datetime.datetime.now(datetime.timezone.utc)
    docs = {arch: packument(runtime, arch) for arch in (*ARCHES, LINUX)}
    asked = os.environ.get("VERSION", "").strip()
    if asked and not number(asked):
        fail("VERSION is not a release")
    version = asked or choose(runtime, docs, now) or fail("npm has no release that has been out a day")
    current, _ = approved(runtime)
    if not asked and (current or {}).get("paused"):
        print("::notice::Paused by hand: approve a newer version to go on")
        return output(due="false")
    if not asked and not newer(runtime, version, current):
        print(f"Nothing newer than what apps run ({version})")
        return output(due="false")
    sums = {"linux": integrity(runtime, docs[LINUX], LINUX, version)[0]}
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        for arch in ARCHES:
            sums[arch], url = integrity(runtime, docs[arch], arch, version)
            fetch(url, sums[arch], folder / f"{arch}.tgz")
            unpack(runtime, folder / f"{arch}.tgz", arch, folder / arch)
            signed(runtime, folder / arch)
        offers = models(runtime, folder / "arm64/bin" / runtime.name)
        if keep := os.environ.get("KEEP"):
            # In a tar, so what may be run still may be after the upload.
            with tarfile.open(keep, "w") as tar:
                tar.add(folder / "arm64", ".")
    print(json.dumps(offers, indent=2))
    output(due=str(bool(asked) or due(offers, current, now)).lower(), version=version,
           models=json.dumps(offers, separators=(",", ":")), refs=json.dumps(refs(runtime)), **sums)


def linux(runtime):
    """The Linux build of the release `candidate` chose, unpacked in CANDIDATE."""
    version, expected, tree = os.environ["VERSION"], os.environ["LINUX"], Path(os.environ["CANDIDATE"])
    if not number(version):
        fail("VERSION is not a release")
    found, url = integrity(runtime, packument(runtime, LINUX), LINUX, version)
    if found != expected:
        fail("npm's checksum has changed")
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        size = fetch(url, expected, folder / "archive.tgz")
        unpack(runtime, folder / "archive.tgz", LINUX, tree)
        vouched(runtime, version, tree, folder)
    output(size=size)


def refs(runtime):
    """What to test with: this commit, and the release people have now."""
    repo, here = os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_SHA"]
    tag = subprocess.run(["gh", "api", f"repos/{repo}/releases/latest", "-q", ".tag_name"],
                         check=True, capture_output=True, text=True).stdout.strip()
    has = subprocess.run(["gh", "api", "--silent", f"repos/{repo}/contents/{runtime.gate}?ref={tag}"], capture_output=True)
    return [here] + ([tag] if has.returncode == 0 else [])


def approve(runtime):
    """Never runs the runtime: what the tests said is checked against npm again."""
    private = os.environ.get(runtime.secret) or fail(f"{runtime.secret} is missing")
    now = datetime.datetime.now(datetime.timezone.utc)
    current, parent = approved(runtime)
    # Taking a version back pauses the daily run, or it would approve it again.
    release, offers, paused = None, {}, True
    if os.environ.get("WITHDRAW") != "true":
        version = os.environ["VERSION"]
        if not number(version):
            fail("VERSION is not a release")
        release = {"version": version}
        tested = {"arm64": os.environ["ARM64"], "x64": os.environ["X64"], LINUX: os.environ["LINUX"]}
        for arch, checksum in tested.items():
            release[arch], _ = integrity(runtime, packument(runtime, arch), arch, version)
            if release[arch] != checksum:
                fail(f"{arch}: npm's checksum isn't the one that was tested")
        release[LINUX] = {"integrity": release[LINUX], "size": int(os.environ["LINUX_SIZE"])}
        offers = clean(runtime, json.loads(os.environ["MODELS"]))
        before = ((current or {}).get(runtime.name) or {}).get("version") or (current or {}).get("withdrew")
        paused = bool(before) and number(version) < number(before)
    blob = sign(runtime, {"sequence": (current or {}).get("sequence", 0) + 1, "issued": now.isoformat(timespec="seconds"),
                 runtime.name: release, "models": offers, "paused": paused,
                 "withdrew": None if release else ((current or {}).get(runtime.name) or {}).get("version")}, private)
    title = f"{runtime.title} {release['version']}" if release else f"Back to each build's own {runtime.title}"
    entry = git("hash-object", "-w", "--stdin", input=blob.encode()).decode().strip()
    tree = git("mktree", input=f"100644 blob {entry}\t{FILE}\n".encode()).decode().strip()
    who = {"GIT_AUTHOR_NAME": "github-actions[bot]", "GIT_COMMITTER_NAME": "github-actions[bot]",
           "GIT_AUTHOR_EMAIL": "41898282+github-actions[bot]@users.noreply.github.com",
           "GIT_COMMITTER_EMAIL": "41898282+github-actions[bot]@users.noreply.github.com"}
    commit = git("commit-tree", tree, *(["-p", parent] if parent else []), "-m", title,
                 env=os.environ | who).decode().strip()
    # Not forced: an approval published meanwhile makes this one fail.
    git("push", "origin", f"{commit}:refs/heads/{runtime.branch}")
    print(f"Approved: {title}")


def setup(runtime):
    """The private key goes from memory to GitHub: never to disk or the screen."""
    if runtime.key.read_text().strip():
        fail(f"{runtime.key} already has a key; empty it first to replace it")
    repo = subprocess.run(["gh", "repo", "view", "--json", "nameWithOwner", "-q", ".nameWithOwner"],
                          check=True, capture_output=True, text=True, cwd=NATIVE).stdout.strip()
    environment = f"repos/{repo}/environments/{runtime.branch}"
    rules = {"deployment_branch_policy": {"protected_branches": False, "custom_branch_policies": True}}
    gh = lambda *args, **options: subprocess.run(["gh", *args], check=True, capture_output=True, **options)
    gh("api", "-X", "PUT", environment, "--input", "-", input=json.dumps(rules).encode())
    names = gh("api", f"{environment}/deployment-branch-policies", "-q", ".branch_policies[].name").stdout.split()
    if b"main" not in names:
        gh("api", "-X", "POST", f"{environment}/deployment-branch-policies", "-f", "name=main")
    made = openssl("genpkey", "-algorithm", "ed25519")
    public = openssl("pkey", "-pubout", "-outform", "DER", input=made.stdout)
    if made.returncode or public.returncode or len(public.stdout) != 44:
        fail("this needs OpenSSL 3 (set PM_OPENSSL to Homebrew's openssl@3)")
    gh("secret", "set", runtime.secret, "--env", runtime.branch, "--repo", repo, input=made.stdout)
    runtime.key.write_text(base64.b64encode(public.stdout[-32:]).decode() + "\n")
    print(f"The key is in {repo}'s {runtime.branch} environment. Commit {runtime.key.name}, its public half.")


if __name__ == "__main__":
    asked, does = (RUNTIMES.get(sys.argv[1]), sys.argv[2]) if len(sys.argv) == 3 else (None, "")
    step = {"candidate": candidate, "linux": linux, "approve": approve, "setup": setup}.get(does)
    if not asked or not step:
        sys.exit(__doc__)
    step(asked)
