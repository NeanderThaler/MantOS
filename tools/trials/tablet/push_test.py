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
    def __init__(self, replies, events=None):
        self.replies = replies
        self.sent = []
        self.incoming = b""
        self.closed = False
        self.events = events

    def sendall(self, data):
        self.sent.append(data)
        command = data.split(b"\r\n", 1)[0]
        if self.events is not None:
            self.events.append(("shell", command))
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

    def run_main(self, install=False, upload_error=None, reload_reply=b"msh> ",
                 events=None, upload_side_effect=None):
        replies = {SPAWN: b"pid=1\r\nmsh> "}
        if install:
            replies[INSTALL] = self.install_reply
        else:
            replies[RELOAD + self.digest.encode("ascii")] = reload_reply
        shell = FakeShell(replies, events)
        stdout = io.StringIO()
        stderr = io.StringIO()
        argv = [str(self.image), "tablet.invalid"]
        if install:
            argv.append("--install")
        side_effect = upload_side_effect if upload_side_effect is not None else upload_error
        with mock.patch.object(push, "telnet_login", return_value=shell), \
                mock.patch.object(push, "upload", side_effect=side_effect) as upload, \
                mock.patch.object(push, "wait_for_new_kernel") as wait, \
                mock.patch.dict(os.environ, {"MANTOS_PASSWORD": "test-only"}), \
                contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            result = push.main(argv)
        return result, shell, upload, wait, stdout.getvalue(), stderr.getvalue()

    def program_image(self, set_name="set"):
        self.image.write_bytes(b"fake kernel image\nMantOS/programs/" + set_name.encode())
        self.digest = hashlib.sha256(self.image.read_bytes()).hexdigest()
        return self.image.parent / "card" / "MantOS" / "programs" / set_name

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
        result, shell, upload, wait, stdout, stderr = self.run_main(
            reload_reply=b"Starting the new kernel\r\nmsh> "
        )
        self.assertEqual(result, 0)
        self.assertEqual(
            shell.sent[1],
            RELOAD + self.digest.encode("ascii") + b"\r\n",
        )
        self.assertEqual(len(shell.sent), 2)
        upload.assert_called_once_with(
            "tablet.invalid", b"test-only", self.image.read_bytes()
        )
        wait.assert_called_once_with("tablet.invalid", b"test-only")
        self.assertIn("the new kernel runs", stdout)
        self.assertEqual(stderr, "")

    def test_programs_are_uploaded_in_order_before_reload(self):
        folder = self.program_image()
        folder.mkdir(parents=True)
        (folder / "b").write_bytes(b"program b")
        (folder / "a").write_bytes(b"program a")
        (folder / "nested").mkdir()
        (folder / "nested" / "ignored").write_bytes(b"not a program file")
        events = []

        def record_upload(host, password, data, remote_path=push.REMOTE_PATH):
            events.append(("upload", remote_path, data))

        result, shell, _upload, wait, _stdout, stderr = self.run_main(
            events=events, upload_side_effect=record_upload
        )
        self.assertEqual(result, 0)
        self.assertEqual(events, [
            ("shell", SPAWN),
            ("shell", b"mkdir /sd/MantOS"),
            ("shell", b"mkdir /sd/MantOS/programs"),
            ("shell", b"mkdir /sd/MantOS/programs/set"),
            ("upload", "/sd/MantOS/programs/set/a", b"program a"),
            ("upload", "/sd/MantOS/programs/set/b", b"program b"),
            ("upload", push.REMOTE_PATH, self.image.read_bytes()),
            ("shell", RELOAD + self.digest.encode("ascii")),
        ])
        self.assertTrue(shell.closed)
        wait.assert_called_once()
        self.assertEqual(stderr, "")

    def test_install_also_uploads_programs_before_install(self):
        self.install_reply = SUCCESS
        folder = self.program_image()
        folder.mkdir(parents=True)
        (folder / "hello").write_bytes(b"hello program")
        events = []

        def record_upload(host, password, data, remote_path=push.REMOTE_PATH):
            events.append(("upload", remote_path, data))

        result, _shell, _upload, wait, _stdout, stderr = self.run_main(
            install=True, events=events, upload_side_effect=record_upload
        )
        self.assertEqual(result, 0)
        self.assertEqual(events[-3:], [
            ("upload", "/sd/MantOS/programs/set/hello", b"hello program"),
            ("upload", push.REMOTE_PATH, self.image.read_bytes()),
            ("shell", INSTALL),
        ])
        wait.assert_not_called()
        self.assertEqual(stderr, "")

    def test_missing_program_folder_sends_nothing(self):
        self.program_image("missing")
        events = []
        result, shell, upload, wait, stdout, stderr = self.run_main(events=events)
        self.assertEqual(result, 1)
        self.assertEqual(events, [])
        self.assertEqual(shell.sent, [])
        upload.assert_not_called()
        wait.assert_not_called()
        self.assertIn("no matching local program folder", stderr)
        self.assertNotIn("test-only", stdout + stderr)

    def test_failed_program_upload_prevents_reload_and_install(self):
        for install in (False, True):
            with self.subTest(install=install):
                self.install_reply = SUCCESS
                folder = self.program_image()
                folder.mkdir(parents=True, exist_ok=True)
                (folder / "hello").write_bytes(b"hello program")

                def fail_upload(host, password, data, remote_path=push.REMOTE_PATH):
                    raise push.PushError("program upload failed")

                result, shell, upload, wait, _stdout, stderr = self.run_main(
                    install=install, upload_side_effect=fail_upload
                )
                self.assertEqual(result, 1)
                self.assertEqual(upload.call_count, 1)
                self.assertFalse(any(
                    command.startswith(INSTALL) for command in shell.sent
                ))
                self.assertFalse(any(
                    command.startswith(RELOAD) for command in shell.sent
                ))
                wait.assert_not_called()
                self.assertIn("program upload failed", stderr)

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
