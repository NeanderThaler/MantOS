import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).with_name("rustc_sysroot.py")
REQUIRED = ("core", "alloc", "std", "compiler_builtins", "panic_unwind")
TARGET_LIB = Path("lib/rustlib/x86_64-unknown-mantos/lib")


class RustcSysrootTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.base = Path(self.temporary.name)
        self.release = self.base / "release"
        self.output = self.base / "sysroot"
        self.sources = {}
        for crate in (*REQUIRED, "libc"):
            self.sources[crate] = self.add(crate)
        for source in self.sources.values():
            source.with_suffix(".rmeta").write_bytes(b"metadata only")
        host = self.release / "build/std/host/run/libstd-host.rlib"
        host.parent.mkdir(parents=True)
        host.write_bytes(b"host build script")

    def tearDown(self):
        self.temporary.cleanup()

    def add(self, crate, digest="0123456789abcdef", release=None, direct=False):
        release = release or self.release
        if direct:
            path = release / "deps" / f"lib{crate}-{digest}.rlib"
        else:
            path = (release / "build" / crate / digest / "out" /
                    f"lib{crate}-{digest}.rlib")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(f"{crate}:{digest}".encode())
        return path

    def run_cli(self, deps=None):
        return subprocess.run(
            [sys.executable, str(SCRIPT), "--deps", str(deps or self.release),
             "--output", str(self.output)],
            capture_output=True, text=True,
        )

    def test_stages_target_rlibs_with_matching_metadata_only(self):
        self.sources["std"].with_name("libstd-old.rmeta").write_bytes(b"stale")
        result = self.run_cli()
        self.assertEqual(result.returncode, 0, result.stderr)
        destination = self.output / TARGET_LIB
        expected = set(self.release.glob("build/*/*/out/lib*.rlib"))
        expected.update(path.with_suffix(".rmeta") for path in self.sources.values())
        self.assertEqual({path.name for path in destination.iterdir()},
                         {path.name for path in expected})
        for source in expected:
            self.assertEqual((destination / source.name).read_bytes(),
                             source.read_bytes())
        self.assertFalse(list(destination.glob("*host*")))

    def test_missing_required_rlib_is_an_error(self):
        self.sources["core"].unlink()
        result = self.run_cli()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing", result.stderr)
        self.assertIn("core", result.stderr)
        self.assertFalse(self.output.exists())

    def test_ambiguous_required_rlib_is_an_error(self):
        self.add("core", "fedcba9876543210")
        result = self.run_cli()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("ambiguous", result.stderr)
        self.assertIn("core", result.stderr)
        self.assertFalse(self.output.exists())

    def test_existing_output_is_not_overwritten(self):
        destination = self.output / TARGET_LIB
        destination.mkdir(parents=True)
        existing = destination / self.sources["std"].name
        existing.write_bytes(b"keep")
        result = self.run_cli()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("overwrite", result.stderr)
        self.assertEqual(existing.read_bytes(), b"keep")
        self.assertEqual(list(destination.iterdir()), [existing])

    def test_accepts_older_release_deps_layout(self):
        release = self.base / "older-release"
        for crate in REQUIRED:
            self.add(crate, release=release, direct=True)
        result = self.run_cli(release / "deps")
        self.assertEqual(result.returncode, 0, result.stderr)
        destination = self.output / TARGET_LIB
        self.assertEqual({path.name for path in destination.iterdir()},
                         {f"lib{crate}-0123456789abcdef.rlib"
                          for crate in REQUIRED})


if __name__ == "__main__":
    unittest.main()
