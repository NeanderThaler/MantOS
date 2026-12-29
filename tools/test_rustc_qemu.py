import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rustc_qemu import check_output


class VersionCheck(unittest.TestCase):
    def test_probe_does_not_count_as_a_compiler(self):
        output = b"/bin/probe --version\r\ncompiler startup probe ok\r\nmsh> "
        check_output(output, "probe")
        with self.assertRaises(RuntimeError):
            check_output(output, "rustc")

    def test_version_followed_by_failure_is_rejected(self):
        output = b"/bin/rustc --version\nrustc 1.102.0-nightly\n"
        check_output(output + b"msh> ", "rustc")
        with self.assertRaises(RuntimeError):
            check_output(output + b"Program ended with status 101\nmsh> ", "rustc")
