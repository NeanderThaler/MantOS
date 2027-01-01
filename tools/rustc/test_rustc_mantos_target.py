import json
import tempfile
import unittest
from pathlib import Path

import rustc_mantos_target


class MantosTargetPatchTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        spec = self.root / "compiler/rustc_target/src/spec/mod.rs"
        spec.parent.mkdir(parents=True)
        spec.write_text(
            "pub enum Os {\n"
            "        Managarm = \"managarm\",\n"
            "        Motor = \"motor\",\n"
            "}\n"
            "supported_targets! {\n"
            "    (\"x86_64-unknown-none\", x86_64_unknown_none),\n"
            "}\n",
            encoding="utf-8",
        )
        consistency = self.root / "compiler/rustc_target/src/spec/consistency.rs"
        consistency.write_text(
            "            if self.position_independent_executables {\n"
            "                check_eq!(\n"
            "                    self.relocation_model,\n"
            "                    RelocModel::Pic,\n"
            "                    \"targets that support position-independent executables must use the `pic` relocation model\"\n"
            "                );\n"
            "            }\n",
            encoding="utf-8",
        )

    def tearDown(self):
        self.temporary.cleanup()

    def test_registers_builtin_target_and_mantos_os(self):
        changed = rustc_mantos_target.apply(self.root)
        spec = self.root / "compiler/rustc_target/src/spec/mod.rs"
        text = spec.read_text(encoding="utf-8")

        self.assertIn('Mantos = "mantos"', text)
        self.assertIn(
            '("x86_64-unknown-mantos", x86_64_unknown_mantos)', text
        )
        target = self.root / "compiler/rustc_target/src/spec/targets/x86_64_unknown_mantos.rs"
        source = target.read_text(encoding="utf-8")
        self.assertIn('llvm_target: "x86_64-unknown-mantos"', source)
        self.assertIn("os: crate::spec::Os::Mantos", source)
        self.assertNotIn("RustcAbi::Softfloat", source)
        self.assertIn('"-mmx,+sse,+sse2,-sse3,-ssse3,-sse4.1,-sse4.2,-avx,-avx2"', source)
        self.assertIn("relocation_model: RelocModel::Static", source)
        self.assertIn("panic_strategy: PanicStrategy::Unwind", source)
        self.assertIn(
            "self.position_independent_executables && self.os != Os::Mantos",
            (self.root / "compiler/rustc_target/src/spec/consistency.rs")
            .read_text(encoding="utf-8"),
        )
        self.assertEqual(
            changed,
            [
                Path("compiler/rustc_target/src/spec/mod.rs"),
                Path("compiler/rustc_target/src/spec/consistency.rs"),
                Path(
                    "compiler/rustc_target/src/spec/targets/"
                    "x86_64_unknown_mantos.rs"
                ),
            ],
        )

    def test_json_target_uses_the_same_sse2_abi(self):
        target = Path(__file__).resolve().parents[1] / "std" / "x86_64-unknown-mantos.json"
        spec = json.loads(target.read_text(encoding="utf-8"))
        self.assertEqual(
            spec["features"],
            "-mmx,+sse,+sse2,-sse3,-ssse3,-sse4.1,-sse4.2,-avx,-avx2",
        )
        self.assertNotIn("rustc-abi", spec)
        self.assertNotIn("soft-float", spec["features"])

    def test_rejects_unexpected_pinned_source(self):
        spec = self.root / "compiler/rustc_target/src/spec/mod.rs"
        spec.write_text("pub enum Os {}\n", encoding="utf-8")
        with self.assertRaisesRegex(RuntimeError, "pinned source"):
            rustc_mantos_target.apply(self.root)


if __name__ == "__main__":
    unittest.main()
