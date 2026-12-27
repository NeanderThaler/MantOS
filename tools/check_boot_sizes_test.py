import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
CHECK = ROOT / "tools" / "check_boot_sizes.py"


class BootSizes(unittest.TestCase):
    def check(self, name, size):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / name
            path.write_bytes(bytes(size))
            return subprocess.run(
                [sys.executable, str(CHECK), str(path)],
                capture_output=True, text=True)

    def test_pre_kernel_accepts_the_full_growing_window(self):
        result = self.check("kernel.bin", 0x60000 - 0xB200)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_pre_kernel_rejects_video_buffer_overlap(self):
        result = self.check("kernel.bin", 0x60000 - 0xB200 + 1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("BIOS video buffer", result.stderr)

    def test_kernels_sys_uses_the_same_limit_as_the_raw_image(self):
        result = self.check("kernel.sys", 0x55000)
        self.assertEqual(result.returncode, 0, result.stderr)
        result = self.check("kernel.sys", 0x55001)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stage 2 load area", result.stderr)

    def test_protected_mode_stub_stays_within_one_sector(self):
        result = self.check("bootkernel.bin", 513)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("one sector", result.stderr)


if __name__ == "__main__":
    unittest.main()
