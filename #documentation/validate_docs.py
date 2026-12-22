from pathlib import Path
from html.parser import HTMLParser
import re

from viewer import docs_service

root = Path(__file__).resolve().parent
names = sorted(path.relative_to(root).as_posix() for path in root.rglob("*.md")
               if path.relative_to(root).parts[0] != "viewer"
               and not any(part.startswith(".") for part in path.relative_to(root).parts))
errors = []

for name in names:
    path = root / name
    text = path.read_text(encoding="utf-8")
    for target in re.findall(r"\[[^\]]+\]\(([^)]+)\)", text):
        if target.startswith(("http://", "https://", "#")):
            continue
        # The ignored disk image is intentionally not part of a clean checkout.
        known_missing_image = name == "executables.md" and target == "../mantoshdd.img"
        target = target.split("#", 1)[0]
        if target and not known_missing_image and not (path.parent / target).resolve().exists():
            errors.append(f"{name}: missing {target}")

class ViewerParser(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.append(attrs["id"])
        asset = attrs.get("src") or attrs.get("href", "")
        if asset.startswith("/assets/") and not (root / "viewer" / asset[8:]).is_file():
            errors.append(f"missing viewer asset: {asset}")

viewer_text = (root / "viewer" / "viewer.html").read_text(encoding="utf-8")
parser = ViewerParser()
parser.feed(viewer_text)
if len(parser.ids) != len(set(parser.ids)):
    errors.append("viewer contains duplicate HTML IDs")

pages = docs_service.documents()
if sorted(page["file"] for page in pages.values()) != names:
    errors.append("dynamic viewer catalog does not match Markdown files")
for name in docs_service.CURATED.keys() - set(names):
    errors.append(f"missing curated document: {name}")
for doc_id in pages:
    article = ViewerParser()
    article.feed(docs_service.document_payload(doc_id, pages)["html"])
    if len(article.ids) != len(set(article.ids)):
        errors.append(f"{doc_id}: duplicate section IDs")

if errors:
    raise SystemExit("\n".join(errors))
print(f"Validated {len(names)} Markdown documents, local links, and viewer.html")
