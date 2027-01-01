import ast
import re
import unittest
from pathlib import Path

from tools.select_tests import ALL, PI_PROGRAMS, TABLET_PROGRAMS, select


class SelectTests(unittest.TestCase):
    def test_documentation_needs_only_its_checks(self):
        self.assertEqual(select(["#documentation/kernel.md", "README.md"]), ["docs"])

    def test_neutral_abi_change_checks_its_kernel_and_sdk_consumers(self):
        self.assertEqual(
            select(["abi/src/net/dns.rs"]),
            ["docs", "unit", "pc-build", "pi-build", "pc-regression", "pi-system", "pi-network"],
        )
        self.assertEqual(
            select(["abi/src/audio_abi.rs"]),
            ["docs", "unit", "pc-build", "pi-build", "pc-regression", "pi-system"],
        )

    def test_a_pc_kernel_change_leaves_the_pi_alone(self):
        self.assertEqual(
            select(["kernel/x64/src/kernel_reload.rs"]),
            ["docs", "unit", "pc-build", "pc-regression"],
        )

    def test_a_driver_crate_is_checked_like_the_pc_kernel_which_uses_it(self):
        self.assertEqual(
            select(["drivers/qca9377/src/station/join.rs", "drivers/qca9377/Cargo.toml"]),
            ["docs", "unit", "pc-build", "pc-regression"],
        )

    def test_a_pi_wifi_driver_change_leaves_the_pc_alone(self):
        self.assertEqual(
            select(["drivers/rtl8188cus/src/firmware.rs"]),
            ["docs", "unit", "pi-build"],
        )

    def test_a_tablet_change_needs_no_emulator(self):
        self.assertEqual(select(["kernel/arm/rust/src/tab/charger.rs"]), ["docs", "unit", "pi-build"])

    def test_a_pi_driver_runs_its_emulated_group(self):
        self.assertEqual(
            select(["kernel\\arm\\rust\\src\\usb_storage.rs"]),
            ["docs", "unit", "pi-build", "pi-system", "pi-storage"],
        )

    def test_an_emulated_pc_check_brings_its_build(self):
        self.assertEqual(select(["tools/fetch_qemu_test.py"]), ["docs", "pc-build", "pc-http"])
        self.assertEqual(select(["tools/reverseproxy_qemu.py"]), ["docs", "pc-build", "pc-http"])
        self.assertEqual(
            select(["programs/reverseproxy/src/main.rs"]),
            ["docs", "unit", "pc-build", "pc-http"],
        )

    def test_the_e1000e_ping_check_runs_the_pc_regression(self):
        self.assertEqual(
            select(["tools/ping_qemu_test.py"]),
            ["docs", "pc-build", "pc-regression"],
        )

    def test_the_regression_timing_tests_stay_offline(self):
        self.assertEqual(select(["tools/qemu_regression_test.py"]), ["docs"])

    def test_the_control_panel_smoke_is_opt_in_not_a_pc_boot_dependency(self):
        self.assertEqual(select(["tools/control_panel_qemu_test.py"]), ["docs"])
        self.assertEqual(select(["tools/control_panel_qemu_test_test.py"]), ["docs"])

    def test_sata_transport_and_fixture_select_pc_boot(self):
        for path in ("kernel/x64/src/drivers/ahci.rs", "tools/pc_sata_qemu_test.py"):
            self.assertIn("pc-boot", select([path]))

    def test_a_program_of_the_pi_image_runs_on_both_machines(self):
        self.assertEqual(
            select(["programs/worker/src/main.rs"]),
            ["docs", "unit", "pc-build", "pi-build", "pc-regression", "pi-system"],
        )

    def test_the_programs_of_the_pi_are_those_its_build_puts_into_the_image(self):
        build = (Path(__file__).resolve().parents[1] / "kernel/arm/rust/build.py").read_text(encoding="utf-8")
        names = ast.literal_eval(re.search(r"names = (\[[^\]]*?), \*extra\]", build)[1] + "]")
        self.assertEqual(PI_PROGRAMS, set(names) | {"testmodule"})

    def test_fetch_selects_its_optional_pi_build_without_the_normal_system_image(self):
        self.assertNotIn("fetch", PI_PROGRAMS)
        self.assertEqual(
            select(["programs/fetch/src/main.rs"]),
            ["docs", "unit", "pc-build", "pi-build", "pc-http"],
        )

    def test_a_program_of_the_tablet_is_built_for_it(self):
        build = (Path(__file__).resolve().parents[1] / "kernel/arm/tab/build.py").read_text(encoding="utf-8")
        names = ast.literal_eval(re.search(r"extra=(\([^)]*\))", build)[1])
        self.assertEqual(TABLET_PROGRAMS, set(names))
        self.assertEqual(select(["programs/desktop/src/main.rs"]), ["docs", "unit", "pc-build", "pi-build"])
        self.assertEqual(select(["programs/explorer/src/main.rs"]), ["docs", "unit", "pc-build", "pi-build"])
        self.assertEqual(select(["programs/control-panel/src/main.rs"]), ["docs", "unit", "pc-build", "pi-build"])
        self.assertEqual(select(["programs/desktop-common/src/lib.rs"]), ["docs", "unit", "pc-build", "pi-build"])

    def test_an_unknown_path_runs_everything(self):
        for path in ("Makefile", ".github/workflows/tests.yml", "tools/run_tests.sh", "new/file",
                     ".github/skills/mantos-checks/classify.py", ".github/skills/mantos-checks/results.sh"):
            self.assertEqual(select([path, "README.md"]), ALL, path)


if __name__ == "__main__":
    unittest.main()
