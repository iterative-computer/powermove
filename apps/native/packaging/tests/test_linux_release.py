"""The Linux package's feed, from release.sh, and the launcher's way back."""
import base64
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
PACKAGING = HERE.parent
REPO = "iterative-computer/powermove"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


linux = load("linux_package", PACKAGING / "linux/package.py")
commands = load("release_commands", PACKAGING / "package.py")
release = load("release_files", PACKAGING / "release_artifacts.py")
FEED = f"https://github.com/{REPO}/releases/latest/download/appcast-linux.xml"


class LinuxReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        (self.root / "sparkle/bin").mkdir(parents=True)
        (self.root / "sparkle/bin/sign_update").symlink_to(HERE / "fixtures/sign_update")
        self.key_file = self.root / "key"
        self.key_file.write_text(base64.b64encode(os.urandom(32)).decode())
        self.key = commands.public_key_of(self.key_file)

    def package(self, **info):
        archive = self.root / "Powermove.tar.xz"
        data = json.dumps(linux.describe("2.1.0", True, FEED, self.key) | info).encode()
        with tarfile.open(archive, "w:xz") as tar:
            entry = tarfile.TarInfo("Powermove/share/powermove/info.json")
            entry.size = len(data)
            tar.addfile(entry, io.BytesIO(data))
        return archive

    def script(self, archive, **env):
        out = self.root / "out"
        env = {"PATH": os.environ["PATH"], "PM_RELEASE_VERSION": "2.1.0", "SPARKLE_DIR": str(self.root / "sparkle"),
               "PM_SPARKLE_KEY_FILE": str(self.key_file), "PM_SPARKLE_PUBLIC_KEY": self.key, **env}
        env = {name: value for name, value in env.items() if value}
        return out, subprocess.run(["bash", PACKAGING / "release.sh", "linux", archive, out],
                                   env=env, capture_output=True, text=True)

    def signed(self, out, key):
        feed = (out / "appcast-linux.xml").read_bytes()
        content, block = feed.split(b"<!-- sparkle-signatures:\n")
        (self.root / "content").write_bytes(content)
        commands.verify_ed25519(self.root / "content", re.search(rb"edSignature: (\S+)", block)[1].decode(), key)
        text = content.decode()
        archive = out / "Powermove-2.1.0-linux-x86_64.tar.xz"
        commands.verify_ed25519(archive, re.search('sparkle:edSignature="(.+?)"', text)[1], key)
        self.assertIn(f'length="{archive.stat().st_size}"', text)
        return text

    def test_the_feed_names_the_signed_archive_of_the_release(self):
        notes = self.root / "notes.md"
        notes.write_text("- **Faster**")
        out, done = self.script(self.package(), PM_RELEASE_NOTES=str(notes))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(sorted(path.name for path in out.iterdir()),
                         ["Powermove-2.1.0-linux-x86_64.tar.xz", "appcast-linux.xml"])
        text = self.signed(out, self.key)
        self.assertIn(f'url="https://github.com/{REPO}/releases/download/v2.1.0/Powermove-2.1.0-linux-x86_64.tar.xz"', text)
        self.assertIn("<sparkle:version>2.1.0</sparkle:version>", text)
        self.assertIn("<sparkle:minimumSystemVersion>2.39</sparkle:minimumSystemVersion>", text)
        self.assertIn("<![CDATA[- **Faster**]]>", text)
        release.verify_linux(out / "Powermove-2.1.0-linux-x86_64.tar.xz", "2.1.0", REPO, self.key)

    def test_a_package_of_another_version_or_key_gets_no_feed(self):
        for info in ({"CFBundleShortVersionString": "2.0.9"}, {"SUPublicEDKey": "another"}):
            out, done = self.script(self.package(**info))
            self.assertNotEqual(done.returncode, 0, info)
            self.assertFalse(out.exists(), info)
        for info in ({"CFBundleIdentifier": None}, {"SUFeedURL": "https://example.com/appcast-linux.xml"},
                     {"CFBundleShortVersionString": "2.0.9"}, {"SUPublicEDKey": "another"}):
            with self.assertRaises(ValueError):
                release.verify_linux(self.package(**info), "2.1.0", REPO, self.key)

    def test_a_dry_run_signs_with_a_key_nobody_trusts(self):
        out, done = self.script(self.package(), PM_RELEASE_EPHEMERAL_KEY="1", PM_SPARKLE_KEY_FILE="", PM_SPARKLE_PUBLIC_KEY="")
        self.assertEqual(done.returncode, 0, done.stderr)
        with self.assertRaises(ValueError):
            self.signed(out, self.key)

    def test_only_the_package_given_out_has_an_id_and_asks_a_public_feed(self):
        here = "http://127.0.0.1:8765/appcast-linux.xml"
        self.assertEqual(linux.describe("2.1.0"), {"CFBundleShortVersionString": "2.1.0"})
        self.assertEqual(linux.describe("2.1.0", False, here, self.key)["SUFeedURL"], here)
        self.assertEqual(linux.describe("2.1.0", True, FEED, self.key)["CFBundleIdentifier"], "com.zellzoi.powermove")
        for wrong in ((False, FEED, self.key), (True, here, self.key), (True, FEED, "short"), (True, FEED, None)):
            with self.assertRaises((ValueError, SystemExit)):
                linux.describe("2.1.0", *wrong)


BOOT = Path("/proc/sys/kernel/random/boot_id")


@unittest.skipUnless(sys.platform == "linux", "the launcher is the Linux package's")
class LauncherTests(unittest.TestCase):
    """`powermove-native` on the first starts of an update."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve() / "Power move"
        for folder in (self.root, self.root.parent / ".Power move-update/next"):
            (folder / "bin").mkdir(parents=True)
            (folder / "bin/powermove-native").write_bytes((PACKAGING / "linux/powermove-native").read_bytes())
            (folder / "bin/powermove-native.bin").write_text(f'#!/bin/sh\necho "{folder.name}:" "$@"\n')
            for file in (folder / "bin").iterdir():
                file.chmod(0o755)
        self.trial = self.root / ".trial"

    def start(self, *args, **screen):
        env = {key: value for key, value in os.environ.items() if key not in ("DISPLAY", "WAYLAND_DISPLAY")}
        return subprocess.run([self.root / "bin/powermove-native", *args], check=True, capture_output=True, text=True,
                              env=env | (screen or {"DISPLAY": ":0"})).stdout.strip()

    def test_a_first_start_that_died_gives_the_place_back(self):
        self.assertEqual(self.start("a file.pmv"), "Power move: a file.pmv")
        self.trial.touch()
        # An agent's tools say nothing about the app, and without a display none has a window.
        self.assertEqual(self.start("--powermove-mcp"), "Power move: --powermove-mcp")
        self.assertEqual(self.start(WAYLAND_DISPLAY="wayland-0", XDG_RUNTIME_DIR=str(self.root)), "Power move:")
        self.assertEqual(self.trial.read_text(), "")
        self.assertEqual(self.start("a file.pmv"), "Power move: a file.pmv")
        self.assertEqual(self.trial.read_text().split(" ")[1], BOOT.read_text())
        self.assertEqual(self.start("a file.pmv"), "next: --put-back a file.pmv")
        self.assertEqual(self.start("--powermove-mcp"), "Power move: --powermove-mcp")
        self.assertEqual(self.start(LANG="C"), "Power move:")

    def test_a_start_that_a_restart_may_have_ended_is_tried_once_more(self):
        cut = "999999999 another-boot\n"
        self.trial.write_text(cut)
        self.assertEqual(self.start(), "Power move:")
        self.assertEqual(len(self.trial.read_text().splitlines()), 2)
        self.assertEqual(self.start(), "next: --put-back")
        self.trial.write_text(cut * 2)
        self.assertEqual(self.start(), "next: --put-back")

    def test_a_display_is_a_socket_that_is_there(self):
        self.trial.touch()
        with socket.socket(socket.AF_UNIX) as screen:
            screen.bind(str(self.root / "wayland-0"))
            self.start(WAYLAND_DISPLAY="wayland-0", XDG_RUNTIME_DIR=str(self.root))
        self.assertEqual(len(self.trial.read_text().splitlines()), 1)

    def test_one_that_is_still_starting_is_left_alone(self):
        sleeper = subprocess.Popen(["bash", "-c", "exec -a powermove-native.bin sleep 30"])
        self.addCleanup(sleeper.wait)
        self.addCleanup(sleeper.kill)
        while b"powermove-native" not in Path(f"/proc/{sleeper.pid}/cmdline").read_bytes():
            pass
        self.trial.write_text(f"{sleeper.pid} {BOOT.read_text()}")
        self.assertEqual(self.start(), "Power move:")

    def test_without_the_version_before_it_just_starts(self):
        self.trial.write_text(f"999999999 {BOOT.read_text()}")
        (self.root.parent / ".Power move-update").rename(self.root.parent / "gone")
        self.assertEqual(self.start(), "Power move:")



@unittest.skipUnless(sys.platform == "linux", "install-desktop is the Linux package's")
class InstallDesktopTests(unittest.TestCase):
    """What `install-desktop` says, and where: a file manager has no terminal
    for it, or one that closes with it."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        temp = Path(temp.name).resolve()
        self.home, self.root, tools = temp / "home", temp / "Power move's", temp / "tools"
        icons = "share/icons/hicolor/scalable"
        for name, place in [
            ("install-desktop", "install-desktop"),
            ("com.zellzoi.powermove.desktop", "share/applications/com.zellzoi.powermove.desktop"),
            ("com.zellzoi.powermove.xml", "share/mime/packages/com.zellzoi.powermove.xml"),
            ("document.svg", f"{icons}/apps/com.zellzoi.powermove.svg"),
            ("document.svg", f"{icons}/mimetypes/application-x-powermove.svg"),
        ]:
            (self.root / place).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(PACKAGING / "linux" / name, self.root / place)
        # A question nobody's system has yet: one command is always left.
        (self.root / "share/polkit-1/actions").mkdir(parents=True)
        (self.root / "share/polkit-1/actions/com.zellzoi.powermove.policy").write_text("new")
        self.home.mkdir()
        tools.mkdir()
        self.shown = temp / "shown"
        self.groups = tools / "id"
        for name, does in {"zenity": f'printf "%s\\n" "$@" >"{self.shown}"', "id": '[ "$1" = -u ] && echo 1000 || echo people'}.items():
            (tools / name).write_text(f"#!/bin/sh\n{does}\n")
            (tools / name).chmod(0o755)
        self.env = {"HOME": str(self.home), "PATH": f"{tools}:{os.environ['PATH']}", "WAYLAND_DISPLAY": "wayland-0"}

    def run_it(self, **more):
        return subprocess.run([self.root / "install-desktop"], env=self.env | more, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=True).stdout

    def test_without_a_terminal_a_window_has_the_command_to_copy(self):
        self.run_it()
        window = self.shown.read_text()
        self.assertIn("--entry\n", window)
        self.assertIn("An administrator of this computer has to run this once", window)
        command = window.split("--entry-text=")[1]
        self.assertRegex(command, r"^sudo install -Dm644 '.*/Power move'\\''s/share/polkit-1/")
        self.assertTrue((self.home / ".local/share/icons/hicolor/scalable/mimetypes/application-x-powermove.svg").exists())

    def test_an_administrator_is_told_to_run_it(self):
        self.groups.write_text('#!/bin/sh\n[ "$1" = -u ] && echo 1000 || echo people sudo\n')
        self.assertIn("\nRun this once in a terminal:\n  sudo install", self.run_it())

    def test_without_a_desktop_it_only_prints(self):
        said = self.run_it(WAYLAND_DISPLAY="")
        self.assertEqual(said.splitlines()[-1], "Powermove is in your applications menu.")
        self.assertFalse(self.shown.exists())

    def test_a_terminal_of_its_own_stays_until_enter(self):
        import pty
        for own in (True, False):
            pid, terminal = pty.fork()
            if not pid:
                start = [str(self.root / "install-desktop")]
                os.execve("/bin/sh", ["sh", "-c", 'exec "$0"' if own else '"$0"; exit', *start], self.env)
            said = b""
            try:
                while not said.endswith(b"close this window."):
                    said += os.read(terminal, 4096)
                os.write(terminal, b"\n")
            except OSError:
                pass # It ended, and the terminal with it.
            self.assertEqual(os.waitpid(pid, 0)[1], 0)
            os.close(terminal)
            self.assertIn(b"Powermove is in your applications menu.", said)
            self.assertEqual(said.endswith(b"close this window."), own)
            self.assertFalse(self.shown.exists())


if __name__ == "__main__":
    unittest.main()
