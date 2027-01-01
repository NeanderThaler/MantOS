import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rustc_qemu import (
    check_cargo_queries, check_float_thread_output, check_offline_cargo_output, check_output,
    check_std_output,
)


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


class StdCheck(unittest.TestCase):
    def test_accepts_only_the_expected_clean_std_run(self):
        check_std_output(b"native std ok\r\nmsh> ")
        for output in (
            b"std program failed\r\nmsh> ",
            b"native std ok\r\nProgram ended with status 1\r\nmsh> ",
            b"native std ok\r\nProgram stopped by a fault\r\nmsh> ",
            b"native std ok\r\nProgram was killed\r\nmsh> ",
            b"native std ok extra\r\nmsh> ",
        ):
            with self.subTest(output=output), self.assertRaises(RuntimeError):
                check_std_output(output)


class FloatThreadCheck(unittest.TestCase):
    def test_accepts_only_clean_thread_state_success(self):
        check_float_thread_output(b"float thread ok\r\nmsh> ")
        for output in (
            b"float thread ok\r\nProgram ended with status 1\r\n",
            b"float thread ok\r\nProgram stopped by a fault\r\n",
            b"float thread ok extra\r\n",
            b"float thread failed\r\n",
        ):
            with self.subTest(output=output), self.assertRaises(RuntimeError):
                check_float_thread_output(output)


class OfflineCargoCheck(unittest.TestCase):
    def test_accepts_greeting_without_errors(self):
        check_offline_cargo_output(b"Hello, MantOS!\r\nmsh> ")
        for output in (b"cargo: registry dependencies are disabled\r\n",
                       b"Hello, MantOS!\r\nerror: failed\r\n",
                       b"Hello, MantOS!\r\nProgram ended with status 1\r\n",
                       b"Hello, MantOS!\r\nProgram stopped by a fault\r\n",
                       b"Hello, MantOS!\r\nProgram was killed\r\n",
                       b"Hello, somebody else!\r\n"):
            with self.subTest(output=output), self.assertRaises(RuntimeError):
                check_offline_cargo_output(output)


if __name__ == "__main__":
    unittest.main()
