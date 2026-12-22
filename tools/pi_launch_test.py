"""Exercise the manual trial gates without reading or rebooting a board."""

from contextlib import ExitStack, redirect_stdout
import io
import unittest
from pathlib import Path
from unittest.mock import patch

import pi_launch as launch
import pi_preflight as pf


class LauncherTests(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(redirect_stdout(io.StringIO()))
        stack.enter_context(patch.object(launch, "board_state"))
        self.health = stack.enter_context(patch.object(launch, "check_linux"))
        stack.enter_context(patch.object(Path, "read_text", return_value="current\n"))
        self.trial = stack.enter_context(patch.object(launch, "pi_trial"))
        self.reboot = stack.enter_context(patch.object(launch.subprocess, "run"))
        stack.enter_context(patch.object(launch.os, "sync", create=True))

    def test_dry_run_never_stages_reboots_or_restores(self):
        self.trial.status.return_value = "baseline"
        with patch.object(pf, "validate_preflight") as validate:
            launch.run("stage", False, None)
            validate.assert_called_once()
        self.trial.status.return_value = "staged"
        launch.run("test", False, None)
        launch.run("restore", False, None)
        self.trial.stage.assert_not_called()
        self.trial.restore.assert_not_called()
        self.reboot.assert_not_called()

    def test_stale_boot_partial_stage_or_unhealthy_linux_cannot_reboot(self):
        self.trial.status.return_value = "staged"
        with self.assertRaises(pf.PreflightError):
            launch.run("test", True, "previous")
        for state in ("baseline", "partial"):
            self.trial.status.return_value = state
            with self.assertRaises(pf.PreflightError):
                launch.run("test", True, "current")
        self.trial.status.return_value = "staged"
        self.health.side_effect = pf.PreflightError("service failure")
        with self.assertRaises(pf.PreflightError):
            launch.run("test", True, "current")
        self.reboot.assert_not_called()

    def test_only_explicit_test_uses_single_tryboot_argument(self):
        self.trial.status.side_effect = ["baseline", "staged", "staged"]
        launch.run("stage", True, "current")
        self.reboot.assert_not_called()
        launch.run("test", True, "current")
        self.reboot.assert_called_once_with(["/sbin/reboot", "0 tryboot"], check=True)

    def test_ethernet_has_separate_candidate_and_expires_after_reboot(self):
        self.trial.status.side_effect = ["baseline", "staged", "staged", "baseline"]
        with patch.object(launch, "ETHERNET_BOOT", "current"):
            launch.run("stage", True, "current", ethernet=True)
        self.assertEqual(self.trial.stage.call_args.args[2:5], (
            launch.BUNDLE / "mantos-ethernet-log.bin", launch.ETHERNET_SIZE, launch.ETHERNET_DIGEST
        ))
        for action in ("stage", "test"):
            with self.assertRaisesRegex(pf.PreflightError, "expired"):
                launch.run(action, True, "current", ethernet=True)
        launch.run("restore", True, "current", ethernet=True)
        self.trial.restore.assert_called_once_with(
            launch.FIRMWARE, launch.LINUX, launch.ETHERNET_SIZE, launch.ETHERNET_DIGEST
        )
        self.reboot.assert_not_called()

    def test_probe_uses_its_own_pinned_image(self):
        self.trial.status.side_effect = ["baseline", "staged"]
        launch.run("stage", True, "current", probe=True)
        self.assertEqual(self.trial.stage.call_args.args[2:5], (
            launch.BUNDLE / "mantos-log-probe.bin", launch.PROBE_SIZE, launch.PROBE_DIGEST
        ))
        self.reboot.assert_not_called()

    def test_write_image_expires_after_reboot_but_can_be_restored(self):
        self.trial.status.side_effect = ["staged", "baseline"]
        for action in ("stage", "test"):
            with self.assertRaisesRegex(pf.PreflightError, "expired"):
                launch.run(action, True, "current", write=True)
        launch.run("restore", True, "current", write=True)
        self.trial.restore.assert_called_once_with(
            launch.FIRMWARE, launch.LINUX, launch.WRITE_SIZE, launch.WRITE_DIGEST
        )
        self.trial.stage.assert_not_called()
        self.reboot.assert_not_called()

    def test_selftest_image_is_pinned_and_expires_after_reboot(self):
        self.trial.status.side_effect = ["baseline", "staged", "staged", "baseline"]
        with patch.object(launch, "SELFTEST_BOOT", "current"):
            launch.run("stage", True, "current", selftest=True)
        self.assertEqual(self.trial.stage.call_args.args[2:5], (
            launch.BUNDLE / "mantos-selftest.bin", launch.SELFTEST_SIZE, launch.SELFTEST_DIGEST
        ))
        for action in ("stage", "test"):
            with self.assertRaisesRegex(pf.PreflightError, "expired"):
                launch.run(action, True, "current", selftest=True)
        launch.run("restore", True, "current", selftest=True)
        self.trial.restore.assert_called_once()
        self.reboot.assert_not_called()

    def test_system_image_is_pinned_and_expires_after_reboot(self):
        self.trial.status.side_effect = ["baseline", "staged", "staged", "baseline"]
        with patch.object(launch, "SYSTEM_BOOT", "current"):
            launch.run("stage", True, "current", system=True)
        self.assertEqual(self.trial.stage.call_args.args[2:5], (
            launch.BUNDLE / "mantos-system.bin", launch.SYSTEM_SIZE, launch.SYSTEM_DIGEST
        ))
        for action in ("stage", "test"):
            with self.assertRaisesRegex(pf.PreflightError, "expired"):
                launch.run(action, True, "current", system=True)
        launch.run("restore", True, "current", system=True)
        self.trial.restore.assert_called_once()
        self.reboot.assert_not_called()

    def test_display_image_is_pinned_and_expires_after_reboot(self):
        self.trial.status.side_effect = ["baseline", "staged", "staged", "baseline"]
        with patch.object(launch, "DISPLAY_BOOT", "current"):
            launch.run("stage", True, "current", display=True)
        self.assertEqual(self.trial.stage.call_args.args[2:5], (
            launch.BUNDLE / "mantos-display.bin", launch.DISPLAY_SIZE, launch.DISPLAY_DIGEST
        ))
        for action in ("stage", "test"):
            with self.assertRaisesRegex(pf.PreflightError, "expired"):
                launch.run(action, True, "current", display=True)
        launch.run("restore", True, "current", display=True)
        self.trial.restore.assert_called_once_with(
            launch.FIRMWARE, launch.LINUX, launch.DISPLAY_SIZE, launch.DISPLAY_DIGEST
        )
        self.reboot.assert_not_called()

    def test_restore_independent_of_service_health_but_requires_readback(self):
        self.health.side_effect = pf.PreflightError("service failure")
        self.trial.status.side_effect = ["staged", "partial"]
        with self.assertRaisesRegex(pf.PreflightError, "not restored"):
            launch.run("restore", True, "current")
        self.trial.restore.assert_called_once()
        self.health.assert_not_called()
        self.reboot.assert_not_called()


if __name__ == "__main__":
    unittest.main()
