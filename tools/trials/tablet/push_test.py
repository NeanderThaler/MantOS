"""Offline tests for push.py; all tablet transport is faked."""

import contextlib
import hashlib
import io
import os
from pathlib import Path
import socket
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import push


SPAWN = b"spawn /bin/fileserver"
INSTALL = b"kernel install /tmp/kernel.img"
RELOAD = b"kernel reload /tmp/kernel.img "
SUCCESS = (
    b"kernel: written to the card. It gets one trial start at the next boot "
    b"from recovery.\r\nmsh> "
)


class FakeShell:
    def __init__(self, replies):
        self.replies = replies
        self.sent = []
        self.incoming = b""
        self.closed = False

    def sendall(self, data):
        self.sent.append(data)
        command = data.split(b"\r\n", 1)[0]
        self.incoming = command + b"\r\n" + self.replies.get(command, b"msh> ")

    def recv(self, _size):
        if not self.incoming:
            return b""
        chunk, self.incoming = self.incoming[:128], self.incoming[128:]
        return chunk

    def settimeout(self, _timeout):
        pass

    def close(self):
        self.closed = True


class PushTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="push_test_")
        self.addCleanup(temporary.cleanup)
        self.image = Path(temporary.name) / "kernel.img"
        self.image.write_bytes(b"fake kernel image")
        self.digest = hashlib.sha256(self.image.read_bytes()).hexdigest()

    def run_main(self, install=False, upload_error=None, reload_reply=b"msh> "):
        replies = {SPAWN: b"pid=1\r\nmsh> "}
        if install:
            replies[INSTALL] = self.install_reply
        else:
            replies[RELOAD + self.digest.encode("ascii")] = reload_reply
        shell = FakeShell(replies)
        stdout = io.StringIO()
        stderr = io.StringIO()
        argv = [str(self.image), "tablet.invalid"]
        if install:
            argv.append("--install")
        with mock.patch.object(push, "telnet_login", return_value=shell), \
                mock.patch.object(push, "upload", side_effect=upload_error) as upload, \
                mock.patch.object(push, "wait_for_new_kernel") as wait, \
                mock.patch.dict(os.environ, {"MANTOS_PASSWORD": "test-only"}), \
                contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            result = push.main(argv)
        return result, shell, upload, wait, stdout.getvalue(), stderr.getvalue()

    def test_install_stages_without_reload_or_restart_verification(self):
        self.install_reply = SUCCESS
        result, shell, upload, wait, stdout, stderr = self.run_main(install=True)
        self.assertEqual(result, 0)
        self.assertEqual(shell.sent[1], INSTALL + b"\r\n")
        self.assertEqual(len(shell.sent), 2)
        self.assertTrue(shell.closed)
        upload.assert_called_once()
        wait.assert_not_called()
        self.assertIn("staged for one trial", stdout)
        self.assertIn("running kernel is unchanged", stdout)
        self.assertNotIn("the new kernel runs", stdout)
        self.assertEqual(stderr, "")

    def test_default_still_reloads_and_waits_for_new_kernel(self):
        result, shell, _upload, wait, stdout, stderr = self.run_main(
            reload_reply=b"Starting the new kernel\r\nmsh> "
        )
        self.assertEqual(result, 0)
        self.assertEqual(
            shell.sent[1],
            RELOAD + self.digest.encode("ascii") + b"\r\n",
        )
        self.assertEqual(len(shell.sent), 2)
        wait.assert_called_once_with("tablet.invalid", b"test-only")
        self.assertIn("the new kernel runs", stdout)
        self.assertEqual(stderr, "")

    def test_failed_or_unverified_upload_never_runs_install(self):
        for error in (push.PushError("upload failed"), socket.timeout("no reply")):
            with self.subTest(error=type(error).__name__):
                self.install_reply = SUCCESS
                result, shell, _upload, wait, _stdout, stderr = self.run_main(
                    install=True, upload_error=error
                )
                self.assertEqual(result, 1)
                self.assertEqual(len(shell.sent), 1)
                self.assertNotIn(INSTALL, shell.sent)
                wait.assert_not_called()
                self.assertIn("push.py:", stderr)

    def test_rejected_install_reports_failure(self):
        self.install_reply = (
            b"kernel: installation failed: the card has no prepared kernel files\r\n"
            b"msh> "
        )
        result, shell, _upload, wait, _stdout, stderr = self.run_main(install=True)
        self.assertEqual(result, 1)
        self.assertEqual(shell.sent[1], INSTALL + b"\r\n")
        wait.assert_not_called()
        self.assertIn("failed or was not confirmed", stderr)

    def test_missing_or_ambiguous_install_success_reports_failure(self):
        replies = (
            b"msh> ",
            b"kernel staged for one trial at next restart\r\nmsh> ",
            SUCCESS.replace(b"\r\nmsh> ", b"\r\nunexpected output\r\nmsh> "),
            push.INSTALL_SUCCESS + b"\r\nkernel: installation failed: disk error\r\nmsh> ",
            b"kernel install could not be verified\r\n" + SUCCESS,
            push.INSTALL_SUCCESS + b"\r\n" + push.INSTALL_SUCCESS + b"\r\nmsh> ",
        )
        for reply in replies:
            with self.subTest(reply=reply):
                self.install_reply = reply
                result, _shell, _upload, wait, _stdout, stderr = self.run_main(install=True)
                self.assertEqual(result, 1)
                wait.assert_not_called()
                self.assertIn("failed or was not confirmed", stderr)


if __name__ == "__main__":
    unittest.main()
