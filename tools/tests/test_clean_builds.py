"""python3 -m unittest discover -s tools/tests"""
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest

TOOL = Path(__file__).resolve().parents[1] / "clean-builds"
TAG = "Signature: 8a477f597d28d172789f06886806bc55\n"


class CleanBuilds(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo = Path(temp.name).resolve() / "repo"
        subprocess.run(["git", "init", "-q", self.repo], check=True)

    def target(self, place, days, tag=TAG):
        path = self.repo / place
        (path / "debug/deps").mkdir(parents=True)
        (path / "debug/deps/lib.rlib").write_bytes(b"x" * 4096)
        if tag:
            (path / "CACHEDIR.TAG").write_text(tag)
        then = time.time() - days * 86400
        for item in [*path.rglob("*"), path]:
            os.utime(item, (then, then))
        return path

    def run_tool(self, *args):
        return subprocess.run([TOOL, "--repo", self.repo, *args], check=True, capture_output=True, text=True).stdout

    def test_reports_without_deleting(self):
        path = self.target("engine/target", 9)
        self.assertIn("would remove", self.run_tool())
        self.assertTrue(path.exists())

    def test_deletes_only_idle_cargo_folders(self):
        idle, recent = self.target("engine/target", 9), self.target("apps/native/target", 1)
        unmarked = self.target("target", 9, tag=None)
        self.run_tool("--delete")
        self.assertFalse(idle.exists())
        self.assertTrue(recent.exists())
        self.assertTrue(unmarked.exists())

    def test_keeps_a_folder_a_program_has_open(self):
        path = self.target("engine/target", 9)
        with open(path / "debug/deps/lib.rlib", "rb"):
            self.assertIn("in use, kept", self.run_tool("--delete"))
        self.assertTrue(path.exists())

    def test_never_follows_a_link(self):
        real = self.target("elsewhere", 9)
        (self.repo / "engine").mkdir()
        (self.repo / "engine/target").symlink_to(real)
        self.run_tool("--delete")
        self.assertTrue((real / "CACHEDIR.TAG").exists())


if __name__ == "__main__":
    unittest.main()
