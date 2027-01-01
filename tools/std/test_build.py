import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from std import apply_unwind, upstream  # noqa: E402


class UpstreamTest(unittest.TestCase):
    def test_extracts_complete_function_without_adjacent_test(self):
        function = 'fn example() {\n    if true {\n        println!("}}");\n    }\n}'
        text = f"#[test]\n{function}\n\n#[test]\nfn next() {{\n}}\n"
        self.assertEqual(upstream.block(text, "fn example() {"), function)
        for invalid in ("", text + text):
            with self.assertRaises(ValueError):
                upstream.block(invalid, "fn example() {")

    def test_changed_rust_source_requires_review(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "tests/thread.rs"
            path.parent.mkdir()
            path.write_text("#[test]\n#[ignore]\nfn sleep_until() {\n}\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "rust-src changed"):
                upstream.source(Path(root), "tests/thread.rs")


class ApplyUnwindTest(unittest.TestCase):
    def test_x86_fp_control_save_and_restore_are_preserved(self):
        instructions = (
            "            stmxcsr [rsp + 0x88]\n",
            "            fnstcw [rsp + 0x90]\n",
            "            ldmxcsr [rdi + 0x88]\n",
            "            fldcw [rdi + 0x90]\n",
        )
        with tempfile.TemporaryDirectory() as temporary:
            library = Path(temporary)

            def write(relative, text):
                path = library / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")

            write(
                "std/src/sys/personality/mod.rs",
                '        all(target_family = "unix", not(target_os = "espidf"), not(target_os = "nuttx")),\n',
            )
            write(
                "unwind/src/lib.rs",
                "        unix,\n        windows,\nextern crate libc as _;\n"
                '#[cfg(target_abi = "pauthtest")]\n',
            )
            write(
                "vendor/unwinding-0.2.10/src/arch.rs",
                "        pub const UNWIND_PRIVATE_DATA_SIZE: usize = 6;\n",
            )
            x86 = "vendor/unwinding-0.2.10/src/unwinder/arch/x86_64.rs"
            write(x86, "".join(instructions))
            write("unwind/Cargo.toml", 'unwinding = { version = "0.2.7",\n')
            write(
                "panic_unwind/src/lib.rs",
                '        all(target_family = "unix", not(any(target_os = "espidf", target_os = "nuttx"))),\n',
            )
            write("std/src/sys/pal/mantos/mod.rs", "")

            with mock.patch.object(
                apply_unwind.sys, "argv", ["apply_unwind.py", str(library)]
            ):
                apply_unwind.main()

            text = (library / x86).read_text(encoding="utf-8")
            for instruction in instructions:
                self.assertEqual(text.count(instruction), 1)


class BuildTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.base = Path(self.temporary.name)
        self.home = self.base / "home"
        self.bin = self.base / "bin"
        self.sysroot = self.base / "sysroot"
        self.work = self.base / "fixed-work"
        self.lock = self.base / "build.lock"
        source = self.sysroot / "lib/rustlib/src/rust/library"
        (source / "std/src/sys").mkdir(parents=True)
        (source / "std/src/sys/mantos.rs").write_text("", encoding="utf-8")
        (self.home / ".cargo/bin").mkdir(parents=True)
        self.bin.mkdir()
        self.executable(
            self.home / ".cargo/bin/rustc",
            "#!/bin/bash\nprintf '%s\\n' \"$FAKE_SYSROOT\"\n",
        )
        self.executable(
            self.home / ".cargo/bin/cargo",
            """#!/usr/bin/env python3
import os
import sys
from pathlib import Path

args = sys.argv[1:]
target = Path(args[args.index("--target") + 1])
target_dir = Path(args[args.index("--target-dir") + 1])
release = target_dir / target.stem / "release"
release.mkdir(parents=True, exist_ok=True)
if Path.cwd().name == "stdhello":
    names = ("stdhello", "stdhello-panic", "stdtest")
else:
    names = ("lexopt_memchr", "serde_json_example", "regex_example", "scoped_io", "pico_args_example")
payload = (str(Path.cwd()) + "\\n" + os.environ.get("CARGO_ENCODED_RUSTFLAGS", "")).encode()
for name in names:
    (release / name).write_bytes(payload)
""",
        )
        self.executable(self.bin / "patch", "#!/bin/bash\ncat >/dev/null\n")
        self.executable(
            self.bin / "python3",
            '''#!/bin/bash
set -eu
case "$1" in
    */upstream.py) test -d "$2/src/sys"; touch "$3" ;;
    */apply_threads.py|*/apply_unwind.py) test -f "$2/std/src/sys/mantos.rs" ;;
    */build_unwind.py) mkdir -p "$3"; touch "$3/libunwind.a" ;;
    *) exec "$REAL_PYTHON" "$@" ;;
esac
''',
        )

    def tearDown(self):
        self.temporary.cleanup()

    @staticmethod
    def executable(path, content):
        path.write_text(content, encoding="utf-8")
        path.chmod(0o755)

    def environment(self, cache):
        environment = os.environ.copy()
        environment.update(
            HOME=str(self.home),
            FAKE_SYSROOT=str(self.sysroot),
            REAL_PYTHON=sys.executable,
            MANTOS_STD_CACHE=str(cache),
            MANTOS_STD_WORK=str(self.work),
            MANTOS_STD_LOCK=str(self.lock),
            PATH=str(self.bin) + os.pathsep + environment["PATH"],
        )
        return environment

    def build(self, cache):
        environment = self.environment(cache)
        for script in (ROOT / "tools/std/build.sh", ROOT / "tools/std/crates/build.sh"):
            subprocess.run(
                ["bash", str(script)],
                cwd=ROOT,
                env=environment,
                check=True,
                capture_output=True,
                text=True,
            )

    def test_output_cache_does_not_change_binary_contents(self):
        first = self.base / "first-cache"
        second = self.base / "second-cache"
        self.build(first)
        self.build(second)
        for folder in ("bin", "crates-bin"):
            first_files = {
                path.relative_to(first / folder): path
                for path in (first / folder).rglob("*") if path.is_file()
            }
            second_files = {
                path.relative_to(second / folder): path
                for path in (second / folder).rglob("*") if path.is_file()
            }
            self.assertEqual(first_files.keys(), second_files.keys())
            for relative, path in first_files.items():
                self.assertEqual(path.read_bytes(), second_files[relative].read_bytes(), relative)

    def test_workspace_cannot_be_inside_the_repository(self):
        environment = self.environment(self.base / "cache")
        environment["MANTOS_STD_WORK"] = str(ROOT / "tmp/std-build")
        result = subprocess.run(
            ["bash", str(ROOT / "tools/std/build.sh")],
            cwd=ROOT,
            env=environment,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("outside the repository", result.stderr)


class FetchBuildTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        spec = importlib.util.spec_from_file_location(
            "arm_build_under_test", ROOT / "tools/build/arm_build.py"
        )
        cls.build = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.build)

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.directory = Path(self.temporary.name) / "out"

    def tearDown(self):
        self.temporary.cleanup()

    def test_fetch_uses_std_target_and_legacy_output_path(self):
        with mock.patch.object(self.build.subprocess, "run") as run:
            output = self.build.build_fetch(self.directory)
        command = run.call_args.args[0]
        environment = run.call_args.kwargs["env"]
        self.assertEqual(command, [
            "bash", str(ROOT / "tools/std/https_build.sh"),
            "armv6-unknown-mantos", "build",
        ])
        self.assertEqual(
            output,
            self.directory.resolve() / "program-build/armv6-none-eabi/release/fetch",
        )
        self.assertEqual(environment["MANTOS_HTTPS_OUTPUT"], str(output))
        self.assertEqual(
            environment["MANTOS_HTTPS_LINKER"],
            str(ROOT / "programs/sdk/linker_arm_large.ld"),
        )
        self.assertNotIn("alloc", command)
        self.assertEqual(environment["CARGO_PROFILE_RELEASE_OPT_LEVEL"], "z")
        self.assertEqual(environment["CARGO_PROFILE_RELEASE_LTO"], "true")

    def test_fetch_is_only_in_the_pi_http_trial(self):
        with mock.patch.dict(os.environ, {"MANTOS_RTL8188CUS_HTTP_TRIAL": "1"}):
            self.assertIn("fetch", self.build.program_names())
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertNotIn("fetch", self.build.program_names())
            self.assertNotIn("fetch", self.build.program_names(tablet=True))


if __name__ == "__main__":
    unittest.main()
