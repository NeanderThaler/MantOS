from pathlib import Path
from html import escape
import re

ROOT = Path(__file__).resolve().parent
DOCS = [
    ("index", "Overview"),
    ("architecture", "Architecture"),
    ("kernel", "Kernel"),
    ("drivers", "Drivers"),
    ("boot", "Boot process"),
    ("implementation", "Features and limitations"),
    ("plan", "64-bit kernel plan"),
    ("process", "Processes and multithreading plan"),
    ("executables", "Executables and user-program ABI plan"),
    ("network", "Networking plan"),
    ("graphics", "Graphics and window manager plan"),
]


def slug(text):
    value = re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")
    return value or "section"


def cells(line):
    return [cell.strip() for cell in line.strip().strip("|").split("|")]


def inline(text):
    text = escape(text, quote=False)
    text = re.sub(r"`([^`]+)`", r"<code>\1</code>", text)
    text = re.sub(r"\[([^\]]+)\]\(([^)]+)\)", r'<a href="\2">\1</a>', text)
    text = re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", text)
    return text


def is_separator(line):
    if not line.strip().startswith("|"):
        return False
    return all(re.fullmatch(r":?-{3,}:?", cell.replace(" ", "")) for cell in cells(line))


def markdown_to_html(source, doc_id):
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
                % (level, doc_id, slug(title), inline(title), level)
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
            html.extend("<th>%s</th>" % inline(cell) for cell in headers)
            html.append("</tr></thead><tbody>")
            for row in rows:
                html.append("<tr>")
                html.extend("<td>%s</td>" % inline(cell) for cell in row)
                html.append("</tr>")
            html.append("</tbody></table>")
            output.append("".join(html))
            continue

        if re.match(r"^\s*[-*]\s+", line):
            items = []
            while i < len(lines) and re.match(r"^\s*[-*]\s+", lines[i]):
                items.append(re.sub(r"^\s*[-*]\s+", "", lines[i]))
                i += 1
            output.append("<ul>" + "".join("<li>%s</li>" % inline(item) for item in items) + "</ul>")
            continue

        if re.match(r"^\s*\d+\.\s+", line):
            items = []
            while i < len(lines) and re.match(r"^\s*\d+\.\s+", lines[i]):
                items.append(re.sub(r"^\s*\d+\.\s+", "", lines[i]))
                i += 1
            output.append("<ol>" + "".join("<li>%s</li>" % inline(item) for item in items) + "</ol>")
            continue

        paragraph = [line.strip()]
        i += 1
        while i < len(lines) and lines[i].strip() and not special(i):
            paragraph.append(lines[i].strip())
            i += 1
        output.append("<p>%s</p>" % inline(" ".join(paragraph)))

    return "\n".join(output)


nav = []
articles = []
for doc_id, title in DOCS:
    source = (ROOT / (doc_id + ".md")).read_text(encoding="utf-8")
    nav.append(
        '<button class="nav-doc" data-target="doc-%s"><span>%s</span><small>%s.md</small></button>'
        % (doc_id, escape(title), doc_id)
    )
    articles.append(
        '<article class="doc" id="doc-%s" data-doc="%s">'
        '<div class="source-link"><a href="%s.md">Markdown source</a></div>'
        "%s</article>"
        % (doc_id, doc_id, doc_id, markdown_to_html(source, doc_id))
    )

page = r'''<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="description" content="Offline documentation for the MantOS hobby operating system">
<title>MantOS documentation</title>
<style>
:root { color-scheme: light; --bg:#f5f7fb; --panel:#fff; --text:#1d2733; --muted:#617083; --line:#dce3ec; --accent:#1769aa; --accent-soft:#e7f1fb; --code:#eef2f6; }
:root[data-theme="dark"] { color-scheme: dark; --bg:#111820; --panel:#18232e; --text:#e6edf3; --muted:#a5b4c3; --line:#304252; --accent:#7cc4ff; --accent-soft:#203b50; --code:#202e3a; }
* { box-sizing:border-box; }
body { margin:0; background:var(--bg); color:var(--text); font:16px/1.6 system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif; }
button,input { font:inherit; }
button { cursor:pointer; }
a { color:var(--accent); }
.topbar { position:sticky; top:0; z-index:5; display:flex; align-items:center; gap:12px; padding:12px 20px; background:var(--panel); border-bottom:1px solid var(--line); }
.brand { font-weight:750; font-size:1.1rem; margin-right:auto; }
.brand span { color:var(--accent); }
.tool { border:1px solid var(--line); background:var(--panel); color:var(--text); border-radius:7px; padding:7px 10px; }
#menu { display:none; }
.layout { display:grid; grid-template-columns:260px minmax(0,1fr); min-height:calc(100vh - 61px); }
.sidebar { position:sticky; top:61px; align-self:start; height:calc(100vh - 61px); overflow:auto; padding:20px 14px; background:var(--panel); border-right:1px solid var(--line); }
.sidebar h2 { margin:0 8px 12px; color:var(--muted); font-size:.75rem; letter-spacing:.12em; text-transform:uppercase; }
.nav-doc { display:flex; width:100%; flex-direction:column; align-items:flex-start; gap:2px; margin:4px 0; padding:10px 12px; border:0; border-radius:8px; background:transparent; color:var(--text); text-align:left; }
.nav-doc small { color:var(--muted); font-size:.72rem; }
.nav-doc:hover,.nav-doc.active { background:var(--accent-soft); color:var(--accent); }
.search-wrap { padding:0 8px 16px; }
#search { width:100%; padding:9px 11px; border:1px solid var(--line); border-radius:7px; background:var(--bg); color:var(--text); }
main { width:min(100%,1000px); padding:34px clamp(20px,5vw,64px) 70px; }
.doc { display:none; }
.doc.active { display:block; animation:appear .16s ease-out; }
@keyframes appear { from { opacity:.5; } to { opacity:1; } }
.source-link { margin-bottom:20px; font-size:.82rem; }
.source-link a { text-decoration:none; }
h1 { margin:0 0 18px; font-size:clamp(2rem,4vw,3rem); line-height:1.15; letter-spacing:-.035em; }
h2 { margin:36px 0 12px; padding-bottom:7px; border-bottom:1px solid var(--line); font-size:1.45rem; line-height:1.25; }
h3 { margin:26px 0 10px; font-size:1.15rem; }
p { margin:12px 0; }
ul,ol { padding-left:25px; }
li { margin:5px 0; }
code { padding:2px 5px; border-radius:4px; background:var(--code); font:.9em ui-monospace,SFMono-Regular,Consolas,monospace; }
pre { overflow:auto; padding:16px 18px; border:1px solid var(--line); border-radius:8px; background:var(--code); line-height:1.45; }
pre code { padding:0; background:transparent; font-size:.88rem; }
table { width:100%; margin:18px 0; border-collapse:collapse; font-size:.92rem; }
th,td { padding:10px 12px; border:1px solid var(--line); text-align:left; vertical-align:top; }
th { background:var(--accent-soft); }
tbody tr:nth-child(even) { background:color-mix(in srgb,var(--panel) 65%,transparent); }
#no-results { display:none; padding:30px; color:var(--muted); text-align:center; }
#no-results.visible { display:block; }
footer { margin-top:50px; padding-top:18px; border-top:1px solid var(--line); color:var(--muted); font-size:.85rem; }
@media (max-width:800px) {
  #menu { display:inline-block; }
  .topbar { padding:10px 12px; gap:7px; }
  .brand { font-size:1rem; }
  .tool { padding:6px 8px; font-size:.85rem; }
  .layout { display:block; }
  .sidebar { display:none; position:fixed; z-index:4; top:57px; left:0; width:min(85vw,300px); height:calc(100vh - 57px); box-shadow:5px 0 25px #0003; }
  body.sidebar-open .sidebar { display:block; }
  main { padding:25px 18px 50px; }
  table { display:block; overflow-x:auto; }
}
@media print {
  .topbar,.sidebar,.source-link { display:none !important; }
  .layout { display:block; }
  main { width:100%; padding:0; }
  .doc { display:block !important; break-before:page; }
  .doc:first-of-type { break-before:auto; }
  body { background:#fff; color:#000; }
}
</style>
</head>
<body>
<header class="topbar">
  <button id="menu" class="tool" type="button" aria-label="Toggle navigation">Menu</button>
  <div class="brand"><span>MantOS</span> documentation</div>
  <button id="theme" class="tool" type="button">Dark theme</button>
  <button id="print" class="tool" type="button">Print</button>
</header>
<div class="layout">
  <aside class="sidebar">
    <h2>Documentation</h2>
    <div class="search-wrap"><input id="search" type="search" placeholder="Search documentation…" aria-label="Search documentation"></div>
    <nav aria-label="Documentation sections">__NAV__</nav>
  </aside>
  <main>
    __ARTICLES__
    <div id="no-results">No documentation matches your search.</div>
    <footer>Static MantOS documentation fallback. Use docs_service.py for dynamic Markdown loading and automatic refresh.</footer>
  </main>
</div>
<script>
const docs = Array.from(document.querySelectorAll('.doc'));
const navButtons = Array.from(document.querySelectorAll('.nav-doc'));
const search = document.getElementById('search');
const noResults = document.getElementById('no-results');
let current = 'doc-index';

function render() {
  const query = search.value.trim().toLowerCase();
  let matches = 0;
  docs.forEach(doc => {
    const match = !query || doc.textContent.toLowerCase().includes(query);
    if (match) matches++;
    doc.classList.toggle('active', match && (!query ? doc.id === current : true));
  });
  navButtons.forEach(button => button.classList.toggle('active', button.dataset.target === current));
  noResults.classList.toggle('visible', matches === 0);
}

function showDoc(id) {
  if (!docs.some(doc => doc.id === id)) return;
  current = id;
  search.value = '';
  render();
  history.replaceState(null, '', '#' + id);
  document.body.classList.remove('sidebar-open');
  window.scrollTo({top:0, behavior:'smooth'});
}

navButtons.forEach(button => button.addEventListener('click', () => showDoc(button.dataset.target)));
search.addEventListener('input', render);
document.getElementById('menu').addEventListener('click', () => document.body.classList.toggle('sidebar-open'));
document.getElementById('print').addEventListener('click', () => window.print());

const themeButton = document.getElementById('theme');
function setTheme(theme) {
  document.documentElement.dataset.theme = theme;
  themeButton.textContent = theme === 'dark' ? 'Light theme' : 'Dark theme';
  try { localStorage.setItem('mantos-theme', theme); } catch (error) {}
}
let savedTheme = 'light';
try { savedTheme = localStorage.getItem('mantos-theme') || 'light'; } catch (error) {}
setTheme(savedTheme);
themeButton.addEventListener('click', () => setTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark'));

const initial = location.hash.slice(1);
if (docs.some(doc => doc.id === initial)) current = initial;
render();
</script>
</body>
</html>
'''
page = page.replace("__NAV__", "\n".join(nav)).replace("__ARTICLES__", "\n".join(articles))
(ROOT / "viewer.html").write_text(page, encoding="utf-8")
print("Created viewer.html with %d documents" % len(DOCS))
