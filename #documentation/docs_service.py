#!/usr/bin/env python3
"""Serve MantOS documentation as Markdown rendered on demand."""

import hashlib
from html import escape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, quote, unquote, urlsplit
import argparse
import json
import re

BASE_DIR = Path(__file__).resolve().parent
REPO_ROOT = BASE_DIR.parent
DOCS = (
    ("index", "Overview", "index.md"),
    ("architecture", "Architecture", "architecture.md"),
    ("kernel", "Kernel", "kernel.md"),
    ("drivers", "Drivers", "drivers.md"),
    ("boot", "Boot process", "boot.md"),
    ("implementation", "Features and limitations", "implementation.md"),
    ("plan", "64-bit kernel plan", "plan.md"),
    ("process", "Processes and multithreading plan", "process.md"),
    ("executables", "Executables and user-program ABI plan", "executables.md"),
    ("network", "Networking plan", "network.md"),
    ("graphics", "Graphics and window manager plan", "graphics.md"),
    ("window-manager", "Multiple-shell window manager plan", "window-manager-plan.md"),
    ("programs-index", "Programs", "programs/index.md"),
    ("programs-desktop", "Desktop", "programs/desktop.md"),
    ("programs-hello", "Hello", "programs/hello.md"),
    ("programs-msh", "MantOS Shell", "programs/msh.md"),
    ("programs-parent", "Parent process test", "programs/parent.md"),
    ("programs-worker", "Worker process test", "programs/worker.md"),
    ("programs-top", "Process monitor", "programs/top.md"),
    ("programs-webserver", "Webserver", "programs/webserver.md"),
    ("programs-telnetd", "Telnetd", "programs/telnetd.md"),
    ("programs-mrustc", "Rust-subset compiler", "programs/mrustc.md"),
    ("programs-sdk", "User-program SDK", "programs/sdk.md"),
)
DOC_BY_ID = {doc_id: (title, filename) for doc_id, title, filename in DOCS}
DOC_BY_FILENAME = {filename: (doc_id, title) for doc_id, title, filename in DOCS}
SAFE_SUFFIXES = {".md", ".txt", ".asm", ".cpp", ".h", ".c", ".py", ".rs", ".sh", ".cfg", ".json", ".toml", ".yaml", ".yml"}
SAFE_FILENAMES = {"Makefile", "bochs.cfg"}


def is_safe_path(path):
    relative = path.relative_to(REPO_ROOT)
    if any(part.startswith(".") for part in relative.parts):
        return False
    if path.is_dir():
        return True
    return path.name in SAFE_FILENAMES or path.suffix.lower() in SAFE_SUFFIXES


def slug(text):
    value = re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")
    return value or "section"


def cells(line):
    return [cell.strip() for cell in line.strip().strip("|").split("|")]


def link_url(target, source_filename=None):
    target = target.replace("&amp;", "&")
    if target.startswith(("http://", "https://", "mailto:", "#")):
        return target
    path, separator, fragment = target.partition("#")
    if not path:
        return target
    base_dir = (BASE_DIR / source_filename).parent if source_filename else BASE_DIR
    candidate = (base_dir / path).resolve()
    try:
        relative = candidate.relative_to(REPO_ROOT)
    except ValueError:
        return target
    try:
        docs_relative = candidate.relative_to(BASE_DIR).as_posix()
    except ValueError:
        docs_relative = None
    if docs_relative in DOC_BY_FILENAME:
        doc_id = DOC_BY_FILENAME[docs_relative][0]
        url = "/#" + doc_id
    elif candidate.parent == BASE_DIR and candidate.suffix == ".md":
        url = "/docs/" + quote(candidate.name)
    elif candidate.parent == BASE_DIR and candidate.name == "viewer.html":
        url = "/"
    else:
        url = "/files/" + quote(relative.as_posix(), safe="/")
    if separator:
        url += "#" + fragment
    return url


def inline(text, source_filename=None):
    text = escape(text, quote=False)
    text = re.sub(r"`([^`]+)`", r"<code>\1</code>", text)

    def replace_link(match):
        label, target = match.groups()
        return '<a href="%s">%s</a>' % (escape(link_url(target, source_filename), quote=True), label)

    text = re.sub(r"\[([^\]]+)\]\(([^)]+)\)", replace_link, text)
    return re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", text)


def is_separator(line):
    if not line.strip().startswith("|"):
        return False
    return all(re.fullmatch(r":?-{3,}:?", cell.replace(" ", "")) for cell in cells(line))


def markdown_to_html(source, doc_id, source_filename=None):
    if source_filename is None:
        source_filename = DOC_BY_ID.get(doc_id, (None, doc_id + ".md"))[1]
    lines = source.splitlines()
    output = []
    i = 0

    def special(index):
        line = lines[index]
        return (
            line.startswith("```")
            or re.match(r"^#{1,6}\s+", line)
            or line.strip().startswith("|")
            or re.match(r"^\s*[-*]\s+", line)
            or re.match(r"^\s*\d+\.\s+", line)
        )

    while i < len(lines):
        line = lines[i]
        if not line.strip():
            i += 1
            continue

        if line.startswith("```"):
            language = line[3:].strip() or "text"
            i += 1
            code = []
            while i < len(lines) and not lines[i].startswith("```"):
                code.append(lines[i])
                i += 1
            i += 1
            if language == "mermaid":
                output.append(
                    '<figure class="diagram">'
                    '<div class="diagram-toolbar" aria-label="Diagram controls">'
                    '<button type="button" data-zoom="out" aria-label="Zoom out">−</button>'
                    '<button type="button" data-zoom="in" aria-label="Zoom in">+</button>'
                    '<button type="button" data-zoom="reset">Reset</button>'
                    '<button type="button" data-enlarge>Enlarge</button>'
                    '<span class="zoom-label">100%%</span>'
                    '</div>'
                    '<div class="diagram-viewport"><div class="diagram-canvas" data-scale="1">'
                    '<pre class="mermaid">%s</pre></div></div>'
                    '<figcaption>Mermaid diagram</figcaption></figure>'
                    % escape("\n".join(code))
                )
            else:
                output.append(
                    '<pre><code class="language-%s">%s</code></pre>'
                    % (escape(language), escape("\n".join(code)))
                )
            continue

        heading = re.match(r"^(#{1,6})\s+(.*)$", line)
        if heading:
            level = len(heading.group(1))
            title = heading.group(2).strip()
            output.append(
                '<h%d id="%s-%s">%s</h%d>'
                % (level, doc_id, slug(title), inline(title, source_filename), level)
            )
            i += 1
            continue

        if line.strip().startswith("|") and i + 1 < len(lines) and is_separator(lines[i + 1]):
            headers = cells(line)
            i += 2
            rows = []
            while i < len(lines) and lines[i].strip().startswith("|"):
                rows.append(cells(lines[i]))
                i += 1
            html = ["<table><thead><tr>"]
            html.extend("<th>%s</th>" % inline(cell, source_filename) for cell in headers)
            html.append("</tr></thead><tbody>")
            for row in rows:
                html.append("<tr>")
                html.extend("<td>%s</td>" % inline(cell, source_filename) for cell in row)
                html.append("</tr>")
            html.append("</tbody></table>")
            output.append("".join(html))
            continue

        if re.match(r"^\s*[-*]\s+", line):
            items = []
            while i < len(lines) and re.match(r"^\s*[-*]\s+", lines[i]):
                items.append(re.sub(r"^\s*[-*]\s+", "", lines[i]))
                i += 1
            output.append("<ul>" + "".join("<li>%s</li>" % inline(item, source_filename) for item in items) + "</ul>")
            continue

        if re.match(r"^\s*\d+\.\s+", line):
            items = []
            while i < len(lines) and re.match(r"^\s*\d+\.\s+", lines[i]):
                items.append(re.sub(r"^\s*\d+\.\s+", "", lines[i]))
                i += 1
            output.append("<ol>" + "".join("<li>%s</li>" % inline(item, source_filename) for item in items) + "</ol>")
            continue

        paragraph = [line.strip()]
        i += 1
        while i < len(lines) and lines[i].strip() and not special(i):
            paragraph.append(lines[i].strip())
            i += 1
        output.append("<p>%s</p>" % inline(" ".join(paragraph), source_filename))

    return "\n".join(output)


def document_version():
    digest = hashlib.sha256()
    for doc_id, _, filename in DOCS:
        digest.update(doc_id.encode("utf-8"))
        digest.update(b"\0")
        try:
            data = (BASE_DIR / filename).read_bytes()
        except OSError:
            digest.update(b"<missing>")
        else:
            digest.update(data)
        digest.update(b"\0")
    return digest.hexdigest()


def document_payload(doc_id):
    title, filename = DOC_BY_ID[doc_id]
    source = (BASE_DIR / filename).read_text(encoding="utf-8")
    return {
        "id": doc_id,
        "title": title,
        "html": markdown_to_html(source, doc_id, filename),
    }


def search_documents(query):
    query = query.strip().lower()
    if not query:
        return []
    results = []
    for doc_id, title, filename in DOCS:
        text = (BASE_DIR / filename).read_text(encoding="utf-8")
        index = text.lower().find(query)
        if index < 0:
            continue
        start = max(0, index - 70)
        end = min(len(text), index + len(query) + 150)
        snippet = re.sub(r"\s+", " ", text[start:end]).strip()
        results.append({"id": doc_id, "title": title, "snippet": snippet})
    return results


def repo_file(relative_path):
    candidate = (REPO_ROOT / relative_path).resolve()
    try:
        candidate.relative_to(REPO_ROOT)
    except ValueError:
        return None
    return candidate if is_safe_path(candidate) else None


class DocumentationHandler(BaseHTTPRequestHandler):
    server_version = "MantOSDocs/1.0"

    def send_bytes(self, data, content_type, cache="no-store"):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", cache)
        self.end_headers()
        self.wfile.write(data)

    def send_json(self, value):
        self.send_bytes(json.dumps(value).encode("utf-8"), "application/json; charset=utf-8")

    def send_file(self, path, content_type, cache="no-store"):
        try:
            data = path.read_bytes()
        except (FileNotFoundError, IsADirectoryError, PermissionError):
            self.send_error(404, "File not found")
            return
        self.send_bytes(data, content_type, cache)

    def send_directory(self, path):
        try:
            entries = sorted(path.iterdir(), key=lambda entry: entry.name.lower())
        except (FileNotFoundError, PermissionError):
            self.send_error(404, "Directory not found")
            return
        rows = []
        for entry in entries:
            if not is_safe_path(entry):
                continue
            relative = entry.relative_to(REPO_ROOT).as_posix()
            suffix = "/" if entry.is_dir() else ""
            href = "/files/" + quote(relative, safe="/") + suffix
            rows.append('<li><a href="%s">%s</a></li>' % (escape(href, quote=True), escape(entry.name + suffix)))
        html = "<!doctype html><title>MantOS files</title><h1>%s</h1><ul>%s</ul>" % (
            escape(path.relative_to(REPO_ROOT).as_posix()), "".join(rows)
        )
        self.send_bytes(html.encode("utf-8"), "text/html; charset=utf-8")

    def do_GET(self):
        parsed = urlsplit(self.path)
        path = unquote(parsed.path)

        if path in ("/", "/viewer.html"):
            self.send_file(BASE_DIR / "viewer.html", "text/html; charset=utf-8")
            return
        if path == "/api/health":
            self.send_json({"status": "ok"})
            return
        if path == "/api/documents":
            self.send_json({
                "version": document_version(),
                "documents": [{"id": doc_id, "title": title, "file": filename} for doc_id, title, filename in DOCS],
            })
            return
        if path == "/api/search":
            query = parse_qs(parsed.query).get("q", [""])[0]
            self.send_json({"results": search_documents(query)})
            return

        match = re.fullmatch(r"/api/documents/([a-z0-9-]+)", path)
        if match and match.group(1) in DOC_BY_ID:
            self.send_json(document_payload(match.group(1)))
            return

        if path == "/assets/mermaid.min.js":
            self.send_file(BASE_DIR / "mermaid.min.js", "application/javascript; charset=utf-8", "public, max-age=3600")
            return
        if path == "/assets/mermaid.LICENSE":
            self.send_file(BASE_DIR / "mermaid.LICENSE", "text/plain; charset=utf-8")
            return

        match = re.fullmatch(r"/docs/(.+\.md)", path)
        if match and match.group(1) in DOC_BY_FILENAME:
            filename = match.group(1)
            self.send_file(BASE_DIR / filename, "text/markdown; charset=utf-8")
            return

        if path.startswith("/files/"):
            candidate = repo_file(path[len("/files/"):])
            if candidate is None:
                self.send_error(403, "Path outside repository")
            elif candidate.is_dir():
                self.send_directory(candidate)
            else:
                if candidate.suffix.lower() == ".md":
                    content_type = "text/markdown; charset=utf-8"
                elif candidate.suffix.lower() in {".txt", ".asm", ".cpp", ".h", ".c", ".py", ".sh", ".cfg"} or candidate.name == "Makefile":
                    content_type = "text/plain; charset=utf-8"
                else:
                    content_type = "application/octet-stream"
                self.send_file(candidate, content_type)
            return

        self.send_error(404, "Not found")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="127.0.0.1", help="address to bind (default: 127.0.0.1)")
    parser.add_argument("--port", type=int, default=8000, help="port to listen on (default: 8000)")
    args = parser.parse_args()
    server = ThreadingHTTPServer((args.host, args.port), DocumentationHandler)
    print("MantOS documentation: http://%s:%d/" % (args.host, args.port), flush=True)
    print("Press Ctrl+C to stop.", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
