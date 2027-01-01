import tempfile
import unittest
from pathlib import Path

from tools.qemu.pc_stack_report import large_frames, parse_report, read_report


class StackReport(unittest.TestCase):
    def test_strict_limit_dynamic_frames_and_symbols(self):
        report = """\
kernel/x64/src/main.rs:10:kernel_main\t4096\tstatic
kernel/x64/src/shell.rs:20:large_frame\t4097\tstatic
kernel/x64/src/shell.rs:30:dynamic_frame\t8192\tdynamic
kernel/x64/src/shell.rs:40:small_frame\t0\tstatic
kernel/x64/src/net/mod.rs:50:_RNvCs1234_7mantos643net3mod12receive_frame\t5000\tstatic
"""
        self.assertEqual(large_frames(parse_report(report)), [
            ("_RNvCs1234_7mantos643net3mod12receive_frame", 5000),
            ("large_frame", 4097),
        ])

    def test_rejects_malformed_or_unknown_usage(self):
        for report, message in (
            ("missing fields\n", "invalid stack usage line"),
            ("main.rs:1:function\tnot-a-number\tstatic\n", "invalid stack usage line"),
            ("main.rs:1:function\t5000\tunknown\n", "unknown stack usage type"),
            ("main.rs:1:function\t5000\tstatic\n", "expected multiple"),
        ):
            with self.subTest(report=report), self.assertRaisesRegex(ValueError, message):
                parse_report(report)

    def test_missing_and_empty_reports_fail_clearly(self):
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "missing.su"
            with self.assertRaisesRegex(RuntimeError, "missing LLVM stack usage report"):
                read_report(missing)
            empty = Path(directory) / "empty.su"
            empty.write_text("\n", encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "empty LLVM stack usage report"):
                read_report(empty)


if __name__ == "__main__":
    unittest.main()
