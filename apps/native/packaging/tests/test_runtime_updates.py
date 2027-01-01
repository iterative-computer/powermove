import base64
import contextlib
import datetime
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import runtime_updates as tool
from runtime_updates import CLAUDE, CODEX

NOW = datetime.datetime(2026, 12, 21, 12, tzinfo=datetime.timezone.utc)
SUM = "sha512-" + base64.b64encode(bytes(64)).decode()
MODELS = {CLAUDE: {"opus": "claude-opus-9-9", "sonnet": "claude-sonnet-9-9"},
          CODEX: {"default": "gpt-9.9-sol", "gpt-9.9-sol": "GPT-9.9 Sol"}}


def openssl3():
    for found in (os.environ.get("PM_OPENSSL"), shutil.which("openssl"), "/opt/homebrew/opt/openssl@3/bin/openssl"):
        if found and Path(found).exists():
            if subprocess.run([found, "version"], capture_output=True, text=True).stdout.startswith("OpenSSL 3"):
                return found


def npm(latest, **days):
    """{version: days since it was published}, as Claude Code's packages list
    it and as Codex's one package does, a build for each machine beside it."""
    versions = {v.replace("_", ".").lstrip("v"): d for v, d in days.items()}
    versions |= {f"{v}-{tool.system(arch)}": d for v, d in versions.items() for arch in (*tool.ARCHES, tool.LINUX)}
    return {"dist-tags": {"latest": latest},
            "time": {v: (NOW - datetime.timedelta(days=d)).isoformat().replace("+00:00", "Z") for v, d in versions.items()},
            "versions": {v: {"dist": {"integrity": SUM, "tarball": tool.REGISTRY + "x.tgz"}} for v in versions}}


class Choosing(unittest.TestCase):
    def test_the_newest_release_out_a_day_on_both_macs(self):
        for runtime in (CLAUDE, CODEX):
            choose = lambda arm64, x64: tool.choose(runtime, {"arm64": arm64, "x64": x64}, NOW)
            doc = npm("999.0.3", v999_0_1=5, v999_0_2=2, v999_0_3=0.5, v999_0_10=9)
            # .10 is past npm's latest; .3 is too new.
            self.assertEqual(choose(doc, doc), "999.0.2")
            self.assertEqual(choose(doc, npm("999.0.3", v999_0_1=5)), "999.0.1")
            doc["versions"][runtime.published("999.0.2", "x64")]["deprecated"] = "broken"
            self.assertEqual(choose(doc, doc), "999.0.1")

    def test_codex_without_a_build_for_one_mac_waits(self):
        doc = npm("999.0.2", v999_0_1=5, v999_0_2=2)
        del doc["versions"]["999.0.2-darwin-x64"]
        self.assertEqual(tool.choose(CODEX, {"arm64": doc, "x64": doc}, NOW), "999.0.1")

    def test_only_plain_releases_are_versions(self):
        self.assertEqual(tool.number("2.1.354"), (2, 1, 354))
        for bad in ("2.1", "2.1.3-beta", "../1", "2.1.3\n", "", None):
            self.assertIsNone(tool.number(bad), bad)

    def test_new_models_at_once_and_otherwise_every_two_weeks(self):
        for runtime, models in MODELS.items():
            def approved(days):
                return {runtime.name: {"version": "999.0.1"}, "models": models,
                        "issued": (NOW - datetime.timedelta(days=days)).isoformat()}
            self.assertTrue(tool.due(models, None, NOW))
            self.assertFalse(tool.due(models, approved(3), NOW))
            self.assertTrue(tool.due(models, approved(14), NOW))
            self.assertTrue(tool.due(models | {"new": "new"}, approved(0), NOW))
            self.assertFalse(tool.newer(runtime, "999.0.1", approved(20)))
            self.assertTrue(tool.newer(runtime, "999.0.2", approved(20)))
            self.assertFalse(tool.newer(runtime, json.loads(tool.PINS.read_text())[runtime.name], None))

    def test_a_release_without_the_names_setup_uses_is_refused(self):
        for runtime, models in MODELS.items():
            self.assertEqual(tool.clean(runtime, models), models)
            for bad in (dict(list(models.items())[1:]), models | {"x\ny": "z"}):
                with self.assertRaises(SystemExit):
                    tool.clean(runtime, bad)

    def test_codexs_models_are_asked_as_the_app_asks(self):
        with tempfile.TemporaryDirectory() as folder:
            codex = Path(folder) / "codex"
            codex.write_text(f"""#!{sys.executable} -I
import json, sys
for line in sys.stdin:
    ask = json.loads(line)
    print(json.dumps({{"method": "something/else"}}))
    listed = [{{"model": "gpt-9.9-sol", "displayName": "GPT-9.9 Sol", "isDefault": True}}]
    print(json.dumps({{"id": ask["id"], "result": {{"data": listed}}}}), flush=True)
""")
            codex.chmod(0o755)
            self.assertEqual(tool.models(CODEX, codex), MODELS[CODEX])

    def test_only_what_the_app_takes_is_unpacked(self):
        inside = "package/vendor/aarch64-apple-darwin/"
        cases = [
            (CLAUDE, [("package/claude", 0o755), ("package/README.md", 0o644)], ["bin/claude"]),
            (CODEX, [(inside + "bin/codex", 0o755), (inside + "codex-path/rg", 0o755), ("package/package.json", 0o644),
                     (inside + "codex-resources/voice/lib/x.dylib", 0o755), (inside + "codex-package.json", 0o644),
                     ("package/vendor/x86_64-apple-darwin/bin/codex", 0o755)],
             ["bin/codex", "codex-package.json", "codex-path/rg"]),
        ]
        for runtime, members, expected in cases:
            with self.subTest(runtime.name):
                tree = self.unpack(runtime, members)
                self.assertEqual(sorted(str(f.relative_to(tree)) for f in tree.rglob("*") if f.is_file()), expected)
                self.assertTrue(os.access(tree / "bin" / runtime.name, os.X_OK))
                main = members[0][0]
                for bad in ([(main, 0o755, tarfile.SYMTYPE)], members[1:2], [members[0], members[0]]):
                    with self.assertRaises(SystemExit):
                        self.unpack(runtime, bad)
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside)
        # An absolute path once the folder's name is taken off, too.
        for path in ("../../../../out", f"{outside}/out", "./out", "codex-path//out"):
            with self.subTest(path), self.assertRaises(SystemExit):
                self.unpack(CODEX, [(inside + "bin/codex", 0o755), (inside + path, 0o644)])
        self.assertEqual(list(outside.iterdir()), [])

    def test_linux_takes_its_own_build(self):
        inside = "package/vendor/x86_64-unknown-linux-musl/"
        tree = self.unpack(CODEX, [(inside + "bin/codex", 0o755), (inside + "codex-resources/bwrap", 0o755),
                                   ("package/vendor/x86_64-apple-darwin/bin/codex", 0o755)], tool.LINUX)
        self.assertEqual(sorted(f.name for f in tree.rglob("*") if f.is_file()), ["bwrap", "codex"])
        self.assertEqual(CLAUDE.package(tool.LINUX), "@anthropic-ai/claude-code-linux-x64")
        self.assertEqual(CODEX.published("999.0.1", tool.LINUX), "999.0.1-linux-x64")

    @unittest.skipUnless(shutil.which("gpg"), "needs GnuPG")
    def test_a_linux_claude_code_needs_anthropics_word(self):
        tree = self.unpack(CLAUDE, [("package/claude", 0o755)], tool.LINUX)
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        gpg = ["gpg", "--homedir", folder, "--batch", "--yes", "--passphrase", ""]
        run = lambda *args: subprocess.run([*gpg, *args], check=True, capture_output=True, text=True).stdout
        run("--quick-generate-key", "someone", "ed25519", "sign")
        key = next(line.split(":")[9] for line in run("--list-keys", "--with-colons").splitlines() if line.startswith("fpr"))
        sent = {"claude-code.asc": run("--armor", "--export").encode()}

        def manifest(version, checksum):
            said = json.dumps({"version": version, "platforms": {tool.LINUX: {"checksum": checksum}}})
            (folder / "m").write_text(said)
            run("--detach-sign", "--armor", "--output", folder / "s", folder / "m")
            sent.update({"manifest.json": said.encode(), "manifest.json.sig": (folder / "s").read_bytes()})

        def vouched(trusted=key):
            with tempfile.TemporaryDirectory() as work, mock.patch.multiple(
                    tool, ANTHROPIC_SIGNER=trusted,
                    download=lambda url, target: Path(target).write_bytes(sent[url.rsplit("/", 1)[1]])), \
                    contextlib.redirect_stderr(io.StringIO()):
                tool.vouched(CLAUDE, "999.0.1", tree, Path(work))

        ours = tool.sha256(tree / "bin/claude")
        manifest("999.0.1", ours)
        vouched()
        with self.assertRaises(SystemExit):
            vouched("0" * 40)
        sent["manifest.json"] += b" "
        with self.assertRaises(SystemExit):
            vouched()
        for version, checksum in (("999.0.0", ours), ("999.0.1", "0" * 64)):
            manifest(version, checksum)
            with self.subTest(version), self.assertRaises(SystemExit):
                vouched()

    def unpack(self, runtime, members, arch="arm64"):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        with tarfile.open(folder / "a.tgz", "w:gz") as tar:
            for name, mode, *kind in members:
                member = tarfile.TarInfo(name)
                member.type, member.mode, member.linkname = (kind or [tarfile.REGTYPE])[0], mode, "/bin/ls"
                member.size = 0 if kind else 2
                tar.addfile(member, io.BytesIO(b"hi"))
        tool.unpack(runtime, folder / "a.tgz", arch, folder / "tree")
        return folder / "tree"

    @unittest.skipUnless(sys.platform == "darwin", "needs codesign")
    def test_every_executable_must_be_its_makers(self):
        tree = self.unpack(CODEX, [("package/vendor/aarch64-apple-darwin/bin/codex", 0o755)])
        shutil.copy("/bin/ls", tree / "bin/codex")
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            tool.signed(CODEX, tree)


class Approving:
    """The whole approval, signed and pushed to a repository of its own."""
    runtime = None

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        run = lambda *args: subprocess.run(["git", *args], check=True, capture_output=True, cwd=self.root)
        run("init", "--bare", "origin.git")
        run("init", "work")
        run("-C", "work", "remote", "add", "origin", str(self.root / "origin.git"))
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(self.root / "work")
        patch = mock.patch.multiple(tool, OPENSSL=openssl3(), NATIVE=self.root)
        patch.start()
        self.addCleanup(patch.stop)
        self.runtime.key.parent.mkdir(parents=True)
        self.private = self.key()

    def key(self):
        private = tool.openssl("genpkey", "-algorithm", "ed25519").stdout
        public = tool.openssl("pkey", "-pubout", "-outform", "DER", input=private).stdout
        self.runtime.key.write_text(base64.b64encode(public[-32:]).decode() + "\n")
        return private.decode()

    def approve(self, version="", **more):
        doc = npm(version, **{"v" + version.replace(".", "_"): 2}) if version else {}
        env = {self.runtime.secret: self.private, "VERSION": version, "ARM64": SUM, "X64": SUM, "LINUX": SUM, "LINUX_SIZE": "9",
               "MODELS": json.dumps(MODELS[self.runtime])}
        with mock.patch.object(tool, "packument", lambda runtime, arch: doc), mock.patch.dict(os.environ, env | more), \
                contextlib.redirect_stdout(io.StringIO()):
            tool.approve(self.runtime)
        return tool.approved(self.runtime)[0]

    def test_each_approval_follows_the_last_and_going_back_pauses(self):
        self.assertEqual(tool.approved(self.runtime), (None, None))
        first = self.approve("999.0.1")
        self.assertEqual((first["sequence"], first["paused"]), (1, False))
        self.assertEqual(first[self.runtime.name], {"version": "999.0.1", "arm64": SUM, "x64": SUM,
                                                    "linux-x64": {"integrity": SUM, "size": 9}})
        self.assertEqual(self.approve("999.0.2")["sequence"], 2)
        back = self.approve("999.0.1")
        self.assertEqual((back["sequence"], back["paused"]), (3, True))
        self.assertFalse(self.approve("999.0.3")["paused"])
        withdrawn = self.approve(WITHDRAW="true")
        self.assertEqual((withdrawn["sequence"], withdrawn[self.runtime.name], withdrawn["paused"]), (5, None, True))
        # The version withdrawn is newer than the one approved after it.
        self.assertTrue(self.approve("999.0.2")["paused"])
        log = subprocess.run(["git", "log", "--format=%s", "FETCH_HEAD"], capture_output=True, text=True).stdout
        self.assertEqual(log.count("\n"), 6)

    def test_a_paused_daily_run_does_nothing(self):
        self.approve("999.0.2")
        self.approve(WITHDRAW="true")
        doc = npm("999.0.9", v999_0_9=3)
        doc["time"] = dict.fromkeys(doc["time"], "2020-01-01T00:00:00Z")
        said = io.StringIO()
        with mock.patch.object(tool, "packument", lambda runtime, arch: doc), contextlib.redirect_stdout(said), \
                mock.patch.dict(os.environ, {"GITHUB_OUTPUT": ""}):
            tool.candidate(self.runtime)
        self.assertIn("due=false", said.getvalue())
        self.assertIn("Paused", said.getvalue())

    def test_what_was_tested_is_what_is_signed(self):
        for build in ("ARM64", "X64", "LINUX"):
            with self.subTest(build), self.assertRaises(SystemExit):
                self.approve("999.0.1", **{build: "sha512-other"})
        self.assertEqual(tool.approved(self.runtime), (None, None))

    def test_another_keys_approval_is_refused(self):
        self.approve("999.0.1")
        self.key()
        with self.assertRaises(SystemExit):
            tool.approved(self.runtime)

    def test_the_others_approval_is_never_this_ones(self):
        self.approve("999.0.1")
        blob = tool.git("show", f"FETCH_HEAD:{tool.FILE}")
        other = CODEX if self.runtime is CLAUDE else CLAUDE
        # Even with the same key: what is signed names the runtime.
        shutil.copy(self.runtime.key, other.key)
        self.assertEqual(tool.opened(self.runtime, blob)["sequence"], 1)
        with self.assertRaises(SystemExit):
            tool.opened(other, blob)

    def test_without_a_key_nothing_is_asked(self):
        self.runtime.key.write_text("")
        with mock.patch.object(tool, "packument", side_effect=AssertionError), \
                contextlib.redirect_stdout(io.StringIO()) as said, mock.patch.dict(os.environ, {"GITHUB_OUTPUT": ""}):
            tool.candidate(self.runtime)
        self.assertIn("due=false", said.getvalue())


@unittest.skipUnless(openssl3(), "needs OpenSSL 3")
class ApprovingClaudeCode(Approving, unittest.TestCase):
    runtime = CLAUDE


@unittest.skipUnless(openssl3(), "needs OpenSSL 3")
class ApprovingCodex(Approving, unittest.TestCase):
    runtime = CODEX


if __name__ == "__main__":
    unittest.main()
