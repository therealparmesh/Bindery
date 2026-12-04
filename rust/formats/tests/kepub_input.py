"""Record stock un-kepubification and compare the ordinary native ebook-convert command."""

import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from xml.etree import ElementTree as E
from zipfile import ZipFile

REPO = Path(__file__).resolve().parents[3]
CASES = (
    'archive',
    'double-extension',
    'css',
    'publisher-assets',
    'second-title',
    'generated',
    'stock-cli',
    'plaintext',
    'refuse-locked',
    'stale-rights',
    'utf16',
)
NS = 'http://www.w3.org/1999/xhtml'
DUMMY = 'kobo-title-page-generated-by-calibre'
COVER = 'kobo-cover-image-generated-by-calibre'
COOKIE = 'calibre-removed-css-for-kobo'


def fixture(path, case):
    normal = case == 'generated'
    html = lambda head, body: (
        f'<html xmlns="{NS}" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Morning</title>{head}</head><body>{body}</body></html>'
    )
    text = '<p id="shore">Rock &amp; tide. <em>In the cove</em> at dawn. <a href="toc.xhtml#route">Follow the chart.</a></p>'
    text += (
        '<p><span id="kobo.publisher" class="publisher">Publisher span.</span><span id="publisher-marker" class="koboSpan">Named by the publisher.</span></p>'
    )
    text += '<p>' + 'The sea changed at dawn. ' * 25 + '</p>'
    head = '<style type="text/css">em { font-style: italic }</style><link rel="stylesheet" type="text/css" href="theme.css"/><script type="text/javascript" src="publisher.js"></script>'
    css = 'p { widows: 2; orphans: 4; content: "calibre-removed-css-for-kobo"; }\n@page { margin: 12pt }'
    items = {
        'story': ('chapter.xhtml', 'application/xhtml+xml', ''),
        'nav': ('toc.xhtml', 'application/xhtml+xml', ' properties="nav"'),
        'theme': ('theme.css', 'text/css', ''),
        'pubscript': ('publisher.js', 'application/javascript', ''),
        'art': ('sketch.png', 'image/png', ''),
    }
    extra = {}
    if not normal:
        decorated = '<span class="koboSpan" id="kobo.1.1">Rock &amp; tide. </span><span class="koboSpan" id="kobo.1.2"><em>In the cove</em> at dawn. </span>'
        text = text.replace('Rock &amp; tide. <em>In the cove</em> at dawn. ', decorated)
        text = '<div id="book-columns"><div id="book-inner">' + text + '</div></div>'
        head += '<style type="text/css" id="kobostylehacks">body { margin: 0 }</style><style id="koboSpanStyle">.koboSpan {}</style><style id="kepubify-extra-css">*{}</style><!-- kobo-style --><link rel="stylesheet" type="text/css" href="Kobo/kobo.css"/><script type="text/javascript" src="Kobo/kobo.js"/>'
        css = f'p {{ -{COOKIE}-widows: 2; -{COOKIE}-orphans: 4; content: "{COOKIE}"; }}\n/* {COOKIE}: @page {{ margin: 12pt }} */'
        head += f'<style type="text/css">i {{ -{COOKIE}-widows:3; }}</style>'
        extra = {
            'Kobo/kobo.js': b'Kobo renderer.',
            'Kobo/kobo.css': b'.koboSpan { }',
            COVER + '.jpg': b'dummy cover',
            DUMMY + '.xhtml': html('', '<p>Generated title.</p>').encode(),
        }
        items.update({
            'readerjs': ('Kobo/kobo.js', 'application/javascript', ''),
            'readercss': ('Kobo/kobo.css', 'text/css', ''),
            'fake-art': (COVER + '.jpg', 'image/jpeg', ' properties="cover-image"'),
            'fake-title': (DUMMY + '.xhtml', 'application/xhtml+xml', ''),
        })
    with ZipFile(path, 'w') as z:
        z.writestr('mimetype', 'application/epub+zip')
        z.writestr(
            'META-INF/container.xml',
            '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="EPUB/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        manifest = ''.join(f'<item id="{id}" href="{href}" media-type="{mt}"{p}/>' for id, (href, mt, p) in items.items())
        spine = '<itemref idref="story"/>'
        metadata = ''
        if not normal:
            spine = (
                '<itemref idref="nav" linear="no"/>' + spine + '<itemref idref="fake-title"/>'
                if case == 'second-title'
                else '<itemref idref="fake-title"/>' + spine
            )
            metadata = '<meta name="cover" content="fake-art"/><meta refines="#fake-title" property="title-type">expanded</meta>'
        z.writestr(
            'EPUB/book.opf',
            f'<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">shore</dc:identifier><dc:title>Morning chart</dc:title><dc:creator>M. Salt</dc:creator><dc:language>en</dc:language><dc:publisher>Island Press</dc:publisher>{metadata}</metadata><manifest>{manifest}</manifest><spine>{spine}</spine></package>',
        )
        chapter = html(head, text)
        if case == 'utf16':
            chapter = ('<?xml version="1.0" encoding="UTF-16"?>' + chapter.replace('Rock &amp; tide.', 'Écume &amp; tide.')).encode('utf-16')
        z.writestr('EPUB/chapter.xhtml', chapter)
        z.writestr('EPUB/toc.xhtml', html('', '<nav epub:type="toc" id="route"><ol><li><a href="chapter.xhtml#shore">Shore</a></li></ol></nav>'))
        z.writestr('EPUB/theme.css', css)
        z.writestr('EPUB/publisher.js', '/* Publisher interaction. */')
        with ZipFile(REPO / 'rust/formats/tests/fixtures/harbour.epub') as images:
            z.writestr('EPUB/sketch.png', images.read('cover.png'))
        for name, data in extra.items():
            z.writestr('EPUB/' + name, data)
        if case == 'refuse-locked':
            z.writestr(
                'META-INF/encryption.xml',
                '<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#"><EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/><CipherData><CipherReference URI="EPUB/chapter.xhtml"/></CipherData></EncryptedData></encryption>',
            )
        if case == 'stale-rights':
            z.writestr('rights.xml', '<rights/>')


def stock_step(command, src, dest):
    from calibre.ebooks.oeb.polish.kepubify import Options, kepubify_path, unkepubify_path

    if command == 'create':
        kepubify_path(src, opts=Options(remove_at_page_rules=True, remove_widows_and_orphans=True), outpath=dest)
    else:
        unkepubify_path(src, outpath=dest)


def execute(mode, case):
    bins = Path(os.environ['CALIBRE_BIN_DIR'])
    native = Path(os.environ['CALIBRE_NATIVE_CLI'])
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / 'config'),
            CALIBRE_CACHE_DIRECTORY=str(root / 'cache'),
            CALIBRE_NO_LIVE_MODULES='1',
            CALIBRE_IGNORE_CUSTOM_PLUGINS='1',
        )
        env.pop('CALIBRE_DEVELOP_FROM', None)

        def run(args, check=True):
            r = subprocess.run(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=90)
            if check and r.returncode:
                raise RuntimeError(r.stdout.decode(errors='replace'))
            return r

        src = root / ('book.kepub.epub' if case == 'double-extension' else 'book.kepub')
        dst = root / 'clean.epub'
        if case == 'generated':
            plain = root / 'publisher.epub'
            fixture(plain, case)
            run([bins / 'calibre-debug', '-e', Path(__file__).resolve(), '--', 'original', 'create', plain, src])
            with ZipFile(src) as marked:
                assert any(COVER in n for n in marked.namelist())
        else:
            fixture(src, case)
        original = src.read_bytes()
        if case == 'plaintext':
            dst = root / 'clean.txt'
        cli = ([bins / 'ebook-convert'] if mode == 'stock' else [native, 'ebook-convert']) + [src, dst]
        if case == 'refuse-locked':
            dst.write_bytes(b'Existing destination')
            r = run(cli, check=False)
            assert src.read_bytes() == original
            return {'rejected': r.returncode != 0, 'preserved': dst.read_bytes() == b'Existing destination'}
        if mode == 'stock' and case not in ('stock-cli', 'plaintext'):
            run([bins / 'calibre-debug', '-e', Path(__file__).resolve(), '--', 'original', 'clean', src, dst])
        else:
            run(cli)
        assert src.read_bytes() == original
        if case == 'plaintext':
            text = dst.read_text(encoding='utf-8-sig')
            return {'text': [t for t in ('Rock & tide.', 'In the cove', 'Follow the chart.', 'Generated title.') if t in text]}
        with ZipFile(dst) as z:
            if case == 'stock-cli':
                bodies = [z.read(n).decode(errors='replace') for n in z.namelist() if n.endswith(('.xhtml', '.html'))]
                alltext = ' '.join(' '.join(E.fromstring(b).itertext()) for b in bodies)
                return {
                    'source_phrases': [t for t in ('Rock & tide.', 'In the cove', 'Follow the chart.', 'Generated title.') if t in alltext],
                    'reader_files': sorted(n for n in z.namelist() if n.endswith(('/kobo.js', '/kobo.css'))),
                }
            html = E.fromstring(z.read('EPUB/chapter.xhtml'))
            opf = E.fromstring(z.read('EPUB/book.opf'))
            assert not any(
                e.get('id') in ('book-columns', 'book-inner', 'kobo.1.1', 'kobo.1.2', 'kobostylehacks', 'koboSpanStyle', 'kepubify-extra-css')
                for e in html.iter()
            )
            assert all('kobo.js' not in e.get('src', '') and 'kobo.css' not in e.get('href', '') for e in html.iter())
            assert not any(e.get('id') in ('readerjs', 'readercss', 'fake-art') or e.get('content') == 'fake-art' for e in opf.iter())
            if case == 'css':
                css = z.read('EPUB/theme.css').decode()
                relevant = lambda s: [bool(re.search(r'\b' + p + r'\s*:\s*' + v, s)) for p, v in [('widows', '2'), ('orphans', '4'), ('margin', '12pt')]]
                return {
                    'properties': relevant(css),
                    'contains_page': '@page' in css,
                    'inside_string': COOKIE in css,
                    'inline': any(re.search(r'widows\s*:\s*3', e.text or '') for e in html.iter() if e.tag.endswith('}style')),
                }
            if mode == 'native' and case == 'utf16':
                assert z.read('EPUB/chapter.xhtml')[:2] in (b'\xff\xfe', b'\xfe\xff')
            if mode == 'native' and case == 'publisher-assets':
                with ZipFile(src) as original:
                    for name in ('EPUB/publisher.js', 'EPUB/sketch.png', 'EPUB/toc.xhtml', 'META-INF/container.xml'):
                        assert z.read(name) == original.read(name)
            if case == 'publisher-assets':
                return {
                    'script': hashlib.sha256(z.read('EPUB/publisher.js')).hexdigest(),
                    'image': hashlib.sha256(z.read('EPUB/sketch.png')).hexdigest(),
                    'toc': [e.get('href') for e in E.fromstring(z.read('EPUB/toc.xhtml')).iter() if e.get('href')],
                    'publisher': opf.find('.//{*}publisher').text,
                }
            inner = html.find('.//{*}body')
            p = inner.find('.//{*}p')
            return {
                'first': ''.join(p.itertext()).strip(),
                'spine': [n.get('idref') for n in opf.findall('.//{*}itemref')],
                'generated_title': any(DUMMY in n for n in z.namelist()),
                'generated_cover': any(COVER in n for n in z.namelist()),
                'publisher_spans': [n.get('id') for n in inner.iter() if n.get('id') in ('kobo.publisher', 'publisher-marker')],
            }


def replay():
    tool = os.environ.get('RUST_ANYTHING', 'rust-anything')
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        inputs = root / 'inputs.jsonl'
        inputs.write_text(''.join(json.dumps({'name': n, 'args': [n]}) + '\n' for n in CASES))
        cli = [sys.executable, str(Path(__file__).resolve())]
        subprocess.run([tool, 'app', 'record', root, '--name', 'kepub-input', '--inputs', inputs, '--no-traps', '--', *cli, 'stock'], check=True)
        for case in CASES:
            observation = root / 'rust/app-cases' / (case + '.stdout')
            assert json.loads(observation.read_text()), f'Missing stock observation for {case}'
        subprocess.run([tool, 'app', 'replay', root, '--build', shlex.join([*cli, 'native'])], check=True)


if __name__ == '__main__':
    if sys.argv[1:2] == ['original']:
        stock_step(*sys.argv[2:])
    elif len(sys.argv) == 3:
        print(json.dumps(execute(sys.argv[1], sys.argv[2]), sort_keys=True))
    else:
        replay()
