"""Record calibre 9.20's DOCX output, replay the normal Rust CLI and verify independent Word XML read-back."""

import ast
import hashlib
import unittest
import posixpath
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
from xml.etree import ElementTree as ET
from zipfile import ZipFile

REPO = Path(__file__).resolve().parents[3]
CASES = ('footnotes', 'endnotes', 'links', 'false-positives', 'cross-file', 'note-image', 'word-roundtrip', 'endnote-roundtrip', 'htmlz-roundtrip')
W = '{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'
R = '{http://schemas.openxmlformats.org/officeDocument/2006/relationships}'


def original_fixtures():
    tree = ast.parse((REPO / 'src/calibre/ebooks/docx/writer/tests.py').read_text())
    return {
        n.targets[0].id: ast.literal_eval(n.value)
        for n in tree.body
        if isinstance(n, ast.Assign) and isinstance(n.targets[0], ast.Name) and n.targets[0].id in ('NOTES_SOURCE', 'FALSE_POSITIVES_SOURCE')
    }


def xbook(path, picture=False):
    with ZipFile(path, 'w') as z:
        z.writestr('mimetype', 'application/epub+zip')
        z.writestr(
            'META-INF/container.xml',
            '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="EPUB/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        png = '<item id="image" href="note.png" media-type="image/png"/>' if picture else ''
        if picture:
            with ZipFile(REPO / 'rust/formats/tests/fixtures/harbour.epub') as images:
                z.writestr('EPUB/note.png', images.read('cover.png'))
        z.writestr(
            'EPUB/book.opf',
            '<package version="3.0" xmlns="http://www.idpf.org/2007/opf" unique-identifier="uid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Island Notes</dc:title><dc:identifier id="uid">island-test</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="ch" href="content/ch.xhtml" media-type="application/xhtml+xml"/><item id="n" href="notes.xhtml" media-type="application/xhtml+xml"/>'
            + png
            + '</manifest><spine><itemref idref="ch"/><itemref idref="n"/></spine></package>',
        )

        def html(body):
            return (
                '<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Island Notes</title><style>.raised {vertical-align: super}</style></head><body>'
                + body
                + '</body></html>'
            )

        z.writestr(
            'EPUB/content/ch.xhtml',
            html(
                '<p>Island[<span class="raised"><a id="here" href="../notes.xhtml#caf%C3%A9">1</a></span>] and shore.</p><p>Later<a role="doc-noteref" href="../notes.xhtml#café">again</a>.</p>'
            ),
        )
        pic = '<a href="https://example.org/picture" title="Island sketch"><img src="note.png" alt="Note illustration"/></a>' if picture else ''
        z.writestr(
            'EPUB/notes.xhtml',
            html(
                '<p id="café"><a href="content/ch.xhtml#here">1</a>. A cross-file <em>source</em> and <a href="https://example.org/data">evidence</a>.'
                + pic
                + '</p>'
            ),
        )


def execute(mode, name):
    stock = Path(os.environ['CALIBRE_BIN_DIR']) / 'ebook-convert'
    native = Path(os.environ['CALIBRE_NATIVE_CLI'])
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / 'config'), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'), CALIBRE_IGNORE_CUSTOM_PLUGINS='1')
        env.pop('CALIBRE_DEVELOP_FROM', None)

        def convert(command, src, dst, *options):
            args = ([str(stock)] if command == 'stock' else [str(native), 'ebook-convert']) + [str(src), str(dst), *options]
            run = subprocess.run(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=75)
            if run.returncode:
                raise RuntimeError(run.stdout.decode(errors='replace'))

        fixtures = original_fixtures()
        src = root / 'source.xhtml'
        src.write_text(fixtures['FALSE_POSITIVES_SOURCE' if name == 'false-positives' else 'NOTES_SOURCE'])
        if name in ('cross-file', 'note-image'):
            src = root / 'source.epub'
            xbook(src, name == 'note-image')
        if name.endswith('roundtrip'):
            doc = root / 'stock.docx'
            convert('stock', src, doc, '--docx-no-toc', '--docx-no-cover', '--docx-notes', 'endnotes' if name == 'endnote-roundtrip' else 'footnotes')
            src = root / ('book.htmlz' if name == 'htmlz-roundtrip' else 'book.epub')
            convert(mode, doc, src)
        dst = root / 'output.docx'
        opts = ['--docx-notes', name] if name in ('endnotes', 'links') else []
        if mode == 'stock':
            opts += ['--docx-no-toc', '--docx-no-cover']
        convert(mode, src, dst, *opts)
        return readback(dst, name)


def readback(path, case):
    with ZipFile(path) as z:
        doc = ET.fromstring(z.read('word/document.xml'))

        def paragraphs(e):
            return [''.join(t.text or '' for t in p.iter(W + 't')).strip() for p in e.iter(W + 'p')]

        note_part = next((f for f in ('word/footnotes.xml', 'word/endnotes.xml') if f in z.namelist()), None)
        kind = 'endnote' if note_part == 'word/endnotes.xml' else 'footnote'
        notes = []
        external = []
        ids = []
        italic = []
        images = []
        picture_links = []
        styles = {n.get(W + 'styleId'): n for n in ET.fromstring(z.read('word/styles.xml')).findall(W + 'style')}

        def is_italic(run):
            props = run.find(W + 'rPr')
            seen = set()
            while props is not None:
                prop = props.find(W + 'i')
                if prop is not None:
                    return prop.get(W + 'val', 'true') not in ('0', 'off', 'false')
                ref = props.find(W + 'rStyle')
                key = None if ref is None else ref.get(W + 'val')
                if key in seen or key not in styles:
                    break
                seen.add(key)
                props = styles[key].find(W + 'rPr')
            return False

        if note_part:
            part = ET.fromstring(z.read(note_part))
            for n in part.findall(W + kind):
                if n.get(W + 'type'):
                    continue
                ids.append(n.get(W + 'id'))
                notes.append([p for p in paragraphs(n) if p])
                assert list(n.iter(W + kind + 'Ref'))
            for run in part.iter(W + 'r'):
                for token in ('italics', 'source'):
                    if token in ''.join(t.text or '' for t in run.iter(W + 't')) and is_italic(run):
                        italic.append(token)
            rel_file = f'word/_rels/{kind}s.xml.rels'
            if rel_file in z.namelist():
                package_rels = {r.get('Id'): r.get('Target') for r in ET.fromstring(z.read(rel_file))}
                for blip in part.iter('{http://schemas.openxmlformats.org/drawingml/2006/main}blip'):
                    image = posixpath.normpath(posixpath.join('word', package_rels[blip.get(R + 'embed')]))
                    images.append(hashlib.sha256(z.read(image)).hexdigest())
                for link in part.iter('{http://schemas.openxmlformats.org/drawingml/2006/main}hlinkClick'):
                    picture_links.append((package_rels[link.get(R + 'id')], link.get('tooltip')))
                rels = {r.get('Id'): r.get('Target') for r in ET.fromstring(z.read(rel_file)) if r.get('TargetMode') == 'External'}
                for h in part.iter(W + 'hyperlink'):
                    if h.get(R + 'id'):
                        external.append(rels[h.get(R + 'id')])
            assert any(r.get('Type', '').endswith('/' + kind + 's') for r in ET.fromstring(z.read('word/_rels/document.xml.rels')))
            assert any(r.get('PartName') == '/' + note_part for r in ET.fromstring(z.read('[Content_Types].xml')))
        refs = [r.get(W + 'id') for r in doc.iter(W + kind + 'Reference')]
        assert ids == refs
        fields = [f.get(W + 'instr', '').split() for f in doc.iter(W + 'fldSimple') if 'NOTEREF' in f.get(W + 'instr', '')]
        marks = {b.get(W + 'name') for b in doc.iter(W + 'bookmarkStart')}
        assert all(f[1] in marks for f in fields)
        visible = [p for p in paragraphs(doc) if p]
        if case == 'links':
            assert marks and all(h.get(W + 'anchor') in marks for h in doc.iter(W + 'hyperlink') if h.get(W + 'anchor'))
        # Normalize only document additions outside the sample, including the stock EPUB round-trip title page.
        body = [
            p
            for p in visible
            if any(
                term in p
                for term in (
                    'Aside',
                    'Repeat',
                    'heuristic',
                    'Cross referenced',
                    'shared paragraph',
                    'Island',
                    'Later',
                    'Heuristic note',
                    'Aside note',
                    'Endnote text.',
                )
            )
        ]
        return {
            'kind': kind if note_part else None,
            'refs': refs,
            'notes': notes,
            'body': body,
            'repeat_fields': len(fields) if not case.endswith('roundtrip') else None,
            'external': sorted(set(external)),
            'italic': italic,
            'images': images,
            'picture_links': picture_links,
        }


def replay():
    tool = os.environ.get('RUST_ANYTHING', 'rust-anything')
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        inputs = root / 'inputs.jsonl'
        inputs.write_text(''.join(json.dumps({'name': n, 'args': [n]}) + '\n' for n in CASES))
        cli = [sys.executable, str(Path(__file__).resolve())]
        subprocess.run([tool, 'app', 'record', root, '--name', 'word-notes', '--inputs', inputs, '--no-traps', '--', *cli, 'stock'], check=True)
        for case in CASES:
            observation = root / 'rust/app-cases' / (case + '.stdout')
            assert json.loads(observation.read_text()), f'Missing stock observation for {case}'
        subprocess.run([tool, 'app', 'replay', root, '--build', shlex.join([*cli, 'native'])], check=True)
        stock_debug = Path(os.environ['CALIBRE_BIN_DIR']) / ('calibre-debug.exe' if os.name == 'nt' else 'calibre-debug')
        subprocess.run([stock_debug, '-e', Path(__file__).resolve(), '--', 'upstream'], check=True)


def run_upstream_tests():
    from calibre.ebooks.conversion import plumber
    from calibre.ebooks.docx.writer.tests import TestNotes

    class NativeConversion:
        def __init__(self, source, destination, log):
            self.args = [os.environ['CALIBRE_NATIVE_CLI'], 'ebook-convert', source, destination]

        def merge_ui_recommendations(self, items):
            for name, value, _ in items:
                if name == 'docx_notes':
                    self.args.extend(['--docx-notes', value])

        def run(self):
            subprocess.run(self.args, check=True, capture_output=True)

    plumber.Plumber = NativeConversion
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestNotes)
    if not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful():
        raise SystemExit(1)


if __name__ == '__main__':
    if sys.argv[1:] == ['upstream']:
        run_upstream_tests()
    elif len(sys.argv) == 3:
        print(json.dumps(execute(sys.argv[1], sys.argv[2]), sort_keys=True))
    else:
        replay()
