import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build  # noqa: E402
sys.path.insert(0, str(Path(__file__).resolve().parent / "build"))
import arm_build  # noqa: E402


class FrontEndTest(unittest.TestCase):
    def test_target_and_own_options_are_separated_from_the_builder_options(self):
        self.assertEqual(build.parse(["pi", "--no-password", "--seconds", "0"]),
                         ("pi", None, True, ["--seconds", "0"]))

    def test_pi_builds_the_system_image_unless_another_mode_is_named(self):
        self.assertIn("--system", build.pi_command([]))
        command = build.pi_command(["--desktop"])
        self.assertNotIn("--system", command)
        self.assertEqual(command[-1].name, "desktop")

    def test_tablet_modes_and_private_images(self):
        self.assertIn("--system", build.tablet_command([]))
        self.assertNotIn("--system", build.tablet_command(["--probe"]))
        self.assertNotIn("--probe", build.tablet_command(["--probe"]))
        self.assertNotIn("--copy-to", build.tablet_command(["--emmc-bootstrap-sm-t805", "plan"]))

    def test_wifi_without_a_folder_uses_the_firmware_cache(self):
        with mock.patch.object(build.fetch_proprietary, "fetch",
                               return_value=Path("cache/tablet")) as fetch:
            for options in (["--wifi"], ["--wifi", "--mac", "x"], ["--wifi", "--probe"]):
                command = build.tablet_command(options)
                self.assertEqual(command[command.index("--wifi") + 1], str(Path("cache/tablet")))
            fetch.assert_called_with("tablet")
            fetch.reset_mock()
            command = build.tablet_command(["--wifi", "own"])
            self.assertEqual(command[command.index("--wifi") + 1], "own")
            build.tablet_command([])
            fetch.assert_not_called()

    def test_password_comes_from_the_env_file_of_the_main_checkout(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.dict(os.environ, clear=True):
            main = Path(folder, "main")
            tree = Path(folder, "tree")
            (main / ".git/worktrees/tree").mkdir(parents=True)
            tree.mkdir()
            (tree / ".git").write_text("gitdir: ../main/.git/worktrees/tree\n", encoding="utf-8")
            (main / ".env").write_text('MANTOS_PASSWORD="test-only"\n', encoding="utf-8")
            self.assertEqual(build.password(root=tree), "test-only")

    def test_password_file_content(self):
        content = build.common.password_yml("test-only")
        self.assertIn("iterations: 20000\n", content)
        self.assertNotIn("test-only", content)
        with self.assertRaises(ValueError):
            build.common.password_yml("short")

    def test_pi_image_takes_no_sd_write_code(self):
        host = "t mantos_arm_smoke::sdhost::SdHost<T>::"
        read = host + "read_sector\n" + host + "write_sector_data\n"
        arm_build.check_sd_code("image", read, True)
        with self.assertRaises(SystemExit):
            arm_build.check_sd_code("image", read, False)
        for symbol in (host + "write_sector", host + "write_sector_checked",
                       "t <mantos_arm_smoke::sdhost::Poll<T>>::write_data_block",
                       "t mantos_arm_smoke::preallocated_log::PreallocatedLog<B>::append",
                       "t mantos_arm_smoke::native_card::open"):
            with self.assertRaises(SystemExit, msg=symbol):
                arm_build.check_sd_code("image", read + symbol, True)

    def test_each_set_of_programs_has_its_own_folder_and_table(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            programs = directory / "programs"
            programs.mkdir()
            (programs / "calculator").write_bytes(b"one")
            first = arm_build.program_set(["calculator"], programs, directory)
            self.assertEqual((first / "calc").read_bytes(), b"one")
            table = (programs / "program_set.rs").read_text()
            self.assertIn(f'folder: "MantOS/programs/{first.name}"', table)
            self.assertIn('name: "calc", size: 3, sha256: [118, ', table)
            (programs / "calculator").write_bytes(b"two")
            second = arm_build.program_set(["calculator"], programs, directory)
            self.assertNotEqual(first, second)
            self.assertEqual((first / "calc").read_bytes(), b"one")

    def test_windows_paths_are_named_for_wsl(self):
        self.assertEqual(build.wsl_path(r"C:\a\b c"), "/mnt/c/a/b c")


if __name__ == "__main__":
    unittest.main()
