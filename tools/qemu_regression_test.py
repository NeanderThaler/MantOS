from contextlib import redirect_stdout
import io
from pathlib import Path
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import qemu_regression as regression


def telnet_client():
    client = mock.MagicMock()
    client.__enter__.return_value = client
    return client


class QemuRegressionTimingTests(unittest.TestCase):
    def test_shell_answers_checks_the_pwd_result(self):
        client = telnet_client()
        with mock.patch.object(regression, "_telnet", return_value=client) as telnet, \
                mock.patch.object(regression, "_read_until", return_value=b"pwd\r\n/\r\nmsh> "):
            regression._shell_answers(23, 2)
        telnet.assert_called_once_with(23, 2, connect_timeout=2, deadline=None)
        client.sendall.assert_called_once_with(b"pwd\r\n")

        with mock.patch.object(regression, "_telnet", return_value=telnet_client()), \
                mock.patch.object(regression, "_read_until", return_value=b"pwd\r\nmsh> "):
            with self.assertRaises(RuntimeError):
                regression._shell_answers(23, 2)

    def test_wait_for_shell_retries_until_the_shell_answers(self):
        with mock.patch.object(regression.time, "monotonic", side_effect=[0, 1, 2, 3]), \
                mock.patch.object(regression.time, "sleep") as sleep, \
                mock.patch.object(
                    regression, "_shell_answers", side_effect=[OSError("not ready"), None]
                ) as answers:
            regression._wait_for_shell(23, 10)
        self.assertEqual(
            answers.call_args_list,
            [mock.call(23, 1, deadline=10), mock.call(23, 1, deadline=10)],
        )
        sleep.assert_called_once_with(0.05)

    def test_wait_for_shell_rejects_a_late_answer(self):
        with mock.patch.object(regression.time, "monotonic", side_effect=[0, 11]), \
                mock.patch.object(regression, "_shell_answers") as answers:
            with self.assertRaisesRegex(TimeoutError, "after the deadline"):
                regression._wait_for_shell(23, 10)
        answers.assert_called_once_with(23, 1, deadline=10)

    def test_wait_for_shell_stops_after_the_deadline(self):
        with mock.patch.object(regression.time, "monotonic", side_effect=[0, 1, 10]), \
                mock.patch.object(regression.time, "sleep"), \
                mock.patch.object(regression, "_shell_answers", side_effect=OSError("no")) as answers:
            with self.assertRaisesRegex(TimeoutError, "before the deadline"):
                regression._wait_for_shell(23, 10)
        answers.assert_called_once_with(23, 1, deadline=10)

    def test_restart_timing_measures_both_commands_to_their_deadlines(self):
        client = telnet_client()
        serial = mock.Mock()
        serial.stat.side_effect = [mock.Mock(st_size=100), mock.Mock(st_size=200)]
        wait = mock.Mock(side_effect=[
            b"boot: kernel set=(started by reload) current\nK> ",
            b"boot: memory checkpoint start=0x0 end=0x1\nK> ",
        ])
        with mock.patch.object(regression, "_telnet", return_value=client) as telnet, \
                mock.patch.object(regression, "_wait_for_shell") as shell, \
                mock.patch.object(regression.time, "monotonic", side_effect=[10, 10, 12.5, 20, 20, 23]), \
                redirect_stdout(io.StringIO()):
            result = regression._check_restart_timing(23, serial, wait, 60)
        self.assertEqual(result, {"kernel reload": 2.5, "restart": 3.0})
        self.assertEqual(
            telnet.call_args_list,
            [
                mock.call(23, 20, connect_timeout=20, deadline=70),
                mock.call(23, 20, connect_timeout=20, deadline=80),
            ],
        )
        self.assertEqual(
            client.sendall.call_args_list,
            [mock.call(b"kernel reload /reload.bin\r\n"), mock.call(b"restart\r\n")],
        )
        self.assertEqual(
            wait.call_args_list,
            [
                mock.call(100, regression.RELOAD_SERIAL_MARKER, "the serial transition after kernel reload", 70),
                mock.call(200, regression.RESTART_SERIAL_MARKER, "the serial transition after restart", 80),
            ],
        )
        self.assertEqual(shell.call_args_list, [mock.call(23, 70), mock.call(23, 80)])

    def test_restart_timing_rejects_a_stale_unrelated_prompt(self):
        client = telnet_client()
        serial = mock.Mock()
        serial.stat.return_value = mock.Mock(st_size=100)
        wait = mock.Mock(return_value=b"K> ")
        with mock.patch.object(regression, "_telnet", return_value=client), \
                mock.patch.object(regression, "_wait_for_shell") as shell, \
                mock.patch.object(regression.time, "monotonic", return_value=10):
            with self.assertRaisesRegex(RuntimeError, "serial transition marker"):
                regression._check_restart_timing(23, serial, wait, 60)
        shell.assert_not_called()
        client.sendall.assert_called_once_with(b"kernel reload /reload.bin\r\n")

    def test_restart_timing_does_not_continue_after_a_failure(self):
        client = telnet_client()
        serial = mock.Mock()
        serial.stat.return_value = mock.Mock(st_size=100)
        with mock.patch.object(regression, "_telnet", return_value=client) as telnet, \
                mock.patch.object(regression, "_wait_for_shell") as shell, \
                mock.patch.object(regression.time, "monotonic", return_value=10):
            with self.assertRaises(TimeoutError):
                regression._check_restart_timing(23, serial, mock.Mock(side_effect=TimeoutError("no boot")), 60)
        telnet.assert_called_once_with(23, 20, connect_timeout=20, deadline=70)
        shell.assert_not_called()
        client.sendall.assert_called_once_with(b"kernel reload /reload.bin\r\n")


if __name__ == "__main__":
    unittest.main()
