"""Compare EPUB 3 and Kobo creator credits through calibre 9.20 and the Rust ebook-meta CLI."""

import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from xml.etree import ElementTree as ET
from zipfile import ZipFile

OPF = '{http://www.idpf.org/2007/opf}'
DC = '{http://purl.org/dc/elements/1.1/}'
ET.register_namespace('', OPF[1:-1])
ET.register_namespace('dc', DC[1:-1])

# Each tuple holds the name, MARC role, file-as and optional display sequence.
AUTHENTIC = [('Original Author', 'aut', 'Author, Original', None)]
MIXED = [
    ('Second Author', 'aut', 'Author, Second', 2),
    ('An Editor', 'edt', 'Editor, An', None),
    ('First Author', 'aut', 'Author, First', 1),
    ('Unsigned Role', None, 'Role, Unsigned', None),
    ('A Translator', 'trl', 'Translator, A', None),
]
UNROLED = [('An Editor', 'edt', 'Editor, An', None), ('An Unroled Author', None, 'Author, An Unroled', None)]
EDITORS = [('A Translator', 'trl', 'Translator, A', None), ('Last Editor', 'edt', 'Editor, Last', 2), ('First Editor', 'edt', 'Editor, First', 1)]
GROW = [('Alex Wolfe', 'Wolfe, Alex'), ('Béa Doyle', 'Doyle, Béa'), ('Ursula Kent', 'Kent, Ursula')]
SHRINK = [('Nora Vega', 'Vega, Nora')]


def package(book):
    with ZipFile(book) as archive:
        opf = ET.fromstring(archive.read('META-INF/container.xml')).find('.//{*}rootfile').get('full-path')
        return opf, ET.fromstring(archive.read(opf))


def graph(book):
    _, root = package(book)
    meta = root.find(OPF + 'metadata')
    creators = []
    for node in meta.findall(DC + 'creator'):
        properties = {m.get('property'): m.text for m in meta.findall(OPF + 'meta') if m.get('refines') == '#' + (node.get('id') or '')}
        creators.append((node.text, properties.get('role', node.get(OPF + 'role')), properties.get('file-as', node.get(OPF + 'file-as'))))
    ids = [node.get('id') for node in root.iter() if node.get('id')]
    assert len(ids) == len(set(ids)), ('duplicate EPUB ids', ids)
    for node in meta.findall(OPF + 'meta'):
        target = node.get('refines', '')
        assert not target.startswith('#') or target[1:] in ids, ('dangling creator refinement', target)
    return creators


def payloads(book):
    opf, _ = package(book)
    with ZipFile(book) as archive:
        return {n: hashlib.sha256(archive.read(n)).digest() for n in archive.namelist() if n != opf}


def fixture(base, dest, credits):
    if credits is AUTHENTIC:
        shutil.copyfile(base, dest)
        return
    opf, root = package(base)
    metadata = root.find(OPF + 'metadata')
    ids = {'#' + n.get('id') for n in metadata.findall(DC + 'creator') if n.get('id')}
    for n in list(metadata):
        if n.tag == DC + 'creator' or n.get('refines') in ids:
            metadata.remove(n)
    for i, (name, role, sort, sequence) in enumerate(credits):
        ident = 'credit-' + str(i)
        ET.SubElement(metadata, DC + 'creator', {'id': ident}).text = name
        for key, value in [('role', role), ('file-as', sort), ('display-seq', sequence)]:
            if value is None:
                continue
            props = {'property': key, 'refines': '#' + ident}
            if key == 'role':
                props['scheme'] = 'marc:relators'
            ET.SubElement(metadata, OPF + 'meta', props).text = str(value)
    with ZipFile(base) as src, ZipFile(dest, 'w') as dst:
        for info in src.infolist():
            dst.writestr(info, ET.tostring(root, encoding='utf-8', xml_declaration=True) if info.filename == opf else src.read(info))


def metadata(tool, book, env, out, credits=None, options=()):
    args = [*tool, book, '--to-opf', out, *options]
    if credits:
        args.extend(['--authors', ' & '.join(a for a, _ in credits), '--author-sort', ' & '.join(s for _, s in credits)])
    out.unlink(missing_ok=True)
    result = subprocess.run(args, check=True, capture_output=True, env=env, timeout=120)
    assert b'Failed to set metadata' not in result.stderr and b'Traceback' not in result.stderr, result.stderr[-900:]
    authors = ET.parse(out).findall('.//' + DC + 'creator')
    # The OPF 2 metadata sidecar stores the combined author-sort value on the first creator.
    return [n.text for n in authors], authors[0].get(OPF + 'file-as') if authors else None


def main(reference, native):
    stock = [reference / 'ebook-meta']
    rust = [native, 'ebook-meta']
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / 'config'), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'))
        env.pop('CALIBRE_DEVELOP_FROM', None)
        html = root / 'atlas.html'
        html.write_text(
            '<html><head><title>Harbour Atlas</title></head><body><h1>Harbour Atlas</h1><p>Keep the coast and all the marsh birds.</p></body></html>',
            encoding='utf-8',
        )
        projection = root / 'readback.opf'
        for ext in ('kepub', 'epub'):
            base = root / ('original.' + ext)
            options = ['--epub-version', '3'] if ext == 'epub' else []
            subprocess.run(
                [reference / 'ebook-convert', html, base, '--authors', 'Original Author', '--author-sort', 'Author, Original', *options],
                env=env,
                capture_output=True,
                check=True,
                timeout=120,
            )
            assert package(base)[1].get('version') == '3.0'
            with ZipFile(base) as archive:
                assert any(b'koboSpan' in archive.read(n) for n in archive.namelist() if n.endswith(('.html', '.xhtml'))) == (ext == 'kepub')
            for label, credits, initial in [
                ('authentic', AUTHENTIC, [('Original Author', 'Author, Original')]),
                ('mixed', MIXED, [('First Author', 'Author, First'), ('Second Author', 'Author, Second')]),
                ('unroled', UNROLED, [('An Unroled Author', 'Author, An Unroled')]),
                ('editors', EDITORS, [('First Editor', 'Editor, First'), ('Last Editor', 'Editor, Last')]),
            ]:
                before = root / ('seed.' + ext)
                fixture(base, before, credits)
                assets = payloads(before)
                original = metadata(stock, before, env, projection)
                expected = [n for n, _ in initial], ' & '.join(s for _, s in initial)
                assert original == expected, (ext, label, 'stock fixture', original, expected)
                observed = metadata(rust, before, env, projection)
                assert observed == original, (ext, label, 'reader before edit', observed, original)
                reference_copy = root / ('stock.' + ext)
                native_copy = root / ('native.' + ext)
                for book in (reference_copy, native_copy):
                    shutil.copyfile(before, book)
                for edit in (GROW, SHRINK):
                    expected = [n for n, _ in edit], ' & '.join(s for _, s in edit)
                    metadata(stock, reference_copy, env, projection, edit)
                    metadata(rust, native_copy, env, projection, edit)
                    physical = graph(reference_copy)
                    assert [(n, s) for n, r, s in physical if r == 'aut'] == edit, (ext, label, physical)
                    assert graph(native_copy) == physical, (ext, label, 'embedded creator credits', graph(native_copy), physical)
                    assert payloads(native_copy) == assets, (ext, label, 'publisher content changed')
                    # Reopen both outputs with the original reader, separately from the write.
                    assert metadata(stock, reference_copy, env, projection) == expected
                    assert metadata(stock, native_copy, env, projection) == expected, (ext, label, 'stock readback', expected)
                    assert metadata(rust, native_copy, env, projection) == expected, (ext, label, 'native readback', expected)
                if label == 'authentic':
                    for options, sorts in [
                        (['--authors', 'Mia Wester & Nora Kent'], ['Wester, Mia', 'Kent, Nora']),
                        (['--author-sort', 'West Shelf & North Shelf'], ['West Shelf', 'North Shelf']),
                    ]:
                        expected = ['Mia Wester', 'Nora Kent'], ' & '.join(sorts)
                        assert metadata(stock, reference_copy, env, projection, options=options) == expected
                        assert metadata(rust, native_copy, env, projection, options=options) == expected
                        assert graph(native_copy) == graph(reference_copy) == list(zip(expected[0], ['aut', 'aut'], sorts))
                        assert metadata(stock, native_copy, env, projection) == expected
                        assert payloads(native_copy) == assets
                print(ext, label, 'original roles/read order, growth and shrink matched', flush=True)
    print('20 embedded author edits and 8 original read cases matched stock; publisher assets preserved.', flush=True)


if __name__ == '__main__':
    main(*(Path(s).resolve() for s in sys.argv[1:]))
