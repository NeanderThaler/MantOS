#!/usr/bin/env python3

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rustc_disk


class RustcDiskTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name) / "tree"
        self.root.mkdir()
        self.program = Path(self.temporary.name) / "program"
        self.program.write_bytes(b"program")
        self.output = Path(self.temporary.name) / "output" / "rustc.img"
        self.candidate = None

    def tearDown(self):
        self.temporary.cleanup()

    def fake_make_disk(self, root, output, kernel, version, size):
        self.candidate = Path(output)
        self.candidate.write_bytes(b"disk")

    def make_sysroot(self):
        self.sysroot = Path(self.temporary.name) / "sysroot"
        self.library_dir = (self.sysroot / "lib" / "rustlib" /
                            rustc_disk.TARGET / "lib")
        self.library_dir.mkdir(parents=True)
        self.library_files = {}
        for name in (
            "libcore-0123456789abcdef.rlib",
            "libcore-0123456789abcdef.rmeta",
            "libcompiler_builtins-fedcba9876543210.rlib",
            "libcompiler_builtins-fedcba9876543210.rmeta",
            "libstd-001122334455667788.rlib",
            "libstd-001122334455667788.rmeta",
        ):
            path = self.library_dir / name
            path.write_bytes(name.encode())
            self.library_files[name] = path
        (self.library_dir / "notes.txt").write_bytes(b"not a library")
        tools = self.root / "tools"
        (tools / "std").mkdir(parents=True)
        (tools / "std" / f"{rustc_disk.TARGET}.json").write_text("{}", encoding="utf-8")
        (tools / "rustc").mkdir()
        (tools / "rustc" / "rustc_core.rs").write_text("fn main() {}", encoding="utf-8")
        (tools / "rustc" / "rustc_core.args").write_text("/hello.rs\n", encoding="utf-8")
        (tools / "rustc" / "rustc_alloc.rs").write_text("#![no_std]")
        for part in ("lib", "main"):
            (tools / "rustc" / f"rustc_pair_{part}.rs").write_text("#![no_std]")
        for part in ("lib", "main"):
            (tools / "rustc" / f"rustc_float_{part}.rs").write_text("#![no_std]")
        (tools / "rustc" / "rustc_float_thread.rs").write_text("fn main() {}")
        (tools / "rustc" / "rustc_float_thread.asm").write_text("float_yield_xmm0:")
        return self.sysroot

    def test_sysroot_copies_libraries_and_compiler_inputs_with_original_names(self):
        sysroot = self.make_sysroot()
        with mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=self.fake_make_disk), \
                mock.patch.object(rustc_disk.subprocess, "run") as run:
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output, sysroot)

        commands = [call.args[0] for call in run.call_args_list]
        image = f"{self.candidate}@@{rustc_disk.make_disk.PARTITION_START * rustc_disk.make_disk.SECTOR}"
        directories = [command for command in commands if command[0] == "mmd"]
        self.assertEqual(directories, [
            ["mmd", "-D", "s", "-i", image, f"::{folder}"]
            for folder in ("/lib", "/lib/rustlib",
                           f"/lib/rustlib/{rustc_disk.TARGET}", rustc_disk.GUEST_LIB)
        ])
        copies = [command for command in commands if command[0] == "mcopy"]
        expected_destinations = {
            f"::{rustc_disk.GUEST_LIB}/{name}" for name in self.library_files
        }
        expected_destinations.update({
            f"::/{rustc_disk.TARGET}.json", "::/hello.rs", "::/args", "::/vec.rs", "::/vecargs", "::/bin/rustc",
        })
        expected_destinations.update({"::/pair.rs", "::/main.rs", "::/libargs", "::/mainargs"})
        expected_destinations.update({
            "::/floatlib.rs", "::/floatmain.rs", "::/floatlibargs", "::/floatmainargs",
            "::/floatthread.rs", "::/floatthread.asm",
        })
        self.assertEqual({command[-1] for command in copies}, expected_destinations)
        expected_sources = {str(path.resolve()) for path in self.library_files.values()}
        expected_sources.update({
            str((self.root / "tools" / "std" / f"{rustc_disk.TARGET}.json").resolve()),
            str((self.root / "tools" / "rustc" / "rustc_core.rs").resolve()),
            str((self.root / "tools" / "rustc" / "rustc_core.args").resolve()),
            str((self.root / "tools" / "rustc" / "rustc_alloc.rs").resolve()),
            str(self.candidate.parent / "vecargs"),
            str(self.candidate.parent / "libargs"),
            str(self.candidate.parent / "mainargs"),
            str(self.root / "tools" / "rustc" / "rustc_pair_lib.rs"),
            str(self.root / "tools" / "rustc" / "rustc_pair_main.rs"),
            str(self.root / "tools" / "rustc" / "rustc_float_lib.rs"),
            str(self.root / "tools" / "rustc" / "rustc_float_main.rs"),
            str(self.root / "tools" / "rustc" / "rustc_float_thread.rs"),
            str(self.root / "tools" / "rustc" / "rustc_float_thread.asm"),
            str(self.candidate.parent / "floatlibargs"),
            str(self.candidate.parent / "floatmainargs"),
            str(self.program.resolve()),
        })
        self.assertEqual({command[-2] for command in copies}, expected_sources)
        self.assertNotIn(str((self.library_dir / "notes.txt").resolve()),
                         {command[-2] for command in copies})
        self.assertEqual(self.output.read_bytes(), b"disk")
        for call in run.call_args_list:
            self.assertIs(call.kwargs["check"], True)
            self.assertIs(call.kwargs["stdin"], subprocess.DEVNULL)

    def test_sysroot_required_crates_are_checked_before_disk_creation(self):
        sysroot = self.make_sysroot()
        for crate in rustc_disk.REQUIRED_CRATES:
            path = next(path for name, path in self.library_files.items()
                        if name.startswith(f"lib{crate}-") and path.suffix == ".rlib")
            data = path.read_bytes()
            path.unlink()
            with self.subTest(crate=crate), \
                    mock.patch.object(rustc_disk.make_disk, "make_disk") as build, \
                    mock.patch.object(rustc_disk.subprocess, "run") as run:
                with self.assertRaisesRegex(ValueError, crate):
                    rustc_disk.create_disk(self.root, self.program, "rustc", self.output, sysroot)
                build.assert_not_called()
                run.assert_not_called()
            path.write_bytes(data)
        self.assertFalse(self.output.exists())

    def test_sysroot_auxiliary_inputs_are_checked_before_disk_creation(self):
        sysroot = self.make_sysroot()
        for relative in (f"tools/std/{rustc_disk.TARGET}.json", "tools/rustc/rustc_core.rs"):
            path = self.root / relative
            data = path.read_bytes()
            path.unlink()
            with self.subTest(path=relative), \
                    mock.patch.object(rustc_disk.make_disk, "make_disk") as build, \
                    mock.patch.object(rustc_disk.subprocess, "run") as run:
                with self.assertRaisesRegex(ValueError, "missing or empty input"):
                    rustc_disk.create_disk(self.root, self.program, "rustc", self.output, sysroot)
                build.assert_not_called()
                run.assert_not_called()
            path.write_bytes(data)
        self.assertFalse(self.output.exists())

    def test_cli_forwards_optional_sysroot(self):
        argv = [
            "rustc_disk.py", "--program", "program", "--name", "rustc",
            "--output", "output.img", "--sysroot", "sysroot", "--linker", "ld",
        ]
        with mock.patch.object(rustc_disk, "create_disk") as create, \
                mock.patch.object(rustc_disk.sys, "argv", argv):
            self.assertEqual(rustc_disk.main(), 0)
        create.assert_called_once_with(
            Path(rustc_disk.__file__).resolve().parents[2],
            Path("program"), "rustc", Path("output.img"), Path("sysroot"), Path("ld"), None, False, None,
        )

    def test_cli_forwards_std_without_dropping_cargo_probe(self):
        argv = [
            "rustc_disk.py", "--program", "program", "--name", "rustc",
            "--output", "output.img", "--sysroot", "sysroot", "--linker", "ld",
            "--cargo-probe", "probe", "--std",
        ]
        with mock.patch.object(rustc_disk, "create_disk") as create, \
                mock.patch.object(rustc_disk.sys, "argv", argv):
            self.assertEqual(rustc_disk.main(), 0)
        create.assert_called_once_with(
            Path(rustc_disk.__file__).resolve().parents[2],
            Path("program"), "rustc", Path("output.img"), Path("sysroot"), Path("ld"),
            Path("probe"), True, None,
        )

    def test_cargo_probe_requires_sysroot_and_is_staged(self):
        probe = Path(self.temporary.name) / "cargo-probe"
        probe.write_bytes(b"probe")
        with self.assertRaisesRegex(ValueError, "needs --sysroot"):
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output,
                                   cargo_probe=probe)
        self.assertFalse(self.output.exists())

        sysroot = self.make_sysroot()
        with mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=self.fake_make_disk), \
                mock.patch.object(rustc_disk.subprocess, "run") as run:
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output, sysroot,
                                   cargo_probe=probe)
        copies = [call.args[0] for call in run.call_args_list if call.args[0][0] == "mcopy"]
        self.assertIn(["mcopy", "-i", f"{self.candidate}@@{rustc_disk.make_disk.PARTITION_START * rustc_disk.make_disk.SECTOR}",
                       str(probe.resolve()), "::/bin/cargo-probe"], copies)

    def test_std_requires_sysroot_and_linker(self):
        linker = Path(self.temporary.name) / "ld"
        linker.write_bytes(b"ld")
        with self.assertRaisesRegex(ValueError, "--std needs --sysroot and --linker"):
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output, std=True)
        sysroot = self.make_sysroot()
        with self.assertRaisesRegex(ValueError, "--std needs --sysroot and --linker"):
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output, sysroot, std=True)
        self.assertFalse(self.output.exists())

    def test_std_stages_runtime_source_and_unwind_args(self):
        sysroot = self.make_sysroot()
        linker = Path(self.temporary.name) / "ld"
        linker.write_bytes(b"ld")
        runtime = Path(self.temporary.name) / "runtime.a"
        runtime.write_bytes(b"runtime")
        probe = Path(self.temporary.name) / "cargo-probe"
        probe.write_bytes(b"probe")
        (self.root / "tools" / "rustc" / "rustc_std.rs").write_text("fn main() {}", encoding="utf-8")
        stdargs = []
        floatargs = []

        def copy(image, source, destination):
            if destination == "/stdargs":
                stdargs.append(Path(source).read_text(encoding="utf-8"))
            if destination == "/floatthreadargs":
                floatargs.append(Path(source).read_text(encoding="utf-8"))

        with mock.patch.object(rustc_disk, "build_runtime", return_value=runtime) as build, \
                mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=self.fake_make_disk), \
                mock.patch.object(rustc_disk, "_copy", side_effect=copy) as copies, \
                mock.patch.object(rustc_disk.subprocess, "run"):
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output,
                                   sysroot, linker, cargo_probe=probe, std=True)

        build.assert_called_once()
        destinations = {call.args[2] for call in copies.call_args_list}
        self.assertTrue({"/runtime.a", "/stdtest.rs", "/stdargs", "/bin/cargo-probe"}.issubset(destinations))
        self.assertEqual(len(stdargs), 1)
        flags = stdargs[0].splitlines()
        self.assertIn("-Cpanic=unwind", flags)
        self.assertNotIn("-Cpanic=abort", flags)
        self.assertIn("/stdtest.rs", flags)
        self.assertIn("/stdtest.o", flags)
        self.assertEqual(len(floatargs), 1)
        self.assertIn("/floatthread.rs", floatargs[0])
        self.assertIn("/floatthread-rust.o", floatargs[0])

    def test_build_runtime_packages_the_allocator_shim_and_target_libraries(self):
        sysroot = self.make_sysroot()
        directory = Path(self.temporary.name) / "runtime"
        directory.mkdir()
        obj = directory / "reference.test.rcgu.o"
        obj.write_bytes(b"object")
        libraries = [path for path in self.library_files.values() if path.suffix == ".rlib"][:2]

        def fake_check_output(args, **kwargs):
            if args[0] == "rustc":
                return " ".join(str(path) for path in libraries)
            if args[0] == "nm":
                return "0 T ___rust_alloc\n0 T ___rust_dealloc\n"
            raise AssertionError(args)

        def fake_archive(command, **kwargs):
            (directory / "runtime.a").write_bytes(b"archive")

        with mock.patch.object(rustc_disk.subprocess, "check_output", side_effect=fake_check_output):
            with mock.patch.object(rustc_disk.subprocess, "run", side_effect=fake_archive) as run:
                result = rustc_disk.build_runtime(self.root, sysroot, directory)

        self.assertEqual(result, directory / "runtime.a")
        self.assertEqual(result.read_bytes(), b"archive")
        self.assertEqual(run.call_args.args[0], ["ar", "-M"])
        commands = run.call_args.kwargs["input"]
        self.assertIn("addmod reference.test.rcgu.o", commands)
        self.assertIn("addlib runtime0.a", commands)
        self.assertIn("addlib runtime1.a", commands)
        self.assertTrue(commands.endswith("save\nend\n"))

    def test_offline_cargo_requires_sysroot_linker_and_fixture(self):
        cargo = Path(self.temporary.name) / "cargo"
        cargo.write_bytes(b"cargo")
        with self.assertRaisesRegex(ValueError, "--offline-cargo needs"):
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output,
                                   offline_cargo=cargo)
        sysroot = self.make_sysroot()
        linker = Path(self.temporary.name) / "ld"
        linker.write_bytes(b"ld")
        with self.assertRaisesRegex(ValueError, "missing offline Cargo fixture"):
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output,
                                   sysroot, linker, offline_cargo=cargo)
        self.assertFalse(self.output.exists())

    def test_offline_cargo_stages_binary_and_recursive_path_fixture(self):
        sysroot = self.make_sysroot()
        linker = Path(self.temporary.name) / "ld"
        linker.write_bytes(b"ld")
        cargo = Path(self.temporary.name) / "cargo"
        cargo.write_bytes(b"cargo")
        runtime = Path(self.temporary.name) / "runtime.a"
        runtime.write_bytes(b"runtime")
        project = self.root / "tools" / "rustc" / "offline_cargo_project"
        for relative in ("Cargo.toml", "src/main.rs", "message/Cargo.toml",
                         "message/src/lib.rs", "greeting/Cargo.toml", "greeting/src/lib.rs"):
            path = project / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(relative, encoding="utf-8")
        with mock.patch.object(rustc_disk, "build_runtime", return_value=runtime), \
                mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=self.fake_make_disk), \
                mock.patch.object(rustc_disk.subprocess, "run") as run:
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output,
                                   sysroot, linker, offline_cargo=cargo)
        copies = [call.args[0] for call in run.call_args_list
                  if call.args[0][0] == "mcopy"]
        destinations = {command[-1] for command in copies}
        self.assertIn("::/bin/cargo", destinations)
        self.assertIn("::/runtime.a", destinations)
        self.assertIn("::/project/Cargo.toml", destinations)
        self.assertIn("::/project/message/src/lib.rs", destinations)
        self.assertIn("::/project/greeting/src/lib.rs", destinations)

    def test_builds_separate_disk_and_copies_program_without_overwrite_option(self):
        with mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=self.fake_make_disk) as build, \
                mock.patch.object(rustc_disk.subprocess, "run") as run:
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output)

        args = build.call_args.args
        self.assertEqual(args[0], self.root.resolve())
        self.assertEqual(args[2], self.root / "kernel/x64/kernel64.bin")
        self.assertEqual(args[3:], ("rustc", 512 * 1024 * 1024))
        self.assertNotEqual(self.candidate, self.output)
        self.assertFalse(self.candidate.exists())
        self.assertEqual(self.output.read_bytes(), b"disk")
        command = run.call_args.args[0]
        self.assertEqual(command[0], "mcopy")
        self.assertNotIn("-o", command)
        self.assertTrue(command[2].endswith("@@1048576"))
        self.assertEqual(command[-2:], [str(self.program.resolve()), "::/bin/rustc"])
        self.assertEqual(run.call_args.kwargs["stdin"], subprocess.DEVNULL)

    def test_rejects_unsafe_names(self):
        for name in ("rustc", "probe", "my-program_2"):
            with self.subTest(valid=name):
                rustc_disk.validate_name(name)
        for name in ("", "../rustc", "/bin/rustc", "bin/rustc", "rust.c", "rust c", "rust:c", "-rustc", "rustc\n"):
            with self.subTest(invalid=name), self.assertRaises(ValueError):
                rustc_disk.validate_name(name)

    def test_refuses_existing_output(self):
        self.output.parent.mkdir()
        self.output.write_bytes(b"keep")
        with mock.patch.object(rustc_disk.make_disk, "make_disk") as build:
            with self.assertRaisesRegex(ValueError, "refusing to replace"):
                rustc_disk.create_disk(self.root, self.program, "rustc", self.output)
        build.assert_not_called()
        self.assertEqual(self.output.read_bytes(), b"keep")

    def test_refuses_normal_disk_paths(self):
        for output in (self.root / "mantoshdd.img", self.root / "target/mantoshdd.img",
                       Path("mantoshdd.img"), Path("target/mantoshdd.img")):
            with self.subTest(output=output), self.assertRaisesRegex(ValueError, "normal disk"):
                rustc_disk.create_disk(self.root, self.program, "rustc", output)

    def test_rejects_missing_and_empty_programs(self):
        with self.assertRaisesRegex(ValueError, "missing or empty program"):
            rustc_disk.create_disk(self.root, Path(self.temporary.name) / "missing", "rustc", self.output)
        self.program.write_bytes(b"")
        with self.assertRaisesRegex(ValueError, "missing or empty program"):
            rustc_disk.create_disk(self.root, self.program, "rustc", self.output)
        self.assertFalse(self.output.exists())

    def test_copier_failure_leaves_no_output(self):
        error = subprocess.CalledProcessError(1, ["mcopy"])
        with mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=self.fake_make_disk), \
                mock.patch.object(rustc_disk.subprocess, "run", side_effect=error):
            with self.assertRaises(subprocess.CalledProcessError):
                rustc_disk.create_disk(self.root, self.program, "rustc", self.output)
        self.assertFalse(self.output.exists())
        self.assertEqual(list(self.output.parent.iterdir()), [])

    def test_sysroot_copier_failure_leaves_no_output(self):
        sysroot = self.make_sysroot()
        error = subprocess.CalledProcessError(1, ["mcopy"])
        with mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=self.fake_make_disk), \
                mock.patch.object(rustc_disk.subprocess, "run",
                                  side_effect=[None, None, None, None, error]):
            with self.assertRaises(subprocess.CalledProcessError):
                rustc_disk.create_disk(self.root, self.program, "rustc", self.output, sysroot)
        self.assertFalse(self.output.exists())
        self.assertEqual(list(self.output.parent.iterdir()), [])

    def test_output_appearing_during_build_is_preserved(self):
        def collide(root, output, kernel, version, size):
            self.fake_make_disk(root, output, kernel, version, size)
            self.output.write_bytes(b"keep")

        with mock.patch.object(rustc_disk.make_disk, "make_disk", side_effect=collide), \
                mock.patch.object(rustc_disk.subprocess, "run"):
            with self.assertRaisesRegex(ValueError, "refusing to replace"):
                rustc_disk.create_disk(self.root, self.program, "rustc", self.output)
        self.assertEqual(self.output.read_bytes(), b"keep")


if __name__ == "__main__":
    unittest.main()
