import importlib.util
import shutil
import tempfile
import unittest
from pathlib import Path


MODULE = Path(__file__).with_name("refresh_patch.py")
SPEC = importlib.util.spec_from_file_location("refresh_patch_under_test", MODULE)
refresh = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(refresh)


class RefreshPatchTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.base = Path(self.temporary.name)
        self.repository = self.base / "repository"
        (self.repository / "programs/sdk/src").mkdir(parents=True)
        (self.repository / "kernel/shared/src/net").mkdir(parents=True)
        (self.repository / "programs/sdk/src/heap.rs").write_text("heap\n")
        (self.repository / "kernel/shared/src/net/dns.rs").write_text("dns\n")
        self.source = self.base / "source"
        (self.source / "std").mkdir(parents=True)
        (self.source / "std/lib.rs").write_text("upstream\n")
        self.patched = self.base / "patched"
        shutil.copytree(self.source, self.patched)
        (self.patched / "std/lib.rs").write_text("mantos\n")
        (self.patched / "std/mantos.rs").write_text("new platform\n")

    def tearDown(self):
        self.temporary.cleanup()

    def test_generated_patch_is_deterministic_and_excludes_support_files(self):
        first = refresh.generate_patch(
            self.source, self.patched, repository=self.repository
        )
        second = refresh.generate_patch(
            self.source, self.patched, repository=self.repository
        )
        self.assertEqual(first, second)
        self.assertIn("library/std/lib.rs", first)
        self.assertIn("+mantos", first)
        self.assertIn("library/std/mantos.rs", first)
        self.assertNotIn("library/std/sys/alloc/mantos/mantos_heap.rs", first)
        self.assertNotIn("library/std/sys/net/connection/mantos/mantos_dns_codec.rs", first)
        self.assertNotIn("2026-", first)

    def test_generated_patch_reproduces_the_patched_tree(self):
        generated = refresh.generate_patch(
            self.source, self.patched, repository=self.repository
        )
        patch = self.base / "generated.patch"
        patch.write_text(generated)
        destination = self.base / "result"
        refresh.patch_tree(self.source, patch, self.repository, destination)
        self.assertEqual(
            refresh.source_files(self.patched), refresh.source_files(destination)
        )

    def test_old_patch_must_apply_before_automatic_regeneration(self):
        old_patch = self.base / "old.patch"
        old_patch.write_text(
            "--- library-original/std/lib.rs\t1970-01-01 00:00:00 +0000\n"
            "+++ library/std/lib.rs\t1970-01-01 00:00:00 +0000\n"
            "@@ -1 +1 @@\n-upstream\n+changed\n"
        )
        changed_source = self.base / "changed-source"
        shutil.copytree(self.source, changed_source)
        (changed_source / "std/lib.rs").write_text("different upstream\n")
        with self.assertRaisesRegex(RuntimeError, "does not apply"):
            refresh.generate_patch(
                changed_source,
                repository=self.repository,
                patch=old_patch,
            )


if __name__ == "__main__":
    unittest.main()
