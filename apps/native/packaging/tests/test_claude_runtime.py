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
import claude_runtime as tool

NOW = datetime.datetime(2026, 12, 21, 12, tzinfo=datetime.timezone.utc)
SUM = "sha512-" + base64.b64encode(bytes(64)).decode()
MODELS = {"opus": "claude-opus-9-9", "sonnet": "claude-sonnet-9-9"}


def openssl3():
    for found in (os.environ.get("PM_OPENSSL"), shutil.which("openssl"), "/opt/homebrew/opt/openssl@3/bin/openssl"):
        if found and Path(found).exists():
            if subprocess.run([found, "version"], capture_output=True, text=True).stdout.startswith("OpenSSL 3"):
                return found


def npm(latest, **days):
    """{version: days since it was published}, as both packages list it."""
    versions = {v.replace("_", ".").lstrip("v"): d for v, d in days.items()}
    return {"dist-tags": {"latest": latest},
            "time": {v: (NOW - datetime.timedelta(days=d)).isoformat().replace("+00:00", "Z") for v, d in versions.items()},
            "versions": {v: {"dist": {"integrity": SUM, "tarball": tool.REGISTRY + "x.tgz"}} for v in versions}}


class Choosing(unittest.TestCase):
    def test_the_newest_release_out_a_day_on_both_macs(self):
        doc = npm("999.0.3", v999_0_1=5, v999_0_2=2, v999_0_3=0.5, v999_0_10=9)
        # .10 is past npm's latest; .3 is too new.
        self.assertEqual(tool.choose({"arm64": doc, "x64": doc}, NOW), "999.0.2")
        other = npm("999.0.3", v999_0_1=5)
        self.assertEqual(tool.choose({"arm64": doc, "x64": other}, NOW), "999.0.1")
        doc["versions"]["999.0.2"]["deprecated"] = "broken"
        self.assertEqual(tool.choose({"arm64": doc, "x64": doc}, NOW), "999.0.1")

    def test_only_plain_releases_are_versions(self):
        self.assertEqual(tool.number("2.1.354"), (2, 1, 354))
        for bad in ("2.1", "2.1.3-beta", "../1", "2.1.3\n", "", None):
            self.assertIsNone(tool.number(bad), bad)

    def test_new_models_at_once_and_otherwise_every_two_weeks(self):
        def approved(days):
            return {"claude": {"version": "999.0.1"}, "models": MODELS,
                    "issued": (NOW - datetime.timedelta(days=days)).isoformat()}
        self.assertTrue(tool.due(MODELS, None, NOW))
        self.assertFalse(tool.due(MODELS, approved(3), NOW))
        self.assertTrue(tool.due(MODELS, approved(14), NOW))
        self.assertTrue(tool.due(MODELS | {"opus": "claude-opus-10"}, approved(0), NOW))
        self.assertFalse(tool.newer("999.0.1", approved(20)))
        self.assertTrue(tool.newer("999.0.2", approved(20)))
        self.assertFalse(tool.newer(json.loads(tool.PINS.read_text())["claude"], None))

    def test_a_release_without_opus_or_sonnet_is_refused(self):
        self.assertEqual(tool.clean(MODELS), MODELS)
        for bad in ({"opus": "x"}, MODELS | {"x\ny": "z"}):
            with self.assertRaises(SystemExit):
                tool.clean(bad)

    def test_only_the_archives_one_executable_is_taken(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            for kind, good in ((tarfile.REGTYPE, True), (tarfile.SYMTYPE, False)):
                with tarfile.open(folder / "a.tgz", "w:gz") as tar:
                    member = tarfile.TarInfo("package/claude")
                    member.type, member.size, member.linkname = kind, 2 if good else 0, "/bin/ls"
                    tar.addfile(member, io.BytesIO(b"hi"))
                if good:
                    tool.unpack(folder / "a.tgz", folder / "claude")
                    self.assertEqual((folder / "claude").read_bytes(), b"hi")
                else:
                    with self.assertRaises(SystemExit):
                        tool.unpack(folder / "a.tgz", folder / "claude")


@unittest.skipUnless(openssl3(), "needs OpenSSL 3")
class Approving(unittest.TestCase):
    """The whole approval, signed and pushed to a repository of its own."""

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
        patch = mock.patch.multiple(tool, OPENSSL=openssl3(), KEY=self.root / "key.txt")
        patch.start()
        self.addCleanup(patch.stop)
        self.private = self.key()

    def key(self):
        private = tool.openssl("genpkey", "-algorithm", "ed25519").stdout
        public = tool.openssl("pkey", "-pubout", "-outform", "DER", input=private).stdout
        tool.KEY.write_text(base64.b64encode(public[-32:]).decode() + "\n")
        return private.decode()

    def approve(self, version="", sums=SUM, **more):
        doc = npm(version, **{"v" + version.replace(".", "_"): 2}) if version else {}
        env = {tool.SECRET: self.private, "VERSION": version, "ARM64": sums, "X64": sums, "MODELS": json.dumps(MODELS)}
        with mock.patch.object(tool, "packument", lambda arch: doc), mock.patch.dict(os.environ, env | more), \
                contextlib.redirect_stdout(io.StringIO()):
            tool.approve()
        return tool.approved()[0]

    def test_each_approval_follows_the_last_and_going_back_pauses(self):
        self.assertEqual(tool.approved(), (None, None))
        first = self.approve("999.0.1")
        self.assertEqual((first["sequence"], first["claude"]["version"], first["paused"]), (1, "999.0.1", False))
        self.assertEqual(self.approve("999.0.2")["sequence"], 2)
        back = self.approve("999.0.1")
        self.assertEqual((back["sequence"], back["paused"]), (3, True))
        self.assertFalse(self.approve("999.0.3")["paused"])
        withdrawn = self.approve(WITHDRAW="true")
        self.assertEqual((withdrawn["sequence"], withdrawn["claude"], withdrawn["paused"]), (5, None, True))
        # The version withdrawn is newer than the one approved after it.
        self.assertTrue(self.approve("999.0.2")["paused"])
        log = subprocess.run(["git", "log", "--format=%s", "FETCH_HEAD"], capture_output=True, text=True).stdout
        self.assertEqual(log.count("\n"), 6)

    def test_a_paused_daily_run_does_nothing(self):
        self.approve("999.0.2")
        self.approve(WITHDRAW="true")
        doc = npm("999.0.9", v999_0_9=3)
        doc["time"]["999.0.9"] = "2020-01-01T00:00:00Z"
        said = io.StringIO()
        with mock.patch.object(tool, "packument", lambda arch: doc), contextlib.redirect_stdout(said), \
                mock.patch.dict(os.environ, {"GITHUB_OUTPUT": ""}):
            tool.candidate()
        self.assertIn("due=false", said.getvalue())
        self.assertIn("Paused", said.getvalue())

    def test_what_was_tested_is_what_is_signed(self):
        with self.assertRaises(SystemExit):
            self.approve("999.0.1", sums="sha512-other")
        self.assertEqual(tool.approved(), (None, None))

    def test_another_keys_approval_is_refused(self):
        self.approve("999.0.1")
        self.key()
        with self.assertRaises(SystemExit):
            tool.approved()

    def test_without_a_key_nothing_is_asked(self):
        tool.KEY.write_text("")
        with mock.patch.object(tool, "packument", side_effect=AssertionError), \
                contextlib.redirect_stdout(io.StringIO()) as said, mock.patch.dict(os.environ, {"GITHUB_OUTPUT": ""}):
            tool.candidate()
        self.assertIn("due=false", said.getvalue())


if __name__ == "__main__":
    unittest.main()
