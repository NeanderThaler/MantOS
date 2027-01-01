"""Tests of .github/skills/mantos-checks: how check.sh counts a failed emulator check,
and its lock. The logs are excerpts of real ones."""

import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

SKILL = Path(__file__).resolve().parents[1] / ".github/skills/mantos-checks"
spec = importlib.util.spec_from_file_location("classify", SKILL / "classify.py")
classify = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(classify)

USB_TIMEOUT = "FAIL  msh keeps files on a USB stick: AssertionError: TimeoutError: timed out"
STUCK = "FAIL  status shows programs and the network until the time is over: AssertionError: stuck at 0:00:57"
WATCHDOG = "FAIL  QEMU: no USB device: AssertionError: the watchdog is refreshed forever"


def scenarios(*failures, passed=None, total=11):
    passed = total - len(failures) if passed is None else passed
    return "\n".join((
        "warning: function `root_route` is never used",
        "ok    HDMI shows the header and web server",
        *failures,
        "      restart result=passed, watchdog reset observed",
        "ok    a display that stops working ends the run",
        f"{passed}/{total} emulated scenarios passed; not hardware evidence",
        "make: *** [Makefile:225: arm-system-check] Error 1", ""))


BOOT = """qemu-system-x86_64: terminating on signal 15 from pid 65596 (python3)
PASS current: boot: current current
K>
Traceback (most recent call last):
  File "tools/qemu/pc_boot_qemu_test.py", line 271, in wait_for_serial
    raise TimeoutError(f"timeout waiting for {description}")
TimeoutError: timeout waiting for the large boot
"""
REGRESSION = """qemu-system-x86_64: terminating on signal 15 from pid 30494 (python3)
FAIL: timeout waiting for the prompt after the restart command
PASS: a faulting process ends without stopping its parent or the kernel
msh> echo timed out
TimeoutError: timeout waiting for nothing, says a guest program
"""


class Classify(unittest.TestCase):
    def only_timeouts(self, kind, log, status=None, serial=()):
        status = (2 if kind == "scenarios" else 1) if status is None else status
        return classify.classify(kind, status, log, serial)

    def test_timeouts_of_scenarios(self):
        for failure in (USB_TIMEOUT, STUCK,
                        "FAIL  x: TimeoutError: timed out",
                        "FAIL  x: AssertionError: TimeoutError: timed out at 0:00:12",
                        "FAIL  x: AssertionError: stuck after 3 seconds",
                        "FAIL  QEMU: x: AssertionError: no result: the image is stuck"):
            self.assertTrue(self.only_timeouts("scenarios", scenarios(failure)), failure)
        self.assertIn("stuck at 0:00:57", self.only_timeouts("scenarios", scenarios(STUCK, USB_TIMEOUT)))

    def test_one_other_failure_among_timeouts_fails(self):
        for failure in (WATCHDOG,
                        "FAIL  x: AssertionError: ['msh>'] instead of ['msh> hello']",
                        "FAIL  x: AssertionError: the failure was not noticed",
                        "FAIL  x: AssertionError: QEMU exited",
                        "FAIL  x: AssertionError: AssertionError: said TimeoutError: timed out",
                        "FAIL  x: AssertionError: connected in 3 of 40 pictures"):
            self.assertIsNone(self.only_timeouts("scenarios", scenarios(failure)), failure)
            self.assertIsNone(self.only_timeouts("scenarios", scenarios(USB_TIMEOUT, failure)), failure)

    def test_scenarios_which_do_not_add_up_fail(self):
        good = scenarios(USB_TIMEOUT)
        for log in (scenarios(USB_TIMEOUT, passed=9),
                    good.replace("emulated scenarios passed", "nothing"),
                    good + "Traceback (most recent call last):\n",
                    good + "Kernel panic\n",
                    good + "qemu-system-arm: usb_packet_is_inflight\n",
                    good.replace("ok    HDMI", "make: *** Hangup\nTraceback (most recent call last):"),
                    "error[E0425]: cannot find value\nmake: *** [Makefile:225: x] Error 1\n",
                    ""):
            self.assertIsNone(self.only_timeouts("scenarios", log), log)
        self.assertIsNone(self.only_timeouts("scenarios", good, status=137))

    def test_the_boot_of_the_pc(self):
        self.assertEqual(self.only_timeouts("traceback", BOOT),
                         "TimeoutError: timeout waiting for the large boot")
        self.assertTrue(self.only_timeouts(
            "traceback", BOOT.replace("TimeoutError: timeout", "RuntimeError: timeout")))
        for log in (BOOT.replace("TimeoutError: timeout waiting for the large boot",
                                 "RuntimeError: QEMU exited before the large boot"),
                    BOOT.replace("TimeoutError: timeout waiting for the large boot",
                                 "TimeoutError: damaged-chain: missing VGA error: b''"),
                    BOOT + "\nDuring handling of the above exception, another exception occurred:\n" + BOOT,
                    BOOT.replace("K>", "Kernel panicked at src/main.rs:1:1:"),
                    BOOT.replace("PASS current", "FAIL current")):
            self.assertIsNone(self.only_timeouts("traceback", log), log)

    def test_a_crash_in_a_saved_serial_log_fails(self):
        for text in ("Kernel stopped: page fault", "Kernel panicked at x", "boot: kernel fault before"):
            self.assertIsNone(self.only_timeouts("traceback", BOOT, serial=[text]), text)

    def test_the_regression_of_the_pc(self):
        self.assertTrue(self.only_timeouts("regression", REGRESSION))
        self.assertEqual(self.only_timeouts("regression", "FAIL: timed out\n"), "timed out")
        for failure in ("FAIL: clock mismatch: guest=30.028s host=38.074s ticks=30.030s",
                        "FAIL: read before b'msh> ' stopped with b'worker clock 30\\r\\n'",
                        "FAIL: web server PID 1: request 1 got 'TimeoutError'",
                        "FAIL: QEMU exited with 1 before the first prompt",
                        "FAIL: fault isolation failed:"):
            self.assertIsNone(self.only_timeouts("regression", failure + "\nPASS: timed out\n"), failure)
        self.assertIsNone(self.only_timeouts("regression", REGRESSION + "FAIL: worker threads 8\n"))
        self.assertIsNone(self.only_timeouts("regression", "msh> timed out\n"))
        self.assertIsNone(self.only_timeouts("regression", REGRESSION + "Kernel stopped: page fault\n"))


@unittest.skipUnless(os.name == "posix" and shutil.which("flock"), "needs bash and flock")
class Shell(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)

    def environment(self, ci=False):
        environment = dict(os.environ, C=str(self.directory / "tree"),
                           MANTOS_LOCK_DIR=str(self.directory))
        environment.pop("GITHUB_ACTIONS", None)
        if ci:
            environment["GITHUB_ACTIONS"] = "true"
        return environment

    def script(self, text):
        return ["bash", "-c", f'source "{SKILL}/results.sh"\n{text}']

    def shell(self, text, ci=False):
        return subprocess.run(self.script(text), env=self.environment(ci), capture_output=True,
                              text=True, timeout=60)

    def check(self, *attempts, ci=False, kind="regression"):
        """An emulator check which prints and ends as `attempts` say, one after another."""
        for number, (message, status) in enumerate(attempts):
            (self.directory / f"attempt{number}").write_text(f"{message}\nexit {status}\n")
        fake = self.directory / "fake.sh"
        fake.write_text(
            'at=$(cat "$1/count" 2>/dev/null || echo 0); echo $((at + 1)) > "$1/count"\n'
            'head -n -1 "$1/attempt$at"; $(tail -n 1 "$1/attempt$at")\n')
        result = self.shell(
            f'emulated {kind} "{self.directory}/saved" "PC in QEMU" bash "{fake}" "{self.directory}"\n'
            "finish", ci)
        count = self.directory / "count"
        self.runs = int(count.read_text())
        count.unlink()
        return result

    TIMEOUT = ("FAIL: timed out", 1)
    WRONG = ("FAIL: clock mismatch", 1)
    OK = ("PASS: all", 0)

    def test_a_passing_check(self):
        result = self.check(self.OK)
        self.assertEqual((result.returncode, result.stdout.splitlines()[-1], self.runs), (0, "ALL OK", 1))

    def test_a_timeout_twice_warns(self):
        result = self.check(self.TIMEOUT, self.TIMEOUT)
        self.assertEqual((result.returncode, self.runs), (0, 2))
        self.assertNotIn("ALL OK", result.stdout)
        self.assertIn("WARN  PC in QEMU: timed out", result.stdout.splitlines()[-2])
        self.assertIn("the CI decides", result.stdout.splitlines()[-1])
        for name in ("tree.PC_in_QEMU.log", "tree.PC_in_QEMU.first.log"):
            self.assertEqual((self.directory / name).read_text(), "FAIL: timed out\n")

    def test_a_timeout_and_then_success(self):
        result = self.check(self.TIMEOUT, self.OK)
        self.assertEqual((result.returncode, result.stdout.splitlines()[-1], self.runs), (0, "ALL OK", 2))
        self.assertIn("at the second attempt", result.stdout)

    def test_a_timeout_and_then_a_wrong_result_fails(self):
        result = self.check(self.TIMEOUT, self.WRONG)
        self.assertEqual((result.returncode, self.runs), (1, 2))
        self.assertIn("FAIL  PC in QEMU", result.stdout)
        self.assertEqual((self.directory / "tree.failed.log").read_text(), "FAIL: clock mismatch\n")

    def test_a_wrong_result_is_not_repeated(self):
        result = self.check(self.WRONG)
        self.assertEqual((result.returncode, self.runs), (1, 1))
        self.assertIn("SOME CHECKS FAILED", result.stdout.splitlines()[-1])

    def test_the_ci_neither_repeats_nor_warns(self):
        result = self.check(self.TIMEOUT, ci=True)
        self.assertEqual((result.returncode, self.runs), (1, 1))
        self.assertNotIn("WARN", result.stdout)

    def test_other_checks_neither_repeat_nor_warn(self):
        result = self.shell("run build bash -c 'echo FAIL: timed out; exit 1'\nfinish")
        self.assertEqual(result.returncode, 1)
        self.assertNotIn("repeating", result.stdout)

    def test_a_failure_after_a_warning_fails(self):
        fake = "bash -c 'echo FAIL: timed out; exit 1'"
        result = self.shell(
            f'emulated regression "{self.directory}/saved" first {fake}\nrun second false\nfinish')
        self.assertEqual(result.returncode, 1)
        self.assertIn("WARN  first", result.stdout)
        self.assertIn("SOME CHECKS FAILED", result.stdout.splitlines()[-1])

    def start(self, text):
        process = subprocess.Popen(self.script(text), env=self.environment(), text=True,
                                   stdout=subprocess.PIPE, start_new_session=True)
        self.addCleanup(process.stdout.close)
        self.addCleanup(process.wait)
        self.addCleanup(self.stop, process)
        return process

    def stop(self, process):
        if process.poll() is None:
            os.killpg(process.pid, 9)

    def hold(self, text):
        """A script which takes a lock, says so and keeps it until its file is there."""
        release = self.directory / f"release{time.monotonic_ns()}"
        process = self.start(f'{text}\necho held\nwhile [ ! -e "{release}" ]; do sleep 0.05; done')
        return process, release

    def read_until(self, process, line):
        seen = []
        while (text := process.stdout.readline().strip()) != line:
            self.assertTrue(text, f"ended after {seen}")
            seen.append(text)
        return seen

    def old(self):
        """The lock of older copies of check.sh: any one of three."""
        return ('take() { for lock in heavy-3 heavy-2 heavy; do exec 8> "$MANTOS_LOCK_DIR/mantos-$lock.lock"'
                ' && flock -n 8 && return; done; return 1; }\n'
                'take || { echo waiting; until take; do sleep 0.05; done; }')

    def test_two_runs_take_turns(self):
        first, release = self.hold("take_place")
        self.read_until(first, "held")
        second = self.start("take_place; echo held")
        self.assertIn("waiting", second.stdout.readline())
        time.sleep(0.3)
        self.assertIsNone(second.poll())
        release.touch()
        self.assertEqual(second.communicate(timeout=30)[0], "held\n")

    def test_a_new_run_waits_for_every_old_one(self):
        holders = [self.hold(self.old()) for _ in range(3)]
        for process, _ in holders:
            self.read_until(process, "held")
        new = self.start("take_place; echo held")
        self.assertIn("waiting", new.stdout.readline())
        for _, release in holders[:2]:
            release.touch()
        time.sleep(0.5)
        self.assertIsNone(new.poll())
        holders[2][1].touch()
        self.assertEqual(new.communicate(timeout=30)[0], "held\n")

    def test_an_old_run_waits_for_a_new_one(self):
        new, release = self.hold("take_place")
        self.read_until(new, "held")
        old, done = self.hold(self.old())
        self.assertEqual(old.stdout.readline(), "waiting\n")
        release.touch()
        self.read_until(old, "held")
        done.touch()


if __name__ == "__main__":
    unittest.main()
