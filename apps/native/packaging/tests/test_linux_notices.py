"""The package keeps the original notices, including those for fallback libraries."""
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

PACKAGING = Path(__file__).resolve().parents[1]
notices = runpy.run_path(str(PACKAGING / "linux/notices.py"))


class Notices(unittest.TestCase):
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
