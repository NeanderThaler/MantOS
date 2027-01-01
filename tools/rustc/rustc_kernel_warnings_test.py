import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
WRAPPER = ROOT / "tools/rustc/rustc_kernel_warnings.sh"


class RustcKernelWarningsTest(unittest.TestCase):
    def run_fixture(self, kernel_source, dependency_source="pub fn dependency() {}\n", wrapped=True,
                    package="mantos-core"):
        with tempfile.TemporaryDirectory(prefix="mantos-rustc-wrapper-") as temporary:
            root = Path(temporary)
            kernel = root / "kernel"
            dependency = root / "dependency"
            (kernel / "src").mkdir(parents=True)
            (dependency / "src").mkdir(parents=True)
            (kernel / "Cargo.toml").write_text(
                f'[package]\nname = "{package}"\nversion = "0.1.0"\nedition = "2021"\n'
                '[dependencies]\ndependency = { path = "../dependency" }\n',
                encoding="utf-8",
            )
            (dependency / "Cargo.toml").write_text(
                '[package]\nname = "dependency"\nversion = "0.1.0"\nedition = "2021"\n',
                encoding="utf-8",
            )
            (kernel / "src/lib.rs").write_text(kernel_source, encoding="utf-8")
            (dependency / "src/lib.rs").write_text(dependency_source, encoding="utf-8")
            environment = os.environ.copy()
            for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"):
                environment.pop(name, None)
            environment["CARGO_TARGET_DIR"] = str(root / "target")
            if wrapped:
                wrapper = root / "rustc_kernel_warnings.sh"
                shutil.copy2(WRAPPER, wrapper)
                wrapper.chmod(0o755)
                environment["RUSTC_WORKSPACE_WRAPPER"] = str(wrapper)
            return subprocess.run(
                ["cargo", "test", "--offline", "--no-run"],
                cwd=kernel,
                env=environment,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )

    def test_dependency_warning_is_not_denied(self):
        result = self.run_fixture(
            "pub fn answer() -> u32 { 42 }\n",
            "pub fn dependency() { let unused = 1; }\n",
        )
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("unused variable", result.stdout)

    def test_kernel_warning_is_denied(self):
        result = self.run_fixture("pub fn answer() -> u32 { let unused = 1; 42 }\n")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("unused variable", result.stdout)

    def test_arm_kernel_warning_is_denied(self):
        result = self.run_fixture(
            "pub fn answer() -> u32 { let unused = 1; 42 }\n",
            package="mantos-arm-smoke",
        )
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("unused variable", result.stdout)

    def test_normal_invocation_still_allows_a_warning(self):
        result = self.run_fixture("pub fn answer() -> u32 { let unused = 1; 42 }\n", wrapped=False)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("unused variable", result.stdout)


if __name__ == "__main__":
    unittest.main()
