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
import time

VIEWER_DIR = Path(__file__).resolve().parent
BASE_DIR = VIEWER_DIR.parent
REPO_ROOT = BASE_DIR.parent
# Reading order and short sidebar labels. Other Markdown files appear automatically.
SECTIONS = {
    "": {"index": "Overview"},
    "System": {
        "architecture": "Architecture",
        "process": "Processes and threads",
        "executables": "Executables",
        "network": "Network",
        "graphics": "Graphics",
        "syscalls": "System calls",
        "messages": "Services and shared memory",
        "modules": "Program modules",
        "settings": "Settings",
        "implementation": "Features and limitations",
    },
    "PC": {
        "boot": "Boot process",
        "pre-kernel": "Pre-kernel",
        "kernel": "64-bit kernel",
        "drivers": "Drivers",
    },
    "Raspberry Pi": {
        "raspberry-pi": "Hardware and board runs",
        "st7789-display": "Small display",
    },
    "Galaxy Tab S": {
        "galaxy-tab": "Hardware and tablet runs",
    },
    "Programs": {
        "programs/index": "Program guides",
        "programs/desktop": "Desktop",
        "programs/msh": "MantOS Shell",
        "programs/console": "Console",
        "programs/top": "Process monitor",
        "programs/taskmanager": "Task Manager",
        "programs/control-panel": "Control Panel",
        "programs/status": "Status display",
    },
    "Programs/Examples and tests": {
        "programs/hello": "Hello",
        "programs/parent": "Parent process test",
        "programs/worker": "Worker process test",
        "programs/messages": "Messages and shared memory",
        "programs/testmodule": "Test module",
    },
    "Programs/Network services": {
        "programs/webserver": "Webserver",
        "programs/reverseproxy": "Reverse proxy",
        "programs/telnetd": "Telnetd",
        "programs/passwd": "Passwd",
        "programs/fileserver": "File server",
        "programs/nslookup": "nslookup",
        "programs/ping": "ping",
        "programs/fetch": "fetch",
    },
    "Programs/Development tools": {
        "programs/mrustc": "Rust-subset compiler",
        "programs/sdk": "User-program SDK",
    },
    "Plans": {
        "roadmap": "Roadmap",
        "runtime-module-updates": "Kernel modules",
        "msh-mcp-plan": "msh over MCP",
        "rust-plan": "Rust on MantOS",
        "std": "Standard library trial",
    },
}
CURATED = {key + ".md": (section, title) for section, pages in SECTIONS.items() for key, title in pages.items()}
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


def document_id(filename):
    stem = filename[:-3]
    if filename in CURATED:
        return stem.replace("/", "-")
    # Distinguish paths such as a/b-c.md and a-b/c.md, even after adding new pages.
    return slug(stem) + "-" + hashlib.sha256(filename.encode()).hexdigest()[:8]


def documents():
    paths = {}
    for path in BASE_DIR.rglob("*.md"):
        relative = path.relative_to(BASE_DIR)
        if relative.parts[0] == "viewer" or any(part.startswith(".") for part in relative.parts):
            continue
        if path.is_file() and path.resolve() == path:
            paths[relative.as_posix()] = path

    pages = {}
    for filename in [*CURATED, *sorted(paths.keys() - CURATED.keys())]:
        if filename not in paths:
            continue
        path = paths[filename]
        try:
            data = path.read_bytes()
        except FileNotFoundError:
            continue  # An editor can replace a file between discovery and read.
        if filename in CURATED:
            section, title = CURATED[filename]
            folders = section.split("/") if section else []
        else:
            folders = [part.replace("-", " ").replace("_", " ").title()
                       for part in path.relative_to(BASE_DIR).parts[:-1]] or ["Other guides"]
            heading = re.search(r"^#\s+(.+)$", data.decode("utf-8"), re.MULTILINE)
            title = heading[1].strip() if heading else path.stem
        doc_id = document_id(filename)
        pages[doc_id] = {"id": doc_id, "title": title, "file": filename, "folders": folders,
                         "version": hashlib.sha256(data).hexdigest()}
    return pages


def cells(line):
    return [cell.strip() for cell in line.strip().strip("|").split("|")]


def link_url(target, source_filename=None):
    target = target.replace("&amp;", "&")
    if target.startswith(("http://", "https://", "mailto:")):
        return target
    path, separator, fragment = target.partition("#")
    base_dir = (BASE_DIR / source_filename).parent if source_filename else BASE_DIR
    candidate = (base_dir / unquote(path)).resolve() if path else BASE_DIR / (source_filename or "index.md")
    try:
        relative = candidate.relative_to(REPO_ROOT)
    except ValueError:
        return target
    try:
        docs_relative = candidate.relative_to(BASE_DIR).as_posix()
    except ValueError:
        docs_relative = None
    if docs_relative and candidate.suffix == ".md":
        url = "/#" + document_id(docs_relative)
    elif candidate == VIEWER_DIR / "viewer.html":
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


def headings(lines):
    fenced = False
    used_ids = set()
    for index, line in enumerate(lines):
        if line.startswith("```"):
            fenced = not fenced
        match = re.match(r"^(#{1,6})\s+(.*)$", line)
        if fenced or not match:
            continue
        title = match[2].strip()
        base = anchor = slug(title)
        suffix = 1
        while anchor in used_ids:
            anchor = f"{base}-{suffix}"
            suffix += 1
        used_ids.add(anchor)
        yield index, (len(match[1]), title, anchor)


def markdown_to_html(source, doc_id, source_filename):
    lines = source.splitlines()
    output = []
    sections = dict(headings(lines))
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

        if i in sections:
            level, title, anchor = sections[i]
            output.append(
                '<h%d id="%s-%s">%s</h%d>'
                % (level, doc_id, anchor, inline(title, source_filename), level)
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


def document_version(pages):
    return hashlib.sha256(json.dumps(pages).encode()).hexdigest()


def document_payload(doc_id, pages=None):
    page = (documents() if pages is None else pages)[doc_id]
    filename = page["file"]
    source = (BASE_DIR / filename).read_text(encoding="utf-8")
    return {
        "id": doc_id,
        "title": page["title"],
        "html": markdown_to_html(source, doc_id, filename),
    }


def search_documents(query):
    query = query.strip().lower()
    if not query:
        return []
    results = []
    for doc_id, page in documents().items():
        text = (BASE_DIR / page["file"]).read_text(encoding="utf-8")
        index = text.lower().find(query)
        title_match = query in page["title"].lower() or query in page["file"].lower()
        if index < 0 and not title_match:
            continue
        if title_match:
            index = 0
        start = max(0, index - 70)
        end = min(len(text), index + len(query) + 150)
        snippet = re.sub(r"\s+", " ", text[start:end]).strip()
        anchor = ""
        line = text.count("\n", 0, index)
        for number, (level, _, section) in headings(text.splitlines()):
            if number > line:
                break
            anchor = section if level > 1 else ""
        results.append({"id": doc_id, "title": page["title"], "snippet": snippet,
                        "titleMatch": title_match, "anchor": anchor})
    return sorted(results, key=lambda item: not item["titleMatch"])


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

        if getattr(self.server, "showcase", False):
            if path in ("/", "/status/", "/status"):
                site = (REPO_ROOT / "www" / "index.html").read_bytes()
                self.send_bytes(site.replace(b'<html lang="en">', b'<html lang="en" data-preview>'),
                                "text/html; charset=utf-8")
                return
            if path == "/api/status":
                # Preview fixture only. The guest uses its own system counters.
                sample = int(time.monotonic() // 5)
                self.send_json({
                    "model": "Raspberry Pi 1 B+", "cpu": "ARM1176JZF-S", "arch": "ARMv6",
                    "cores": 1, "mhz": 700, "uptime": 7200 + sample * 5, "processes": 12,
                    "total": 512 << 20, "used": (184 + sample % 12) << 20,
                    "cpuPercent": (12, 19, 14, 33, 24, 17)[sample % 6],
                })
                return
            if path == "/docs/":
                path = "/viewer.html"

        if path in ("/", "/viewer.html"):
            self.send_file(VIEWER_DIR / "viewer.html", "text/html; charset=utf-8")
            return
        if path == "/api/health":
            self.send_json({"status": "ok"})
            return
        if path == "/api/documents":
            pages = documents()
            self.send_json({
                "version": document_version(pages),
                "documents": list(pages.values()),
            })
            return
        if path == "/api/search":
            query = parse_qs(parsed.query).get("q", [""])[0]
            self.send_json({"results": search_documents(query)})
            return

        match = re.fullmatch(r"/api/documents/([a-z0-9-]+)", path)
        if match:
            pages = documents()
            if match[1] not in pages:
                self.send_error(404, "Document not found")
                return
            self.send_json(document_payload(match[1], pages))
            return

        if path in ("/assets/viewer.js", "/assets/viewer.css"):
            mime = "text/css" if path.endswith(".css") else "application/javascript"
            self.send_file(VIEWER_DIR / path.split("/")[-1], mime + "; charset=utf-8")
            return
        if path == "/assets/mermaid.min.js":
            self.send_file(VIEWER_DIR / "mermaid.min.js", "application/javascript; charset=utf-8", "public, max-age=3600")
            return
        if path == "/assets/mermaid.LICENSE":
            self.send_file(VIEWER_DIR / "mermaid.LICENSE", "text/plain; charset=utf-8")
            return

        match = re.fullmatch(r"/docs/(.+\.md)", path)
        if match and any(page["file"] == match[1] for page in documents().values()):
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
    parser.add_argument("--showcase", action="store_true", help="preview the website with this viewer at /docs/")
    args = parser.parse_args()
    if args.showcase and args.host != "127.0.0.1":
        parser.error("The showcase preview is local only")
    server = ThreadingHTTPServer((args.host, args.port), DocumentationHandler)
    server.showcase = args.showcase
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
