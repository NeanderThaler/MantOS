import importlib.util
import io
import sys
import types
import unittest
from pathlib import Path
from unittest import mock

CHECK_ARM = Path(__file__).resolve().with_name("check_arm.py")
CRATE_NAMES = (
    "lexopt_memchr",
    "serde_json_example",
    "scoped_io",
    "regex_example",
    "pico_args_example",
)
CRATE_CALLS = [
    ("expect", "cat < /usb/lexopt_memchr > /tmp/lexopt_memchr", ""),
    ("expect", "/tmp/lexopt_memchr l hello", "lexopt l 2\r\n"),
    ("expect", "rm /tmp/lexopt_memchr", ""),
    ("expect", "cat < /usb/serde_json_example > /tmp/serde_json_example", ""),
    ("expect", "/tmp/serde_json_example /usb/std-crate-input.json", "serde_json MantOS 3\r\n"),
    ("expect", "rm /tmp/serde_json_example", ""),
    ("expect", "cat < /usb/scoped_io > /tmp/scoped_io", ""),
    ("expect", "/tmp/scoped_io /usb/std-crate-input.json 192.168.178.27:18081", "live I/O ok\r\nscoped I/O ok 3\r\n"),
    ("expect", "rm /tmp/scoped_io", ""),
    ("expect", "cat < /usb/regex_example > /tmp/regex_example", ""),
    ("expect", "/tmp/regex_example", "regex true\r\n"),
    ("expect", "rm /tmp/regex_example", ""),
    ("expect", "cat < /usb/pico_args_example > /tmp/pico_args_example", ""),
    ("expect", "/tmp/pico_args_example --name MantOS", "pico-args MantOS\r\n"),
    ("command", "/tmp/pico_args_example"),
    ("expect", "rm /tmp/pico_args_example", ""),
]


class FakeUser:
    def __init__(self, calls):
        self.calls = calls
        self.fail_on = None
        self.error = None
        self.panic_outputs = {
            "/tmp/stdhello-panic": "stdhello panic\r\nProgram ended with status 101\r\n",
            "/tmp/pico_args_example": (
                "thread 'main' panicked at src/bin/pico_args_example.rs:3:62:\r\n"
                "Program ended with status 1\r\n"
            ),
        }

    def expect(self, text, answer):
        self.calls.append(("expect", text, answer))
        if text == self.fail_on:
            raise self.error

    def command(self, text):
        self.calls.append(("command", text))
        if text == self.fail_on:
            raise self.error
        return {
            "/tmp/stdtest time-test": "time sleep-ok wall-ok",
            "/tmp/stdtest process-test": "process ok",
            "/tmp/stdtest upstream-test": self.upstream_output,
            "/tmp/stdtest catch-unwind-test": "catch unwind ok",
            "/tmp/stdtest thread-panic-join-test": "thread panic join ok",
            "/tmp/stdtest uncaught-thread-panic-test": "uncaught thread panic survived",
            **self.panic_outputs,
        }.get(text, "")


class Harness:
    def __init__(self):
        self.calls = []
        self.commands = []
        self.checked = []
        self.system_calls = []
        self.stick_user_calls = []
        self.usb_calls = []
        self.process_calls = []
        self.user = FakeUser(self.calls)
        self.thread_alive = False
        self.join_timeouts = []

    def stick_user(self, directory, session):
        self.stick_user_calls.append((directory, session))
        self.user.thread = types.SimpleNamespace(
            start=self.start_session(session),
            join=self.join,
            is_alive=lambda: self.thread_alive,
        )
        return self.user

    def start_session(self, session):
        def start():
            try:
                session(self.user)
            except Exception as error:
                self.user.error = error

        return start

    def join(self, timeout):
        self.join_timeouts.append(timeout)

    def system(self, *args, **kwargs):
        self.system_calls.append((args, kwargs))
        return types.SimpleNamespace(
            process=types.SimpleNamespace(
                kill=lambda: self.process_calls.append("kill"),
                wait=lambda: self.process_calls.append("wait"),
            )
        )

    def make_usb_fat32(self, path):
        self.usb_calls.append(path)


def load_checker(harness):
    native = types.ModuleType("check_native_log")
    native.device_tree = lambda: None
    system = types.ModuleType("check_system")
    system.PASSWORD = b""
    system.NEIGHBOR = bytes([192, 168, 178, 27])
    system.StickUser = harness.stick_user
    system.System = harness.system
    system.make_usb_fat32 = harness.make_usb_fat32
    spec = importlib.util.spec_from_file_location("check_arm_under_test", CHECK_ARM)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(sys.modules, {
        "check_native_log": native,
        "check_system": system,
    }), mock.patch.object(sys, "path", list(sys.path)):
        spec.loader.exec_module(module)
    return module


class CheckArmTest(unittest.TestCase):
    def setUp(self):
        self.harness = Harness()
        self.checker = load_checker(self.harness)
        self.network = self.checker.check_arm_network
        self.checker.check_arm_network = mock.Mock()
        names = [name for group in self.checker.upstream.CASES.values() for name in group]
        self.harness.user.upstream_output = "".join(
            f"upstream ok {name}\r\n" for name in names
        ) + "upstream complete\r\n"

    def run_checker(self, crate_dir=None, missing=None):
        self.harness.calls.clear()
        self.harness.commands.clear()
        self.harness.checked.clear()
        self.harness.system_calls.clear()
        self.harness.stick_user_calls.clear()
        self.harness.usb_calls.clear()
        self.harness.process_calls.clear()
        self.harness.join_timeouts.clear()
        argv = [
            "check_arm.py", "--image", "image", "--program", "program",
            "--panic-program", "panic", "--test-program", "test",
            "--run-dir", "/mock/run",
        ]
        if crate_dir is not None:
            argv += ["--crate-dir", str(crate_dir)]

        def record(command, **kwargs):
            self.harness.commands.append(command)

        def is_file(path):
            self.harness.checked.append(path)
            return path.name != missing

        with mock.patch.object(sys, "argv", argv), \
                mock.patch.object(self.checker.subprocess, "run", side_effect=record), \
                mock.patch.object(Path, "mkdir", return_value=None), \
                mock.patch.object(Path, "write_bytes", return_value=0), \
                mock.patch.object(Path, "write_text", return_value=0), \
                mock.patch.object(Path, "is_file", new=is_file):
            self.checker.main()

    def crate_copies(self):
        return [
            command for command in self.harness.commands
            if command[0] == "mcopy"
            and command[-1].rsplit("/", 1)[-1] in CRATE_NAMES
        ]

    def crate_calls(self):
        return [
            call for call in self.harness.calls
            if any(name in call[1] for name in CRATE_NAMES)
        ]

    def test_omitted_crate_dir_performs_no_crate_operations(self):
        self.run_checker()
        self.assertEqual(self.harness.checked, [])
        self.assertEqual(self.crate_copies(), [])
        self.assertEqual(self.crate_calls(), [])

    def test_supplied_crate_dir_validates_copies_runs_and_cleans_up(self):
        crate_dir = Path("crate-dir")
        self.run_checker(crate_dir)
        self.assertEqual(
            self.harness.checked,
            [crate_dir / name for name in CRATE_NAMES],
        )
        self.assertEqual(
            [command[-1].rsplit("/", 1)[-1] for command in self.crate_copies()],
            list(CRATE_NAMES),
        )
        self.assertEqual(self.crate_calls(), CRATE_CALLS)
        self.checker.check_arm_network.assert_called_once_with(self.harness.user, self.checker.check_system)

    def test_dns_success_without_requests_fails_and_detaches_handler(self):
        self.checker.check_arm_network = self.network
        with self.assertRaisesRegex(AssertionError, "missing DNS queries"):
            self.run_checker()
        self.assertIsNone(self.harness.user.udp_handler)
        self.assertEqual(self.harness.process_calls, ["kill", "wait"])

    def test_upstream_completion_without_all_cases_fails(self):
        self.harness.user.upstream_output = "upstream complete\r\n"
        with self.assertRaisesRegex(AssertionError, "incomplete Rust std test run"):
            self.run_checker()
        self.assertEqual(self.harness.process_calls, ["kill", "wait"])

    def test_fault_after_upstream_completion_fails(self):
        self.harness.user.upstream_output += "Program stopped by a fault\r\n"
        with self.assertRaisesRegex(AssertionError, "incomplete Rust std test run"):
            self.run_checker()

    def test_panic_checks_reject_wrong_status_and_fault(self):
        for command, diagnostic, status, crate_dir, wrong_status in (
            ("/tmp/stdhello-panic", "stdhello panic", 101, None, 1),
            ("/tmp/pico_args_example", "panicked at", 1, Path("crate-dir"), 101),
        ):
            for ending in (
                f"Program ended with status {wrong_status}",
                "Program stopped by a fault",
            ):
                with self.subTest(command=command, ending=ending):
                    self.harness.user.error = None
                    output = f"{diagnostic}\r\n{ending}\r\n"
                    with mock.patch.dict(self.harness.user.panic_outputs, {command: output}), \
                            self.assertRaisesRegex(AssertionError, f"exit status {status}:"):
                        self.run_checker(crate_dir)
                    self.assertEqual(self.harness.process_calls, ["kill", "wait"])

    def test_missing_crate_artifact_fails_before_usb_or_system_operations(self):
        crate_dir = Path("crate-dir")
        with mock.patch("sys.stderr", new_callable=io.StringIO):
            with self.assertRaises(SystemExit) as raised:
                self.run_checker(crate_dir, missing="lexopt_memchr")
        self.assertEqual(raised.exception.code, 2)
        self.assertEqual(self.harness.checked, [crate_dir / "lexopt_memchr"])
        self.assertEqual(self.harness.commands, [])
        self.assertEqual(self.harness.usb_calls, [])
        self.assertEqual(self.harness.stick_user_calls, [])
        self.assertEqual(self.harness.system_calls, [])

    def test_session_error_still_kills_and_waits_for_qemu(self):
        self.harness.user.fail_on = "/tmp/stdhello alpha beta alpha"
        self.harness.user.error = RuntimeError("session failed")
        with self.assertRaisesRegex(AssertionError, "session failed"):
            self.run_checker()
        self.assertEqual(self.harness.process_calls, ["kill", "wait"])

    def test_join_timeout_still_kills_and_waits_for_qemu(self):
        with mock.patch.object(self.harness, "thread_alive", True):
            with self.assertRaisesRegex(AssertionError, "ARM session did not end"):
                self.run_checker()
        self.assertEqual(self.harness.join_timeouts, [300])
        self.assertEqual(self.harness.process_calls, ["kill", "wait"])


if __name__ == "__main__":
    unittest.main()
