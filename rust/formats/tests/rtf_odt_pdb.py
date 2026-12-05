"""Record stock calibre 9.20 RTF/ODT/PDB metadata edits and replay Rune via rust-anything."""

import json
import os
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile

CASES = [
    'rtf-create',
    'rtf-update',
    'odt-existing',
    'odt-no-meta',
    'pdb-title',
]

FIELDS = dict(
    title='Coastal Édition',
    authors='Ada North & Rodrigo Silva Costa',
    publisher='Quay Press',
    tags='Harbour, Birds',
    comments='Shelf notes and field guide.',
    series='Field Atlas',
    series_index='2.5',
    pubdate='2012-03-04',
    languages='fra',
    identifiers='isbn:9780306406157, doi:10.1234/example',
    rating='8',
    author_sort='North, Ada & Costa, Rodrigo Silva',
    title_sort='Coastal Édition',
)


def make_odt(path: Path, with_meta: bool):
    manifest_extra = (
        '<manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/>'
        if with_meta
        else ''
    )
    manifest = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
        '<manifest:file-entry manifest:full-path="/" manifest:version="1.3" manifest:media-type="application/vnd.oasis.opendocument.text"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
        f'{manifest_extra}</manifest:manifest>'
    )
    content = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"'
        ' xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">'
        '<office:body><office:text><text:p>Body text stays untouched.</text:p></office:text></office:body>'
        '</office:document-content>'
    )
    meta = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"'
        ' xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0"'
        ' xmlns:dc="http://purl.org/dc/elements/1.1/" office:version="1.3">'
        '<office:meta><dc:title>Old Title</dc:title>'
        '<meta:user-defined meta:name="custom.keep" meta:value-type="string">preserved</meta:user-defined>'
        '</office:meta></office:document-meta>'
    )
    with ZipFile(path, 'w') as zf:
        zf.writestr('mimetype', b'application/vnd.oasis.opendocument.text', compress_type=ZIP_STORED)
        zf.writestr('META-INF/manifest.xml', manifest.encode('utf-8'), compress_type=ZIP_DEFLATED)
        zf.writestr('content.xml', content.encode('utf-8'), compress_type=ZIP_DEFLATED)
        if with_meta:
            zf.writestr('meta.xml', meta.encode('utf-8'), compress_type=ZIP_DEFLATED)


def run(engine: str, name: str):
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.ebooks.metadata.odt import get_metadata as get_odt, set_metadata as set_odt
    from calibre.ebooks.metadata.pdb import get_metadata as get_pdb, set_metadata as set_pdb
    from calibre.ebooks.metadata.rtf import get_metadata as get_rtf, set_metadata as set_rtf
    from calibre.utils.date import parse_date

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        if name.startswith('rtf-'):
            path = root / 'book.rtf'
            if name == 'rtf-create':
                path.write_bytes(rb'{\rtf1\ansi\ansicpg1252 Hello world.}')
            else:
                path.write_bytes(rb'{\rtf1\ansi\ansicpg1252{\info{\title Old}{\author Someone}} Hello world.}')
        elif name.startswith('odt-'):
            path = root / 'book.odt'
            make_odt(path, with_meta=(name == 'odt-existing'))
        elif name == 'pdb-title':
            path = root / 'book.pdb'
            header = bytearray(78)
            header[0:8] = b'OldTitle'
            header[60:68] = b'TEXtREAd'
            path.write_bytes(bytes(header))
        else:
            raise ValueError(name)

        if engine == 'stock':
            mi = Metadata(FIELDS['title'], [a.strip() for a in FIELDS['authors'].split('&')])
            mi.publisher = FIELDS['publisher']
            mi.tags = [t.strip() for t in FIELDS['tags'].split(',')]
            mi.comments = FIELDS['comments']
            mi.series = FIELDS['series']
            mi.series_index = float(FIELDS['series_index'])
            mi.pubdate = parse_date(FIELDS['pubdate'])
            mi.languages = [FIELDS['languages']]
            mi.identifiers = dict(p.split(':', 1) for p in [x.strip() for x in FIELDS['identifiers'].split(',')])
            mi.rating = float(FIELDS['rating'])
            mi.author_sort = FIELDS['author_sort']
            mi.title_sort = FIELDS['title_sort']
            with open(path, 'r+b') as fh:
                if name.startswith('rtf-'):
                    set_rtf(fh, mi)
                elif name.startswith('odt-'):
                    set_odt(fh, mi)
                elif name == 'pdb-title':
                    set_pdb(fh, mi)
        else:
            env = dict(
                os.environ,
                CALIBRE_FORMAT_INPUT=str(path),
                CALIBRE_FORMAT_FIELDS=json.dumps(FIELDS),
                CALIBRE_FORMAT_NATIVE_JSON=str(root / 'native.json'),
            )
            subprocess.run(
                [os.environ['CALIBRE_EXTRA_FORMAT_TEST'], '--ignored', '--exact', 'rtf_odt_pdb_fixture'],
                env=env,
                check=True,
                stdout=subprocess.DEVNULL,
            )

        with open(path, 'rb') as fh:
            if name.startswith('rtf-'):
                m = get_rtf(fh)
                obs = dict(
                    title=m.title,
                    authors=m.authors,
                    publisher=m.publisher,
                    tags=m.tags,
                    comments=m.comments,
                )
            elif name.startswith('odt-'):
                m = get_odt(fh, extract_cover=False)
                obs = dict(
                    title=m.title,
                    authors=m.authors,
                    publisher=m.publisher,
                    tags=m.tags,
                    comments=m.comments,
                    languages=m.languages,
                    series=m.series,
                    series_index=m.series_index,
                    pubdate=m.pubdate.strftime('%Y-%m-%d') if m.pubdate else None,
                    identifiers=m.identifiers,
                    rating=m.rating,
                    title_sort=m.title_sort,
                    author_sort=m.author_sort,
                )
            elif name == 'pdb-title':
                m = get_pdb(fh, extract_cover=False)
                obs = dict(title=m.title)

        if engine != 'stock' and name != 'pdb-title':
            native = json.loads((root / 'native.json').read_text())
            for k in obs:
                assert native[k] == obs[k], (name, k, native[k], obs[k])
        print(json.dumps(obs, sort_keys=True, ensure_ascii=False))


if __name__ in ('__main__', 'site'):
    if len(sys.argv) > 1:
        run(*sys.argv[1:])
    else:
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            inputs = p / 'inputs.jsonl'
            inputs.write_text(''.join(json.dumps({'name': n, 'args': [n]}) + '\n' for n in CASES))
            stock = Path(os.environ['CALIBRE_BIN_DIR']) / 'calibre-debug'
            runner = 'import sys;p=sys.argv.pop(1);sys.argv[0]=p;exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))'
            py = [str(stock), '-c', runner, '--', str(Path(__file__).resolve())]
            tool = os.environ.get('RUST_ANYTHING', 'rust-anything')
            subprocess.run([tool, 'app', 'record', tmp, '--inputs', inputs, '--no-traps', '--timeout', '120', '--', *py, 'stock'], check=True)
            subprocess.run([tool, 'app', 'replay', tmp, '--build', shlex.join([*py, 'native']), '--timeout', '120'], check=True)
