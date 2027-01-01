import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_unwind


class BuildUnwindTests(unittest.TestCase):
    def test_x86_64_uses_sse2_not_soft_float(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "usr/include/c++/15").mkdir(parents=True)
            with mock.patch("shutil.which", side_effect=lambda name: f"/usr/bin/{name}"):
                cxx, cc, _ = build_unwind.compilers("x86_64-unknown-mantos", root)
        self.assertEqual(cxx[:3], ["/usr/bin/g++", "-m64", "-msse2"])
        self.assertEqual(cc[:3], ["/usr/bin/gcc", "-m64", "-msse2"])
        self.assertNotIn("-msoft-float", cxx)
        self.assertNotIn("-msoft-float", cc)


if __name__ == "__main__":
    unittest.main()
