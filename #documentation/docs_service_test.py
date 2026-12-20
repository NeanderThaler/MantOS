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
            documents = (("index", "Overview", "index.md"),)
            with patch.object(docs_service, "BASE_DIR", root), patch.object(
                docs_service, "DOCS", documents
            ):
                first = docs_service.document_version()
                self.assertEqual(first, docs_service.document_version())
                markdown.write_text("second", encoding="utf-8")
                self.assertNotEqual(first, docs_service.document_version())

    def test_missing_file_does_not_stop_change_detection(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            markdown = root / "index.md"
            documents = (("index", "Overview", "index.md"),)
            with patch.object(docs_service, "BASE_DIR", root), patch.object(
                docs_service, "DOCS", documents
            ):
                missing = docs_service.document_version()
                self.assertEqual(len(missing), 64)
                markdown.write_text("restored", encoding="utf-8")
                self.assertNotEqual(missing, docs_service.document_version())


if __name__ == "__main__":
    unittest.main()
