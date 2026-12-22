"""Pick, check and sign the Claude Code version Powermove approves.

The app side is crates/agents/src/approved.rs; the job is
.github/workflows/claude-runtime.yml; docs/native/claude-updates.md explains both.

  claude_runtime.py candidate   choose a release, check it, say whether it is due
  claude_runtime.py approve     sign it and publish it to the claude-runtime branch
  claude_runtime.py setup       once, on the owner's Mac: the key and environment
"""
import base64
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

NATIVE = Path(__file__).resolve().parent.parent
KEY = NATIVE / "crates/agents/fixtures/claude-approval-key.txt"
PINS = NATIVE / "crates/agents/fixtures/runtime-pins.json"
GATE = "apps/native/crates/agents/tests/claude_release.rs"
DOMAIN = b"powermove-claude-runtime-v1\n"
BRANCH, FILE = "claude-runtime", "approved.json"
SECRET = "CLAUDE_APPROVAL_PRIVATE_KEY"
REGISTRY = "https://registry.npmjs.org/"
ARCHES = ("arm64", "x64")
# A release the npm registry pulls is usually pulled within hours.
SETTLE = datetime.timedelta(days=1)
# Each version is a large download for everyone: without new models, this often.
AT_MOST_EVERY = datetime.timedelta(days=14)
REQUIREMENT = ('=anchor apple generic and identifier "com.anthropic.claude-code" '
               'and certificate leaf[subject.OU] = "Q6L2SF6YDW"')
HOMEBREW = "/opt/homebrew/opt/openssl@3/bin/openssl"
OPENSSL = os.environ.get("PM_OPENSSL") or (HOMEBREW if Path(HOMEBREW).exists() else "openssl")


def fail(why):
    sys.exit(f"claude_runtime: {why}")


def number(version):
    """2.1.354 in order; None for anything but a plain release."""
    if not re.fullmatch(r"\d{1,9}\.\d{1,9}\.\d{1,9}", version or ""):
        return None
    return tuple(int(part) for part in version.split("."))


def package(arch):
    return f"@anthropic-ai/claude-code-darwin-{arch}"


def packument(arch):
    with urllib.request.urlopen(REGISTRY + package(arch).replace("/", "%2F"), timeout=60) as reply:
        return json.load(reply)


def when(text):
    return datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))


def choose(packuments, now):
    """The newest release up to npm's `latest`, out a day, on both kinds of Mac."""
    def ready(doc, version):
        entry = doc["versions"].get(version)
        return (entry and not entry.get("deprecated") and number(version) <= number(doc["dist-tags"]["latest"])
                and now - when(doc["time"][version]) >= SETTLE)
    versions = [v for v in packuments["arm64"]["versions"]
                if number(v) and all(ready(doc, v) for doc in packuments.values())]
    return max(versions, key=number, default=None)


def integrity(doc, arch, version):
    """The release's SHA-512, from its own npm entry."""
    dist = (doc["versions"].get(version) or fail(f"npm has no {package(arch)} {version}"))["dist"]
    value = dist["integrity"]
    if not value.startswith("sha512-") or len(base64.b64decode(value[7:], validate=True)) != 64:
        fail(f"{arch}: npm gives no SHA-512")
    if not dist["tarball"].startswith(REGISTRY):
        fail(f"{arch}: the archive isn't on npm")
    return value, dist["tarball"]


def newer(version, approved):
    """Newer than what apps already run."""
    current = ((approved or {}).get("claude") or {}).get("version")
    return number(version) > max(number(json.loads(PINS.read_text())["claude"]), number(current) or (0, 0, 0))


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


def unpack(archive, target):
    """The one file the app takes, as its installer takes it."""
    with tarfile.open(archive) as tar:
        found = [m for m in tar.getmembers() if m.name == "package/claude"]
        if len(found) != 1 or not found[0].isreg() or found[0].size > 1 << 30:
            fail("the archive isn't laid out as the app expects")
        with tar.extractfile(found[0]) as source, open(target, "wb") as out:
            while chunk := source.read(1 << 20):
                out.write(chunk)
    target.chmod(0o755)


def models(binary):
    """The models it offers with nobody signed in: menu name to model."""
    with tempfile.TemporaryDirectory() as home:
        ask = {"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}}
        out = subprocess.run(
            [binary, "--print", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
             "--tools", "", "--setting-sources", ""],
            input=json.dumps(ask) + "\n", capture_output=True, text=True, timeout=60,
            env={"HOME": home, "CLAUDE_CONFIG_DIR": home, "PATH": "/usr/bin:/bin"}).stdout
    for line in out.splitlines():
        reply = json.loads(line).get("response", {}) if line.startswith("{") else {}
        if reply.get("request_id") == "models":
            return clean({m["value"]: m.get("resolvedModel") or m["value"] for m in reply["response"]["models"]})
    fail("Claude Code didn't list its models")


def clean(listed):
    if not {"opus", "sonnet"} <= set(listed):
        fail("Claude Code no longer offers opus and sonnet by name")
    if not all(re.fullmatch(r"[A-Za-z0-9.\[\]_-]{1,80}", text) for pair in listed.items() for text in pair):
        fail("unexpected model names")
    return dict(sorted(listed.items()))


def git(*args, **options):
    return subprocess.run(["git", *args], check=True, capture_output=True, **options).stdout


def approved():
    """(payload, commit) on the branch, or (None, None) before the first."""
    if not git("ls-remote", "--heads", "origin", f"refs/heads/{BRANCH}"):
        return None, None
    git("fetch", "--no-tags", "origin", f"refs/heads/{BRANCH}")
    commit = git("rev-parse", "FETCH_HEAD", text=True).strip()
    return opened(git("show", f"{commit}:{FILE}")), commit


def opened(blob):
    envelope = json.loads(blob)
    check(envelope["payload"].encode(), base64.b64decode(envelope["signature"]))
    return json.loads(envelope["payload"])


def openssl(*args, **options):
    return subprocess.run([OPENSSL, *args], capture_output=True, **options)


def check(payload, signature):
    # SubjectPublicKeyInfo for Ed25519 is this prefix and the raw key.
    der = bytes.fromhex("302a300506032b6570032100") + base64.b64decode(KEY.read_text())
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "key").write_bytes(der)
        (folder / "message").write_bytes(DOMAIN + payload)
        (folder / "signature").write_bytes(signature)
        done = openssl("pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER", "-inkey", folder / "key",
                       "-in", folder / "message", "-sigfile", folder / "signature")
    if done.returncode:
        fail("the approval isn't signed by this repository's key")


def sign(payload, private):
    payload = json.dumps(payload, separators=(",", ":"))
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "message").write_bytes(DOMAIN + payload.encode())
        fd = os.open(folder / "key", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as key:
            key.write(private)
        done = openssl("pkeyutl", "-sign", "-rawin", "-inkey", folder / "key", "-in", folder / "message")
    if done.returncode:
        fail("signing failed")
    check(payload.encode(), done.stdout)
    return json.dumps({"payload": payload, "signature": base64.b64encode(done.stdout).decode()}) + "\n"


def output(**values):
    lines = "".join(f"{name}={value}\n" for name, value in values.items())
    print(lines, end="")
    if path := os.environ.get("GITHUB_OUTPUT"):
        with open(path, "a") as out:
            out.write(lines)


def candidate():
    if not KEY.read_text().strip():
        print("::notice::Claude Code updates aren't set up: run claude_runtime.py setup")
        return output(due="false")
    now = datetime.datetime.now(datetime.timezone.utc)
    docs = {arch: packument(arch) for arch in ARCHES}
    asked = os.environ.get("VERSION", "").strip()
    if asked and not number(asked):
        fail("VERSION is not a release")
    version = asked or choose(docs, now) or fail("npm has no release that has been out a day")
    current, _ = approved()
    if not asked and (current or {}).get("paused"):
        print("::notice::Paused by hand: approve a newer version to go on")
        return output(due="false")
    if not asked and not newer(version, current):
        print(f"Nothing newer than what apps run ({version})")
        return output(due="false")
    sums = {}
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        for arch in ARCHES:
            sums[arch], url = integrity(docs[arch], arch, version)
            fetch(url, sums[arch], folder / f"{arch}.tgz")
            unpack(folder / f"{arch}.tgz", folder / arch)
            subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "-R", REQUIREMENT, "--", folder / arch],
                           check=True)
        offers = models(folder / "arm64")
        if keep := os.environ.get("KEEP"):
            (folder / "arm64").replace(keep)
    print(json.dumps(offers, indent=2))
    output(due=str(bool(asked) or due(offers, current, now)).lower(), version=version,
           models=json.dumps(offers, separators=(",", ":")), refs=json.dumps(refs()), **sums)


def refs():
    """What to test with: this commit, and the release people have now."""
    repo, here = os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_SHA"]
    tag = subprocess.run(["gh", "api", f"repos/{repo}/releases/latest", "-q", ".tag_name"],
                         check=True, capture_output=True, text=True).stdout.strip()
    has = subprocess.run(["gh", "api", "--silent", f"repos/{repo}/contents/{GATE}?ref={tag}"], capture_output=True)
    return [here] + ([tag] if has.returncode == 0 else [])


def approve():
    """Never runs Claude Code: what the tests said is checked against npm again."""
    private = os.environ.get(SECRET) or fail(f"{SECRET} is missing")
    now = datetime.datetime.now(datetime.timezone.utc)
    current, parent = approved()
    # Taking a version back pauses the daily run, or it would approve it again.
    release, offers, paused = None, {}, True
    if os.environ.get("WITHDRAW") != "true":
        version = os.environ["VERSION"]
        if not number(version):
            fail("VERSION is not a release")
        release = {"version": version}
        for arch in ARCHES:
            release[arch], _ = integrity(packument(arch), arch, version)
            if release[arch] != os.environ[arch.upper()]:
                fail(f"{arch}: npm's checksum isn't the one that was tested")
        offers = clean(json.loads(os.environ["MODELS"]))
        before = ((current or {}).get("claude") or {}).get("version") or (current or {}).get("withdrew")
        paused = bool(before) and number(version) < number(before)
    blob = sign({"sequence": (current or {}).get("sequence", 0) + 1, "issued": now.isoformat(timespec="seconds"),
                 "claude": release, "models": offers, "paused": paused,
                 "withdrew": None if release else ((current or {}).get("claude") or {}).get("version")}, private)
    title = f"Claude Code {release['version']}" if release else "Back to each build's own Claude Code"
    entry = git("hash-object", "-w", "--stdin", input=blob.encode()).decode().strip()
    tree = git("mktree", input=f"100644 blob {entry}\t{FILE}\n".encode()).decode().strip()
    who = {"GIT_AUTHOR_NAME": "github-actions[bot]", "GIT_COMMITTER_NAME": "github-actions[bot]",
           "GIT_AUTHOR_EMAIL": "41898282+github-actions[bot]@users.noreply.github.com",
           "GIT_COMMITTER_EMAIL": "41898282+github-actions[bot]@users.noreply.github.com"}
    commit = git("commit-tree", tree, *(["-p", parent] if parent else []), "-m", title,
                 env=os.environ | who).decode().strip()
    # Not forced: an approval published meanwhile makes this one fail.
    git("push", "origin", f"{commit}:refs/heads/{BRANCH}")
    print(f"Approved: {title}")


def setup():
    """The private key goes from memory to GitHub: never to disk or the screen."""
    if KEY.read_text().strip():
        fail(f"{KEY} already has a key; empty it first to replace it")
    repo = subprocess.run(["gh", "repo", "view", "--json", "nameWithOwner", "-q", ".nameWithOwner"],
                          check=True, capture_output=True, text=True, cwd=NATIVE).stdout.strip()
    environment = f"repos/{repo}/environments/{BRANCH}"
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
    gh("secret", "set", SECRET, "--env", BRANCH, "--repo", repo, input=made.stdout)
    KEY.write_text(base64.b64encode(public.stdout[-32:]).decode() + "\n")
    print(f"The key is in {repo}'s {BRANCH} environment. Commit {KEY.name}, its public half.")


if __name__ == "__main__":
    {"candidate": candidate, "approve": approve, "setup": setup}.get(
        sys.argv[1] if len(sys.argv) == 2 else "", lambda: sys.exit(__doc__))()
