from pathlib import Path
from html.parser import HTMLParser
import re

root = Path(__file__).resolve().parent
names = ["index", "architecture", "kernel", "drivers", "boot", "implementation", "plan", "process", "executables", "network", "graphics"]
errors = []

for name in names:
    path = root / (name + ".md")
    text = path.read_text(encoding="utf-8")
    for target in re.findall(r"\[[^\]]+\]\(([^)]+)\)", text):
        if target.startswith(("http://", "https://", "#")):
            continue
        target = target.split("#", 1)[0]
        if target and not (root / target).resolve().exists():
            errors.append(f"{name}.md: missing {target}")

class ViewerParser(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = []
        self.articles = 0
        self.nav_buttons = 0

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.append(attrs["id"])
        classes = attrs.get("class", "").split()
        if tag == "article" and "doc" in classes:
            self.articles += 1
        if tag == "button" and "nav-doc" in classes:
            self.nav_buttons += 1

viewer_text = (root / "viewer.html").read_text(encoding="utf-8")
parser = ViewerParser()
parser.feed(viewer_text)
if len(parser.ids) != len(set(parser.ids)):
    errors.append("viewer contains duplicate HTML IDs")

is_dynamic_viewer = 'id="content"' in viewer_text and "/api/documents" in viewer_text
if is_dynamic_viewer:
    service_path = root / "docs_service.py"
    if not service_path.exists():
        errors.append("dynamic viewer requires docs_service.py")
    else:
        service_text = service_path.read_text(encoding="utf-8")
        for name in names:
            if f'("{name}",' not in service_text:
                errors.append(f"docs_service.py does not register {name}.md")
else:
    if parser.articles != len(names):
        errors.append(f"viewer has {parser.articles} articles, expected {len(names)}")
    if parser.nav_buttons != len(names):
        errors.append(f"viewer has {parser.nav_buttons} navigation buttons, expected {len(names)}")

if errors:
    raise SystemExit("\n".join(errors))
print(f"Validated {len(names)} Markdown documents, local links, and viewer.html")
