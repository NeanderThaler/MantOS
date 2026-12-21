import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import docs_service


class DocumentVersionTests(unittest.TestCase):
    def test_version_tracks_markdown_content(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            markdown = root / "index.md"
            markdown.write_text("first", encoding="utf-8")
            with patch.object(docs_service, "BASE_DIR", root):
                first = docs_service.document_version(docs_service.documents())
                self.assertEqual(first, docs_service.document_version(docs_service.documents()))
                markdown.write_text("second", encoding="utf-8")
                self.assertNotEqual(first, docs_service.document_version(docs_service.documents()))

    def test_missing_file_does_not_stop_change_detection(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            markdown = root / "index.md"
            with patch.object(docs_service, "BASE_DIR", root):
                missing = docs_service.document_version(docs_service.documents())
                markdown.write_text("restored", encoding="utf-8")
                self.assertNotEqual(missing, docs_service.document_version(docs_service.documents()))


class NestedDocumentTests(unittest.TestCase):
    def test_new_subfolders_are_discovered_and_removed_without_registration(self):
        with tempfile.TemporaryDirectory() as directory, patch.multiple(
            docs_service, BASE_DIR=Path(directory).resolve(), REPO_ROOT=Path(directory).resolve().parent
        ):
            root = docs_service.BASE_DIR
            guide = root / "programs" / "examples" / "hello world.md"
            guide.parent.mkdir(parents=True)
            guide.write_text("# Nested hello\n[Back](../../index.md)\n[Jump](#run)\n## Run", encoding="utf-8")
            (root / ".private.md").write_text("not a guide", encoding="utf-8")
            pages = docs_service.documents()
            [page] = pages.values()
            self.assertEqual(page["folders"], ["Programs", "Examples"])
            self.assertEqual(page["title"], "Nested hello")
            html = docs_service.document_payload(page["id"])["html"]
            self.assertIn('href="/#index"', html)
            self.assertIn(f'href="/#{page["id"]}#run"', html)
            self.assertEqual(docs_service.link_url("examples/hello%20world.md", "programs/index.md"),
                             "/#" + page["id"])
            guide.unlink()
            self.assertEqual(docs_service.documents(), {})

    def test_search_uses_the_same_unique_section_as_the_page(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(
            docs_service, "BASE_DIR", Path(directory).resolve()
        ):
            (docs_service.BASE_DIR / "index.md").write_text(
                "# Home\n## Example\n```\n## Example\n```\n## Example\nNeedle", encoding="utf-8"
            )
            [result] = docs_service.search_documents("needle")
            self.assertEqual(result["anchor"], "example-1")
            self.assertIn('id="index-example-1"', docs_service.document_payload("index")["html"])

    def test_links_are_resolved_from_the_nested_markdown_file(self):
        self.assertEqual(
            docs_service.link_url("desktop.md", "programs/index.md"),
            "/#programs-desktop",
        )
        self.assertEqual(
            docs_service.link_url("../graphics.md", "programs/desktop.md"),
            "/#graphics",
        )
        self.assertEqual(
            docs_service.link_url(
                "../../programs/desktop/src/main.rs", "programs/desktop.md"
            ),
            "/files/programs/desktop/src/main.rs",
        )

    def test_nested_document_payload_renders_internal_links(self):
        payload = docs_service.document_payload("programs-index")
        self.assertIn('href="/#programs-desktop"', payload["html"])
        self.assertIn('href="/files/programs/desktop/src/main.rs"', docs_service.document_payload("programs-desktop")["html"])


if __name__ == "__main__":
    unittest.main()
