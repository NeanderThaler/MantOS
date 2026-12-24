import re
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[3]
SDK = ROOT / "programs" / "sdk"


def constant(path, name, condition=""):
    text = path.read_text(encoding="utf-8")
    if condition:
        condition = re.escape(f"#[cfg({condition})]") + r"\s*"
    text = re.search(condition + r"pub const " + name + r"[^=]*=\s*([^;]+);", text).group(1)
    return int(text.replace("_", ""), 0)


def script_start(path):
    text = path.read_text(encoding="utf-8")
    return int(re.search(r"\. = (0x[0-9a-fA-F_]+);", text).group(1).replace("_", ""), 16)


class LargeLinkerScriptTests(unittest.TestCase):
    def test_large_image_starts_match_the_kernel(self):
        pc = ROOT / "kernel" / "x64" / "src" / "process" / "range.rs"
        arm = ROOT / "kernel" / "arm" / "rust" / "src" / "memory.rs"
        cases = (
            ("linker_large.ld", constant(pc, "LARGE_IMAGE_START")),
            ("linker_arm_large.ld", constant(arm, "LARGE_IMAGE_START", 'not(feature = "tab")')),
            ("linker_arm_tablet_large.ld", constant(arm, "LARGE_IMAGE_START", 'feature = "tab"')),
        )
        for script, expected in cases:
            with self.subTest(script=script):
                self.assertEqual(script_start(SDK / script), expected)


if __name__ == "__main__":
    unittest.main()
