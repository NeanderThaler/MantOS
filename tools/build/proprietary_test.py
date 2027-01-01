import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent / "proprietary"))
import common
import fetch_proprietary

CACHE = Path(__file__).resolve().parent / "proprietary"


class FirmwareCacheTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.data = b"not firmware"
        files = (("https://invalid.example/test.bin", len(self.data),
                  hashlib.sha256(self.data).hexdigest()),)
        patcher = mock.patch.dict(fetch_proprietary.FILES, {"pi": files})
        patcher.start()
        self.addCleanup(patcher.stop)
        self.target = self.root / fetch_proprietary.DEVICES["pi"] / "test.bin"

    def fetch(self, answer):
        with mock.patch.object(common, "download", return_value=answer) as download:
            self.assertEqual(fetch_proprietary.fetch("pi", self.root), self.target.parent)
        return download.call_count

    def test_a_right_file_is_not_downloaded_again(self):
        self.assertEqual(self.fetch(self.data), 1)
        self.assertEqual(self.fetch(self.data), 0)

    def test_a_wrong_file_is_replaced(self):
        self.fetch(self.data)
        self.target.write_bytes(b"NOT FIRMWARE")
        self.assertEqual(self.fetch(self.data), 1)
        self.assertEqual(self.target.read_bytes(), self.data)

    def test_a_wrong_download_is_not_kept(self):
        with self.assertRaises(ValueError):
            self.fetch(b"an error page")
        self.assertEqual([path.name for path in self.target.parent.iterdir()], [".gitignore"])

    def test_a_worktree_uses_the_cache_of_the_main_checkout(self):
        main, tree = self.root / "main", self.root / "tree"
        (main / ".git/worktrees/tree").mkdir(parents=True)
        tree.mkdir()
        (tree / ".git").write_text("gitdir: ../main/.git/worktrees/tree\n", encoding="utf-8")
        self.assertEqual(fetch_proprietary.cache_root(tree), main / "tools/build/proprietary")

    def test_git_ignores_everything_but_the_script_and_the_descriptions(self):
        def ignored(name):
            result = subprocess.run(["git", "-C", str(CACHE), "check-ignore", "--no-index", "-q", name],
                                    capture_output=True)
            if result.returncode not in (0, 1):
                self.skipTest("not a Git checkout")
            return result.returncode == 0

        for device in fetch_proprietary.DEVICES.values():
            for name in ("a.bin", "a.zip", "a.part", "nvram_net.txt_4354_a1", "new-name",
                         "tmp123/firmware.bin", "extracted/README.md", ".gitignore"):
                self.assertTrue(ignored(f"{device}/{name}"), f"{device}/{name}")
            self.assertFalse(ignored(f"{device}/README.md"))
        for name in ("a.bin", "new-device/a", "new-device/README.md", "other.py"):
            self.assertTrue(ignored(name), name)
        for name in ("fetch_proprietary.py", "README.md", ".gitignore"):
            self.assertFalse(ignored(name), name)


if __name__ == "__main__":
    unittest.main()
