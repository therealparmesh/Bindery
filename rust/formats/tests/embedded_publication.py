"""Record stock ebook metadata and replay Rune's library API; no product command-line tool is used."""

import base64
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from xml.etree import ElementTree as ET
from zipfile import ZipFile, ZIP_DEFLATED

CASES = ['pdf-first-page', 'pdf-no-xmp', 'pdf-new-xref', 'fb2-existing', 'fb2-no-cover', 'fb2-prefixed', 'fbz-archive', 'fb2-zip']
FIELDS = dict(
    title='Coastal Édition',
    authors='Ada North & Rodrigo Silva Costa',
    publisher='Quay Press',
    tags='Harbour, Birds',
    comments='<p>Shelf <strong>notes</strong> and <a href="https://example.org">guide</a>.</p><p>Second paragraph.</p>',
    series='Field Atlas',
    series_index='2.5',
    pubdate='2012-03-04',
    languages='fra, deu',
    identifiers='isbn:9780306406157, doi:10.1234/example',
    rating='8',
    author_sort='North, Ada & Costa, Rodrigo Silva',
    title_sort='Atlas, Coastal',
)
FB = 'http://www.gribuser.ru/xml/fictionbook/2.0'
XL = 'http://www.w3.org/1999/xlink'
CASES_BYTES = b'<section><title><p>Original coast</p></title><p>Keep the publisher body intact.</p></section>'


def pdf_fixture(path, with_xmp):
    action = b'q 1 0 0 rg 0 0 60 80 re f 0 0 1 rg 60 0 60 80 re f Q'
    stream = lambda opts, data: b'<< ' + opts + b' /Length ' + str(len(data)).encode() + b' >>\nstream\n' + data + b'\nendstream'
    xml = b'<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:stock="urn:publisher" xmlns:dc="http://purl.org/dc/elements/1.1/" stock:contract="blue"><stock:edition>Keep this property</stock:edition><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Old Atlas</rdf:li></rdf:Alt></dc:title></rdf:Description></rdf:RDF></x:xmpmeta>'
    objects = [
        b'<< /Type /Catalog /Pages 2 0 R ' + (b'/Metadata 7 0 R' if with_xmp else b'') + b' >>',
        b'<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>',
        b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Resources << >> /Contents 4 0 R /Annots [8 0 R] >>',
        stream(b'', action),
        b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Resources << >> /Contents 6 0 R >>',
        stream(b'', b'0 1 0 rg 0 0 120 80 re f'),
        stream(b'/Type /Metadata /Subtype /XML', xml),
        b'<< /Type /Annot /Subtype /Link /Rect [0 0 1 1] /Dest [5 0 R /Fit] >>',
        b'<< /Title (Old Atlas) /Author (Original Author) /PrivateEdition (Keep this Info) >>',
    ]
    data = bytearray(b'%PDF-1.5\n%\xe2\xe3\xcf\xd3\n')
    loc = [0]
    for i, o in enumerate(objects, 1):
        loc.append(len(data))
        data.extend(f'{i} 0 obj\n'.encode() + o + b'\nendobj\n')
    end = len(data)
    data.extend(f'xref\n0 {len(loc)}\n0000000000 65535 f \n'.encode())
    for pos in loc[1:]:
        data.extend(f'{pos:010} 00000 n \n'.encode())
    data.extend(f'trailer\n<< /Size {len(loc)} /Root 1 0 R /Info 9 0 R >>\nstartxref\n{end}\n%%EOF\n'.encode())
    path.write_bytes(data)


def inputs(root, name):
    from PIL import Image

    for n, col in [('new.png', 'lime'), ('cover.png', 'red'), ('ill.png', 'blue')]:
        Image.new('RGB', (48, 32), col).save(root / n)
    if name.startswith('pdf'):
        path = root / 'book.pdf'
        pdf_fixture(path, name != 'pdf-no-xmp')
        if name == 'pdf-new-xref':
            from calibre_extensions.podofo import PDFDoc

            doc = PDFDoc()
            doc.open(str(path))
            doc.save(str(root / 'rewritten.pdf'))
            (root / 'rewritten.pdf').replace(path)
        return path
    path = root / ('book.fbz' if name == 'fbz-archive' else 'book.fb2')
    image = '' if name == 'fb2-no-cover' else '<coverpage><image l:href="#old.png"/></coverpage>'
    body = f'<FictionBook xmlns="{FB}" xmlns:l="{XL}"><description><title-info><genre>old</genre><author><nickname>Original</nickname></author><book-title>Old Atlas</book-title>{image}<lang>en</lang></title-info><publish-info><isbn>9780140327243</isbn></publish-info><document-info><id>unchanged-edition-id</id></document-info></description><body>{CASES_BYTES.decode()}<image l:href="#illustration"/></body><binary id="illustration" content-type="image/png">{base64.b64encode((root / "ill.png").read_bytes()).decode()}</binary><binary id="old.png" content-type="image/png">{base64.b64encode((root / "cover.png").read_bytes()).decode()}</binary></FictionBook>'
    if name == 'fb2-prefixed':
        ET.register_namespace('fb', FB)
        ET.register_namespace('l', XL)
        body = ET.tostring(ET.fromstring(body), encoding='unicode')
    if name in ('fbz-archive', 'fb2-zip'):
        with ZipFile(path, 'w', compression=ZIP_DEFLATED) as z:
            z.writestr('book/data.fb2', body)
            z.writestr('extras/publisher.txt', 'Keep the publisher attachment')
    else:
        path.write_text(body, encoding='utf-8')
    return path


def info(book):
    from calibre.ebooks.metadata import pdf, fb2

    with book.open('rb') as f:
        return (pdf if book.suffix == '.pdf' else fb2).get_metadata(f)


def edit_stock(path, root):
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.ebooks.metadata import pdf, fb2
    from calibre.utils.date import parse_date

    m = Metadata(FIELDS['title'], FIELDS['authors'].split(' & '))
    for key in ('publisher', 'comments', 'series', 'title_sort', 'author_sort'):
        setattr(m, key, FIELDS[key])
    m.series_index = float(FIELDS['series_index'])
    m.rating = float(FIELDS['rating'])
    m.tags = FIELDS['tags'].split(', ')
    m.languages = FIELDS['languages'].split(', ')
    m.pubdate = parse_date(FIELDS['pubdate'])
    m.set_identifiers({'isbn': '9780306406157', 'doi': '10.1234/example'})
    m.cover_data = ('png', (root / 'new.png').read_bytes())
    with path.open('r+b') as f:
        (pdf if path.suffix == '.pdf' else fb2).set_metadata(f, m)


def fb_book(path):
    from zipfile import is_zipfile

    if is_zipfile(path):
        with ZipFile(path) as z:
            return z.read(next(n for n in z.namelist() if n.endswith('.fb2')))
    return path.read_bytes()


def sample(data):
    from io import BytesIO
    from PIL import Image

    with Image.open(BytesIO(data)) as im:
        colors = []
        for x, y in ((0.25, 0.5), (0.75, 0.5)):
            pix = im.convert('RGB').getpixel((int(im.width * x), int(im.height * y)))
            colors.append('rgb'[max(range(3), key=lambda c: pix[c])] if max(pix) - min(pix) > 100 else 'neutral')
        return colors


def run(engine, name):
    from calibre.utils.localization import canonicalize_lang
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        path = inputs(root, name)
        base = path.read_bytes()
        pdf = path.suffix == '.pdf'
        if engine == 'stock':
            edit_stock(path, root)
        else:
            (root / 'case.json').write_text(json.dumps({'filename': path.name, 'edit': True, 'fields': FIELDS, 'cover': True}))
            cmd = [os.environ['CALIBRE_FORMAT_TEST'], '--ignored', '--exact', 'gui_metadata_fixture']
            subprocess.run(cmd, env=dict(os.environ, CALIBRE_PUBLICATION_FIXTURE=str(root)), check=True, capture_output=True, timeout=120)
            if pdf:
                assert path.read_bytes().startswith(base), 'page objects and original file bytes must remain intact'
            elif name in ('fbz-archive', 'fb2-zip'):
                with ZipFile(path) as z:
                    assert z.read('extras/publisher.txt') == b'Keep the publisher attachment'
        m = info(path)
        physical = sample(m.cover_data[1])
        obs = dict(
            title=m.title,
            authors=m.authors,
            publisher=m.publisher,
            comments=(m.comments or '').strip(),
            series=m.series,
            series_index=m.series_index,
            year=m.pubdate.year if m.pubdate else None,
            tags=m.tags,
            identifiers=m.get_identifiers(),
            languages=[canonicalize_lang(v) for v in m.languages],
            colors=physical,
        )
        assert m.title == FIELDS['title'] and m.authors == FIELDS['authors'].split(' & '), obs
        assert physical == (['r', 'b'] if pdf else ['g', 'g']), obs
        if pdf:
            from calibre_extensions.podofo import PDFDoc

            doc = PDFDoc()
            doc.open(str(path))
            assert doc.page_count() == 2
            if name != 'pdf-no-xmp':
                x = ET.fromstring(doc.get_xmp_metadata())
                assert x.findtext('.//{urn:publisher}edition') == 'Keep this property'
            obs.update(author_sort=m.author_sort, title_sort=m.title_sort, rating=m.rating)
        else:
            tree = ET.fromstring(fb_book(path))
            assert tree.findtext('.//{*}document-info/{*}id') == 'unchanged-edition-id'
            assert base64.b64decode(tree.find(".//{*}binary[@id='illustration']").text) == (root / 'ill.png').read_bytes()
            assert tree.find('.//{*}body/{*}section/{*}p').text == 'Keep the publisher body intact.'
        if engine != 'stock':
            native = json.loads((root / 'native.json').read_text())
            native['year'] = int(native['pubdate'][:4])
            native['comments'] = (native['comments'] or '').strip()
            native['colors'] = sample((root / 'native-cover').read_bytes())
            for k, v in obs.items():
                assert native[k] == v, (name, k, native[k], v)
        print(json.dumps(obs, sort_keys=True, ensure_ascii=False))


if __name__ in ('__main__', 'site'):
    if len(sys.argv) > 1:
        run(*sys.argv[1:])
    else:
        import shlex

        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            inputs = p / 'inputs.jsonl'
            inputs.write_text(''.join(json.dumps({'name': n, 'args': [n]}) + '\n' for n in CASES))
            stock = Path(os.environ['CALIBRE_BIN_DIR']) / 'calibre-debug'
            runner = 'import sys;p=sys.argv.pop(1);sys.argv[0]=p;exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))'
            py = [str(stock), '-c', runner, '--', str(Path(__file__).resolve())]
            tool = os.environ.get('RUST_ANYTHING', 'rust-anything')
            subprocess.run([tool, 'app', 'record', tmp, '--inputs', inputs, '--no-traps', '--timeout', '120', '--', *py, 'stock'], check=True)
            for n in CASES:
                assert json.loads((p / 'rust/app-cases' / (n + '.stdout')).read_text())['title'] == FIELDS['title']
            subprocess.run([tool, 'app', 'replay', tmp, '--build', shlex.join([*py, 'native']), '--timeout', '120'], check=True)
