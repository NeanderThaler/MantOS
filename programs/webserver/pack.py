"""Build a read-only HTTP asset table using the documentation browser's catalog."""
import gzip
import json
import os
from pathlib import Path
import sys
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / '#documentation' / 'viewer'))
import docs_service as docs


def pack(output, arm):
    entries = []

    def add(path, data, compressed=False):
        name = f'asset-{len(entries)}'
        (output / name).write_bytes(gzip.compress(data, mtime=0) if compressed else data)
        entries.append(f'({json.dumps(path)}, include_bytes!("{name}"), {str(compressed).lower()}),')

    pages = docs.documents()
    for page in pages.values():
        filename = page['file']
        add('/www/docs/' + quote(filename), (docs.BASE_DIR / filename).read_bytes(), arm)
        page['html'] = docs.document_payload(page['id'], pages)['html']
    # The browser searches this one compressed catalog locally, without polling the board.
    catalog = {'documents': list(pages.values()), 'version': docs.document_version(pages)}
    add('/www/api/documents', json.dumps(catalog, ensure_ascii=False).encode(), True)
    viewer = docs.VIEWER_DIR
    html = (viewer / 'viewer.html').read_text(encoding='utf-8')
    html = html.replace('<html ', '<html data-bundled ')
    # The Pi's 3 MiB kernel image includes every program. Keep diagram source there.
    if arm:
        html = html.replace('<script defer src="/assets/mermaid.min.js"></script>', '')
    else:
        add('/www/assets/mermaid.min.js', (viewer / 'mermaid.min.js').read_bytes(), True)
        add('/www/assets/mermaid.LICENSE', (viewer / 'mermaid.LICENSE').read_bytes())
    add('/www/docs/', html.encode())
    for name in ('viewer.js', 'viewer.css'):
        add('/www/assets/' + name, (viewer / name).read_bytes())
    (output / 'assets.rs').write_text('&[\n' + '\n'.join(entries) + '\n]', encoding='utf-8')


if __name__ == '__main__':
    pack(Path(os.environ['OUT_DIR']), os.environ['CARGO_CFG_TARGET_ARCH'] == 'arm')
