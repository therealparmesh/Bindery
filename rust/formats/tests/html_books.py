"""Stock and Rust Anything comparisons for linked HTML books, art, CSS and navigation."""

import hashlib
import json
import os
import posixpath
import re
import shlex
import subprocess
import sys
import tempfile
import unicodedata
from pathlib import Path
from urllib.parse import unquote, urlsplit
from xml.etree import ElementTree as ET
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[3]
CASES = [f'{case}-{fmt}' for case in ('linked', 'publisher', 'traversal', 'demo', 'guide-eng', 'guide-fra') for fmt in ('epub', 'azw3')]
XHTML = 'http://www.w3.org/1999/xhtml'


def normalize(text):
    return ' '.join(unicodedata.normalize('NFKC', text).split())


def content(el):
    return normalize(''.join(el.itertext()))


def member(base, href):
    return posixpath.normpath(posixpath.join(posixpath.dirname(base), unquote(urlsplit(href).path))) if urlsplit(href).path else base


def document(path):
    with ZipFile(path) as z:
        files = {name: z.read(name) for name in z.namelist() if not name.endswith('/')}
    opf_path = ET.fromstring(files['META-INF/container.xml']).find('.//{*}rootfile').get('full-path')
    opf = ET.fromstring(files[opf_path])
    manifest = {item.get('id'): (member(opf_path, item.get('href')), item.get('media-type')) for item in opf.findall('.//{*}manifest/{*}item')}
    spine = [manifest[item.get('idref')][0] for item in opf.findall('.//{*}spine/{*}itemref')]
    chapters = {name: ET.fromstring(files[name]) for name in spine}
    css = ' '.join(files[name].decode('utf-8', 'replace') for name, mime in manifest.values() if mime == 'text/css')
    return files, chapters, css


def assigned_style(el, css):
    # These fixtures and calibre's flattened CSS use only tag and class selectors.
    tag = el.tag.rsplit('}', 1)[-1]
    selectors = {tag} | {'.' + c for c in el.get('class', '').split()}
    rules = re.sub(r'/\*.*?\*/|@import[^;]*;', '', css, flags=re.S | re.I)
    declared = [block for names, block in re.findall(r'([^{}]+)\{([^{}]+)\}', rules) if any(sel.strip() in selectors for sel in names.split(','))]
    declared.append(el.get('style', ''))
    return dict(p.strip().lower().split(':', 1) for block in declared for p in re.split(r';', block) if ':' in p)


def fixture(root, case):
    def put(name, text):
        dest = root / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(text, encoding='utf-8')
        return dest

    def page(title, body, style=''):
        return f'<!doctype html><html><head><title>{title}</title>{style}</head><body>{body}</body></html>'

    if case == 'demo':
        return ROOT / 'src/calibre/ebooks/lrf/html/demo/demo.html'
    if case.startswith('guide-'):
        with ZipFile(ROOT / 'resources/quick_start' / (case.split('-')[-1] + '.epub')) as archive:
            for n in archive.namelist():
                if n.startswith(('text/', 'styles/', 'images/')) and not n.endswith('/'):
                    path = root / n
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(archive.read(n))
        nav = next((root / 'text').glob('toc.xhtml'))
        return put('index.html', page('Calibre guide index', f'<p>Reference book index</p><a href="{nav.relative_to(root).as_posix()}">Contents</a>'))
    if case == 'publisher':
        with ZipFile(ROOT / 'rust/formats/tests/fixtures/harbour.epub') as archive:
            art = archive.read('cover.png')
        image = root / 'artwork/field sketch.png'
        image.parent.mkdir(parents=True)
        image.write_bytes(art)
        book = root / 'Publisher.epub'
        with ZipFile(book, 'w') as z:
            z.writestr('mimetype', 'application/epub+zip')
            z.writestr(
                'META-INF/container.xml',
                '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="Book/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
            )
            z.writestr(
                'Book/package.opf',
                '<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Field Notebook</dc:title><dc:creator>R. W.</dc:creator><dc:identifier id="uid">notebook1</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="a" href="Text/First%20part.xhtml" media-type="application/xhtml+xml"/><item id="b" href="Text/Fin%20d%27%C3%A9t%C3%A9.xhtml" media-type="application/xhtml+xml"/><item id="c" href="Art/Field%20%25%20%23.png" media-type="image/png"/><item id="s" href="Style/Print%20rules.css" media-type="text/css"/></manifest><spine><itemref idref="a"/><itemref idref="b"/></spine></package>',
            )
            style = '<link rel="stylesheet" href="../Style/Print%20rules.css"/>'

            def xhtml(title, body):
                return f'<html xmlns="{XHTML}"><head><title>{title}</title>{style}</head><body>{body}</body></html>'

            z.writestr(
                'Book/Text/First part.xhtml',
                xhtml(
                    'First Page',
                    '<h1>First Page</h1><p><a href="Fin%20d%27%C3%A9t%C3%A9.xhtml#evening">the second page</a></p><ol><li>First bird</li><li>Second bird</li></ol><table><tr><th>Species</th><th>Count</th></tr><tr><td>Sparrow</td><td>Four</td></tr></table><p class="emphasis">Dawn patrol.</p><img alt="Bird at dawn" src="../Art/Field%20%25%20%23.png"/>',
                ),
            )
            z.writestr("Book/Text/Fin d'été.xhtml", xhtml('Summer', '<p id="evening">Egret in morning mist.</p>'))
            z.writestr('Book/Art/Field % #.png', art)
            z.writestr('Book/Style/Print rules.css', 'ol{list-style-type:upper-roman} .emphasis{font-style:italic;color:#734d12} td{background-color:#eef1fa}')
        return book
    if case == 'traversal':
        top = put('start.html', page('Root', '<p>Marker root.</p><a href="a.htm">A</a><a href="z.html">Z</a>'))
        put('a.htm', page('A', '<p>Marker a.</p><a href="steps/1.html">Next</a>'))
        for n in range(1, 8):
            put(f'steps/{n}.html', page(str(n), f'<p>Marker {n}.</p><a href="{n + 1}.html">More</a><a href="../a.htm">Back</a>'))
        put('z.html', page('Z', '<p>Marker z.</p><a href="steps/2.html">Earlier chapter</a>'))
        return top
    with ZipFile(ROOT / 'rust/formats/tests/fixtures/harbour.epub') as archive:
        art = archive.read('cover.png')
    image = root / 'artwork/field sketch.png'
    image.parent.mkdir(parents=True)
    image.write_bytes(art)
    put(
        'styles/design.css',
        '@import "colors.css"; ol { list-style-type: upper-roman } .emphasis {font-style:italic;color:#734d12} td {background-color:#eef1fa;}',
    )
    put('styles/colors.css', '/* Publisher secondary stylesheet. */ figure { margin: 0 }')
    stylesheet = '<link rel="stylesheet" href="styles/design.css"/>'
    entry = put(
        'Book.html',
        page(
            'The Field Notebook',
            '<h1>First Page</h1><p>Visit <a href="chapters/marsh.htm#evening">the second page</a>.</p><ol><li>First bird</li><li>Second bird</li></ol><table><tr><th>Species</th><th>Count</th></tr><tr><td>Sparrow</td><td>Four</td></tr></table><p class="emphasis">Dawn patrol.</p><img src="artwork/field%20sketch.png" alt="Bird at dawn">',
            stylesheet,
        ),
    )
    put(
        'chapters/marsh.htm',
        page(
            'The marsh',
            '<h1>The Marsh</h1><p id="evening">Egret in morning mist.</p><p><img src="../artwork/field%20sketch.png" alt="Second look"></p><a href="../Book.html">Return to the notebook</a>',
            stylesheet.replace('styles/', '../styles/'),
        ),
    )
    return entry


def run(engine, case_fmt):
    case, fmt = case_fmt.rsplit('-', 1)
    stock = Path(os.environ['CALIBRE_BIN_DIR']) / 'ebook-convert'
    cli = [str(stock)] if engine == 'stock' else [os.environ['CALIBRE_NATIVE_CLI'], 'ebook-convert']
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        source = fixture(root, case)
        out = root / ('out.' + fmt)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / 'cfg'), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'))
        env.pop('CALIBRE_DEVELOP_FROM', None)

        def convert(cmd, src, dst):
            res = subprocess.run([*cmd, src, dst], env=env, capture_output=True, timeout=120)
            if res.returncode:
                raise AssertionError((res.stdout + res.stderr)[-1500:])

        original = hashlib.sha256(source.read_bytes()).digest()
        convert(cli, source, out)
        assert hashlib.sha256(source.read_bytes()).digest() == original
        if fmt == 'azw3':
            readable = root / 'reopened.epub'
            convert([str(stock)], out, readable)
            out = readable
        files, chapters, css = document(out)
        if case in ('linked', 'publisher'):
            links = [(src, a) for src, doc in chapters.items() for a in doc.findall('.//{*}a') if content(a) == 'the second page']
            targets = []
            for src, a in links:
                href = a.get('href', '')
                target = chapters.get(member(src, href))
                anchor = unquote(urlsplit(href).fragment)
                if target is not None and any(e.get('id') == anchor and content(e).endswith('Egret in morning mist.') for e in target.iter()):
                    targets.append(True)
            hashes = set()
            for src, doc in chapters.items():
                for im in doc.findall('.//{*}img'):
                    dest = member(src, im.get('src', ''))
                    if dest in files:
                        hashes.add(hashlib.sha256(files[dest]).hexdigest())
            image = hashlib.sha256((root / 'artwork/field sketch.png').read_bytes()).hexdigest()
            rows = [
                [content(cell) for cell in row if cell.tag.rsplit('}', 1)[-1] in {'td', 'th'}] for doc in chapters.values() for row in doc.findall('.//{*}tr')
            ]
            items = [[content(li) for li in ol if li.tag.endswith('}li')] for doc in chapters.values() for ol in doc.findall('.//{*}ol')]
            styled = set()
            for doc in chapters.values():
                for el in doc.iter():
                    tag = el.tag.rsplit('}', 1)[-1]
                    rules = {k.strip(): v.strip() for k, v in assigned_style(el, css).items()}
                    if tag == 'ol' and rules.get('list-style-type') == 'upper-roman':
                        styled.add('upper-roman')
                    if tag == 'td' and content(el) == 'Sparrow' and rules.get('background-color') == '#eef1fa':
                        styled.add('eef1fa')
                    if content(el) == 'Dawn patrol.':
                        if rules.get('font-style') == 'italic':
                            styled.add('italic')
                        if rules.get('color') == '#734d12':
                            styled.add('734d12')
            return {
                'resolved_chapter_anchor': bool(targets),
                'publisher_image': image in hashes,
                'table': rows,
                'ordered_list': ['First bird', 'Second bird'] in items,
                'styles': sorted(styled),
            }
        if case == 'traversal':
            return [content(p) for doc in chapters.values() for p in doc.findall('.//{*}p') if re.fullmatch(r'Marker (?:root|a|z|[0-9]+)\.', content(p))]
        if case == 'demo':
            cells = [content(cell) for doc in chapters.values() for cell in doc.findall('.//{*}td')]
            lists = sum(len(doc.findall('.//{*}ol')) + len(doc.findall('.//{*}ul')) for doc in chapters.values())
            images = set()
            for name, doc in chapters.items():
                for im in doc.findall('.//{*}img'):
                    path = member(name, im.get('src', ''))
                    if path in files and im.get('src'):
                        images.add(hashlib.sha256(files[path]).hexdigest())
            return {
                'matrix_cells': [x in cells for x in ['Column 1', 'Column 2', 'Column 3', 'Row 1']],
                'nested_lists': lists >= 3,
                'distinct_illustrations': len(images),
            }
        # Compare every substantial paragraph in this guide's reachable source chapters.
        source_text = set()
        for page in (root / 'text').glob('*.xhtml'):
            if page.name in ('internal_titlepage.xhtml', 'titlepage.xhtml', 'toc.xhtml'):
                continue
            for p in ET.fromstring(page.read_bytes()).findall('.//{*}p'):
                words = re.findall(r'\w+', content(p).casefold())
                if len(words) >= 9:
                    source_text.add(' '.join(words[:9]))
        body = ' '.join(' '.join(re.findall(r'\w+', content(doc).casefold())) for doc in chapters.values())
        return {'source_excerpts': len(source_text), 'recovered_excerpts': sum(s in body for s in source_text)}


def replay():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        inputs = root / 'cases.jsonl'
        inputs.write_text(''.join(json.dumps({'name': n, 'args': [n]}) + '\n' for n in CASES))
        tool = os.environ.get('RUST_ANYTHING', 'rust-anything')
        args = [sys.executable, str(Path(__file__).resolve())]
        subprocess.run([tool, 'app', 'record', tmp, '--inputs', inputs, '--no-traps', '--timeout', '120', '--', *args, 'stock'], check=True)
        for name in CASES:
            observed = json.loads((root / 'rust/app-cases' / (name + '.stdout')).read_text())
            if name.startswith(('linked-', 'publisher-')):
                assert (
                    observed['resolved_chapter_anchor']
                    and observed['publisher_image']
                    and len(observed['styles']) == 4
                    and observed['ordered_list']
                    and ['Sparrow', 'Four'] in observed['table']
                ), observed
            elif name.startswith('guide-'):
                assert observed['source_excerpts'] > 45 and observed['recovered_excerpts'] == observed['source_excerpts'], observed
            elif name.startswith('demo-'):
                assert all(observed['matrix_cells']) and observed['distinct_illustrations'] >= 3 and observed['nested_lists'], observed
            else:
                assert observed == [f'Marker {n}.' for n in ['root', 'a', 1, 2, 3, 4, 5, 'z']], observed
        subprocess.run([tool, 'app', 'replay', tmp, '--build', shlex.join([*args, 'native']), '--timeout', '120'], check=True)


if __name__ == '__main__':
    if len(sys.argv) == 3:
        print(json.dumps(run(*sys.argv[1:]), sort_keys=True))
    else:
        replay()
