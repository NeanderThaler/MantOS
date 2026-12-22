import json
import tempfile
import threading
import unittest
from http.client import HTTPConnection
from pathlib import Path
from unittest.mock import patch

import docs_service


def temporary_directory():
    return tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent)


def http_get(port, path):
    connection = HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request("GET", path)
        response = connection.getresponse()
        return response.status, response.getheader("Cache-Control"), response.read()
    finally:
        connection.close()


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


class CuratedDocumentTests(unittest.TestCase):
    def test_module_abi_is_in_system_after_syscalls(self):
        with temporary_directory() as directory, patch.multiple(
            docs_service,
            BASE_DIR=Path(directory).resolve(),
            REPO_ROOT=Path(directory).resolve().parent,
        ):
            root = docs_service.BASE_DIR
            (root / "syscalls.md").write_text("# Syscalls", encoding="utf-8")
            (root / "module-abi.md").write_text("# Module ABI", encoding="utf-8")

            pages = docs_service.documents()
            self.assertEqual(list(pages), ["syscalls", "module-abi"])
            self.assertEqual(pages["module-abi"]["file"], "module-abi.md")
            self.assertEqual(pages["module-abi"]["title"], "Module ABI")
            self.assertEqual(pages["module-abi"]["folders"], ["System"])

    def test_pre_kernel_is_in_system_between_boot_and_kernel(self):
        with temporary_directory() as directory, patch.multiple(
            docs_service,
            BASE_DIR=Path(directory).resolve(),
            REPO_ROOT=Path(directory).resolve().parent,
        ):
            root = docs_service.BASE_DIR
            (root / "boot.md").write_text("# Boot", encoding="utf-8")
            (root / "pre-kernel.md").write_text("# Pre-kernel", encoding="utf-8")
            (root / "kernel.md").write_text("# Kernel", encoding="utf-8")

            pages = docs_service.documents()
            self.assertEqual(list(pages), ["boot", "pre-kernel", "kernel"])
            self.assertEqual(pages["pre-kernel"]["file"], "pre-kernel.md")
            self.assertEqual(pages["pre-kernel"]["title"], "Pre-kernel")
            self.assertEqual(pages["pre-kernel"]["folders"], ["System"])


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


class LiveDocumentTests(unittest.TestCase):
    def test_content_edit_changes_version_and_rendered_payload(self):
        with temporary_directory() as directory, patch.object(
            docs_service, "BASE_DIR", Path(directory).resolve()
        ):
            markdown = docs_service.BASE_DIR / "index.md"
            markdown.write_text("# Home\n\nfirst", encoding="utf-8")
            pages = docs_service.documents()
            first_version = docs_service.document_version(pages)
            first = docs_service.document_payload("index", pages)
            self.assertIn("first", first["html"])

            markdown.write_text("# Home\n\nsecond", encoding="utf-8")
            pages = docs_service.documents()
            second = docs_service.document_payload("index", pages)
            self.assertNotEqual(first_version, docs_service.document_version(pages))
            self.assertNotEqual(first["html"], second["html"])
            self.assertIn("second", second["html"])
            self.assertNotIn("first", second["html"])

    def test_new_and_removed_documents_are_discovered_without_restart(self):
        with temporary_directory() as directory, patch.multiple(
            docs_service,
            BASE_DIR=Path(directory).resolve(),
            REPO_ROOT=Path(directory).resolve().parent,
        ):
            (docs_service.BASE_DIR / "index.md").write_text("# Home", encoding="utf-8")
            initial = docs_service.documents()
            self.assertEqual(set(initial), {"index"})

            added = docs_service.BASE_DIR / "guides" / "new-page.md"
            added.parent.mkdir()
            added.write_text("# New page", encoding="utf-8")
            pages = docs_service.documents()
            added_id = docs_service.document_id("guides/new-page.md")
            self.assertEqual(set(pages), {"index", added_id})
            self.assertIn("New page", docs_service.document_payload(added_id, pages)["html"])

            added.unlink()
            self.assertEqual(set(docs_service.documents()), {"index"})


class DocumentationHandlerTests(unittest.TestCase):
    def setUp(self):
        self.directory = temporary_directory()
        root = Path(self.directory.name).resolve()
        self.patches = patch.multiple(docs_service, BASE_DIR=root, REPO_ROOT=root.parent)
        self.patches.start()
        (root / "index.md").write_text("# Home\n\nfirst", encoding="utf-8")
        self.server = docs_service.ThreadingHTTPServer(("127.0.0.1", 0), docs_service.DocumentationHandler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.port = self.server.server_address[1]

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        self.patches.stop()
        self.directory.cleanup()

    def test_http_polling_observes_content_edits_and_document_discovery(self):
        status, cache, body = http_get(self.port, "/api/documents")
        self.assertEqual(status, 200)
        self.assertEqual(cache, "no-store")
        first = json.loads(body)
        self.assertEqual([page["file"] for page in first["documents"]], ["index.md"])

        status, cache, body = http_get(self.port, "/api/documents/index")
        self.assertEqual((status, cache), (200, "no-store"))
        self.assertIn("first", json.loads(body)["html"])

        (docs_service.BASE_DIR / "index.md").write_text("# Home\n\nsecond", encoding="utf-8")
        status, _, body = http_get(self.port, "/api/documents")
        second = json.loads(body)
        self.assertEqual(status, 200)
        self.assertNotEqual(first["version"], second["version"])
        status, _, body = http_get(self.port, "/api/documents/index")
        self.assertIn("second", json.loads(body)["html"])

        added = docs_service.BASE_DIR / "new-guide.md"
        added.write_text("# Added", encoding="utf-8")
        status, _, body = http_get(self.port, "/api/documents")
        discovered = json.loads(body)
        self.assertEqual(status, 200)
        self.assertNotEqual(second["version"], discovered["version"])
        self.assertEqual({page["file"] for page in discovered["documents"]}, {"index.md", "new-guide.md"})
        added_id = next(page["id"] for page in discovered["documents"] if page["file"] == "new-guide.md")
        status, _, body = http_get(self.port, "/api/documents/" + added_id)
        self.assertEqual(status, 200)
        self.assertIn("Added", json.loads(body)["html"])

        added.unlink()
        status, _, body = http_get(self.port, "/api/documents")
        removed = json.loads(body)
        self.assertEqual(status, 200)
        self.assertEqual({page["file"] for page in removed["documents"]}, {"index.md"})
        self.assertNotEqual(discovered["version"], removed["version"])
        status, _, _ = http_get(self.port, "/api/documents/" + added_id)
        self.assertEqual(status, 404)


if __name__ == "__main__":
    unittest.main()
