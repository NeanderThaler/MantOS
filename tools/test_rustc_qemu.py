import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rustc_qemu import check_cargo_queries, check_output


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


class CargoQueryCheck(unittest.TestCase):
    def test_accepts_only_a_successful_probe(self):
        check_cargo_queries(b"compiler queries ok\r\nmsh> ")
        for output in (
            b"compiler queries failed\r\nmsh> ",
            b"compiler queries ok\r\nProgram ended with status 1\r\nmsh> ",
        ):
            with self.subTest(output=output), self.assertRaises(RuntimeError):
                check_cargo_queries(output)


if __name__ == "__main__":
    unittest.main()
