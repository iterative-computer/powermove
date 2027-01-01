"""The package keeps the original notices, including those for fallback libraries."""
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

PACKAGING = Path(__file__).resolve().parents[1]
notices = runpy.run_path(str(PACKAGING / "linux/notices.py"))


class Notices(unittest.TestCase):
    def test_speech_bundle_requires_the_mac_version_both_backends_and_licences(self):
        bundle = runpy.run_path(str(PACKAGING / "linux/package.py"))["speech_runtime"]
        with tempfile.TemporaryDirectory() as temp:
            runtime = Path(temp)
            root = runtime / "package"
            (runtime / "licenses").mkdir()
            names = ["libtranscribe.so", "libggml.so", "libggml-base.so",
                     "libggml-cpu-x64.so", "libggml-cpu-haswell.so", "libggml-vulkan.so"]
            for name in names:
                (runtime / name).touch()
            licences = ["LICENSE", "LICENSE.ggml", "LICENSE.silero_vad", "LICENSE.miniz"]
            for name in licences:
                (runtime / "licenses" / name).write_text(name)
            contract = runtime / "contract.json"
            contract.write_text(json.dumps(dict(version="0.6.0", backends=["cpu", "vulkan"])))
            files = bundle(root, runtime)
            self.assertCountEqual(files, [root / "lib/transcribe" / name for name in names])
            for name in licences:
                self.assertEqual((root / "share/doc/powermove/transcribe" / name).read_text(), name)
            (runtime / "licenses/LICENSE.miniz").unlink()
            with self.assertRaises(FileNotFoundError):
                bundle(root, runtime)
            contract.write_text(json.dumps(dict(version="0.5.0", backends=["cpu", "vulkan"])))
            with self.assertRaisesRegex(SystemExit, "version"):
                bundle(root, runtime)

    def test_identical_licences_keep_both_credits(self):
        collect = notices["collect"]
        rows = [("Z 1", ["terms", "extra"]), ("A 2", ["terms"])]
        self.assertEqual(list(collect(rows)), ["A 2\nZ 1\n\nterms", "Z 1\n\nextra"])
        with self.assertRaisesRegex(ValueError, "Missing licence for B"):
            list(collect([("B", [])]))

    def test_credits_are_the_about_panel_resources(self):
        mac = runpy.run_path(str(PACKAGING / "package.py"))
        self.assertIn("Credits.rtf", mac["CREDITS"])
        for name, source in mac["CREDITS"].items():
            self.assertEqual(mac["RESOURCES"][name], source)
            self.assertTrue((PACKAGING.parent / source).is_file())

    def test_notice_only_lists_shipped_sources(self):
        notice = runpy.run_path(str(notices["ENGINE"] / "third_party/ffmpeg/notice.py"))["notice"]
        ffmpeg = dict(name="ffmpeg", role="shipped", version="9", url="source", sha256="abc", license="LGPL")
        rows = [ffmpeg, dict(name="tool", role="build")]
        self.assertIn("engine/third_party/ffmpeg", notice(rows))
        linux = notice(rows, build="tools/linux/libs.sh", licenses="media/")
        self.assertIn("engine/tools/linux/libs.sh", linux)
        self.assertIn("media/", linux)
        self.assertNotIn("  tool ", linux)

    def test_missing_or_differently_licensed_media_fails_packaging(self):
        media = notices["media"]
        with tempfile.TemporaryDirectory() as temp, patch("ctypes.CDLL") as library:
            library.return_value.avutil_license.return_value = b"GPL version 3 or later"
            library.return_value.av_version_info.return_value = b"9"
            with self.assertRaisesRegex(ValueError, "GPL version 3"):
                list(media(Path(temp), Path(temp)))
