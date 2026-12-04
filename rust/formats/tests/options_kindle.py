"""Replay the EPUB options and native Kindle metadata edits against stock calibre 9.20."""
import argparse
import binascii
import hashlib
import os
import posixpath
import re
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path
from urllib.parse import unquote
from xml.etree import ElementTree as ET
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile


def png(width, height, color):
    def chunk(name, data):
        return struct.pack('>I', len(data)) + name + data + struct.pack('>I', binascii.crc32(name + data))
    raw = (b'\0' + bytes(color) * width) * height
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))


def make_book(path, cover):
    heads = [('a', 'North Pier'), ('b', 'Southern Pier')]
    with ZipFile(path, 'w', compression=ZIP_DEFLATED) as z:
        z.writestr('mimetype', 'application/epub+zip', ZIP_STORED)
        z.writestr('META-INF/container.xml', '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles>'
                   '<rootfile full-path="OPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
        items = ''.join(f'<item href="text/{key}.xhtml" id="{key}" media-type="application/xhtml+xml"/>' for key, _ in heads)
        z.writestr('OPS/package.opf', f'''<package xmlns="http://www.idpf.org/2007/opf" xmlns:opf="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="uid">9780306406157</dc:identifier><dc:title>Nested Harbour</dc:title>
  <dc:creator opf:role="aut" opf:file-as="Reader, Alex">Alex Reader</dc:creator><dc:language>en</dc:language><meta name="cover" content="img"/></metadata>
  <manifest>{items}<item href="art/cover.png" id="img" media-type="image/png"/><item href="styles/page.css" id="style" media-type="text/css"/>
  <item href="toc.ncx" id="toc" media-type="application/x-dtbncx+xml"/></manifest><spine toc="toc"><itemref idref="a"/><itemref idref="b"/></spine></package>''')
        for key, title in heads:
            z.writestr(f'OPS/text/{key}.xhtml', f'''<html xmlns="http://www.w3.org/1999/xhtml"><head><title>{title}</title><link rel="stylesheet" href="../styles/page.css"/></head>
            <body><h1 id="place">{title}</h1><p>The gulls are circling the lighthouse.</p><img src="../art/cover.png" alt="Harbour"/><a href="b.xhtml#place">Go south</a></body></html>''')
        points = ''.join(f'<navPoint id="{key}" playOrder="{i}"><navLabel><text>{title}</text></navLabel><content src="text/{key}.xhtml#place"/></navPoint>'
                         for i, (key, title) in enumerate(heads, 1))
        z.writestr('OPS/toc.ncx', f'<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><docTitle><text>Harbour</text></docTitle><navMap>{points}</navMap></ncx>')
        z.writestr('OPS/art/cover.png', cover)
        z.writestr('OPS/styles/page.css', 'p { background-image: url("../art/cover.png") }')


def target(base, href):
    return posixpath.normpath(posixpath.join(posixpath.dirname(base), unquote(href.split('#')[0])))


def check_epub(path, major, last, dims, flat):
    with ZipFile(path) as z:
        opf = ET.fromstring(z.read('META-INF/container.xml')).find('.//{*}rootfile').get('full-path')
        doc = ET.fromstring(z.read(opf))
        assert doc.get('version').startswith(major)
        manifest = {i.get('id'): i for i in doc.findall('./{*}manifest/{*}item')}
        spine = [manifest[i.get('idref')] for i in doc.findall('./{*}spine/{*}itemref')]
        files = [target(opf, i.get('href')) for i in spine]
        assert all(not flat or '/' not in target(opf, i.get('href')) for i in manifest.values())
        docs = [ET.fromstring(z.read(name)) for name in files]
        toc = next(i for i, d in enumerate(docs) if any('Table of Contents' == ''.join(n.itertext()).strip() for n in d.findall('.//{*}h1')
                                                        + d.findall('.//{*}h2')))
        chapters = [i for i, d in enumerate(docs) if any('lighthouse.' in (n.text or '') for n in d.findall('.//{*}p'))]
        assert len(chapters) == 2
        assert toc > max(chapters) if last else toc < min(chapters)
        links = docs[toc].findall('.//{*}a')
        assert [a.text for a in links] == ['North Pier', 'Southern Pier']
        for anchor in links:
            href = anchor.get('href')
            assert target(files[toc], href) in files
            if '#' in href:
                dest = ET.fromstring(z.read(target(files[toc], href)))
                assert any(n.get('id') == href.split('#')[-1] for n in dest.iter())
        images = [target(opf, i.get('href')) for i in manifest.values() if i.get('media-type') == 'image/png']
        assert len(images) == 1
        assert struct.unpack_from('>II', z.read(images[0]), 16) == dims
        if major == '3':
            assert any('nav' in i.get('properties', '').split() for i in manifest.values())
            assert doc.find('.//{*}meta[@property="dcterms:modified"]') is not None
        else:
            assert doc.find('{*}spine').get('toc') in manifest
        for i in chapters:
            assert target(files[i], docs[i].find('.//{*}img').get('src')) == images[0]
            for link in docs[i].findall('.//{*}link'):
                assert target(files[i], link.get('href')) in z.namelist()
        if flat and path.name.startswith('native'):
            css = next(i for i in manifest.values() if i.get('media-type') == 'text/css')
            css_path = target(opf, css.get('href'))
            image = re.search(r'url\("([^"]+)"\)', z.read(css_path).decode())[1]
            assert target(css_path, image) == images[0]


def records(path):
    data = path.read_bytes()
    count = struct.unpack_from('>H', data, 76)[0]
    offsets = [struct.unpack_from('>I', data, 78 + 8*i)[0] for i in range(count)] + [len(data)]
    return [data[a:b] for a, b in zip(offsets, offsets[1:])]


def exth(header):
    off = 16 + struct.unpack_from('>I', header, 20)[0]
    assert header[off:off+4] == b'EXTH'
    result = []
    count = struct.unpack_from('>I', header, off+8)[0]
    pos = off+12
    for _ in range(count):
        kind, size = struct.unpack_from('>II', header, pos)
        result.append((kind, header[pos+8:pos+size]))
        pos += size
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('calibre_bin', type=Path)
    parser.add_argument('native_cli', type=Path)
    args = parser.parse_args()
    native = args.native_cli.resolve()
    bin_dir = args.calibre_bin.resolve()
    exe = '.exe' if os.name == 'nt' else ''
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(work/'preferences'), CALIBRE_IGNORE_CUSTOM_PLUGINS='1', QT_QPA_PLATFORM='offscreen')
        env.pop('CALIBRE_DEVELOP_FROM', None)
        def run(*cmd, **kwargs):
            result = subprocess.run(cmd, cwd=work, env=env, capture_output=True, text=True, **kwargs)
            if result.returncode:
                raise ValueError(f'{cmd}: {result.stdout}\n{result.stderr}')
            return result.stdout

        convert, meta = [bin_dir/(name+exe) for name in ('ebook-convert', 'ebook-meta')]
        assert '9.20.0' in run(convert, '--version')
        book = work/'nested.epub'
        make_book(book, png(400, 240, (20, 70, 140)))
        original_hash = hashlib.sha256(book.read_bytes()).digest()
        for version, last, dims in [('2', False, (64,38)), ('3', True, (80,48))]:
            flags = ['--epub-version', version, '--epub-inline-toc', '--epub-max-image-size', '80x64' if last else '64x80']
            flags.append('--epub-toc-at-end' if last else '--epub-flatten')
            for kind, cmd in [('stock', [convert]), ('native', [native, 'ebook-convert'])]:
                out = work/f'{kind}{version}.epub'
                run(*cmd, book, out, *flags)
                check_epub(out, version, last, dims, not last)
                assert 'Nested Harbour' in run(meta, out), out.name
        profile=work/'with-oversized-cover.epub'
        make_book(profile,png(1900,2400,(10,20,30)))
        for setting in ('profile','none','0x64'):
            dims=[]
            for engine,cmd in [('stock',[convert]),('native',[native,'ebook-convert'])]:
                out=work/(engine+'-bounds.epub')
                run(*cmd,profile,out,'--epub-max-image-size',setting)
                with ZipFile(out) as z:
                    member=next(n for n in z.namelist() if n.endswith('.png'))
                    dims.append(struct.unpack_from('>II',z.read(member),16))
            assert dims[0]==dims[1],(setting,dims)
        # Ordinary non-EPUB input must survive the default EPUB 2 conversion as well.
        text=work/'plain.txt'
        text.write_text('The copper lantern warmed the quay.\n\nLa fenêtre donne sur la mer.')
        run(native,'ebook-convert',text,work/'plain.epub')
        run(convert,work/'plain.epub',work/'readback.txt')
        assert 'La fenêtre donne sur la mer.' in (work/'readback.txt').read_text(encoding='utf-8-sig')
        # The converters may be called repeatedly on generated books. Keep a single inline TOC.
        repeated=work/'native-reordered.epub'
        run(native,'ebook-convert',work/'native2.epub',repeated,'--epub-version=3','--epub-inline-toc','--epub-toc-at-end')
        check_epub(repeated,'3',True,(64,38),True)
        down=work/'native-down.epub'
        run(native,'ebook-convert',repeated,down,'--epub-version=2','--epub-inline-toc')
        check_epub(down,'2',False,(64,38),True)
        assert hashlib.sha256(book.read_bytes()).digest() == original_hash
        print('EPUB 2 and EPUB 3 matched calibre 9.20 navigation labels, order, fragment links, image dimensions, resource targets and package version.')
        env.update(COMP_LINE='ebook-convert book.html .epub --epub', COMP_POINT='36')
        assert run(native, 'calibre-complete') == (Path(__file__).resolve().parents[2]/'app-cases/conversion-options.stdout').read_text()
        replacement = work/'art.png'
        replacement.write_bytes(png(99, 151, (170, 45, 80)))
        for ext in ('mobi','azw3'):
            bare=work/('imageless.'+ext)
            run(convert,text,bare)
            old=records(bare)
            run(convert,bare,work/'before-bare.txt')
            body_before=(work/'before-bare.txt').read_bytes()
            assert b'The copper lantern' in body_before
            assert not any(k==201 for k,v in exth(old[0]))
            run(native,'ebook-meta',bare,'--cover',replacement)
            added=records(bare)
            assert len(added)==len(old)+1 and added[1:-2]==old[1:-1] and added[-1]==old[-1] and added[-2]==replacement.read_bytes()
            run(meta,bare,'--get-cover',work/'new-jacket.jpg')
            assert (work/'new-jacket.jpg').stat().st_size
            run(convert,bare,work/'read-bare.txt')
            assert (work/'read-bare.txt').read_bytes()==body_before
            run(native,'ebook-meta',bare,'--cover','')
            run(meta,bare,'--get-cover',work/'cleared.jpg')
            assert not (work/'cleared.jpg').exists() and records(bare)[1:]==added[1:]
        print('Originally imageless, stock-generated MOBI/AZW3 received a new cover record and cleared it again with their original body records intact.')
        for name, opts in [('book.mobi', []), ('book.azw3', []), ('joint.mobi', ['--mobi-file-type', 'both'])]:
            path = work/name
            run(convert, book, path, *opts)
            before = records(path)
            run(convert, path, work/'before.txt')
            body = (work/'before.txt').read_bytes()
            art = work/'extracted.png'
            changed = run(native, 'ebook-meta', path, '--title', 'Northern Shores', '--authors', 'Ada North & Zoë South', '--publisher', 'Harbour Press',
                          '--tags', 'fiction, coast', '--language', 'fr', '--comments', 'A new tide.', '--cover', replacement, '--get-cover', art)
            assert 'Northern Shores' in changed and 'Ada North & Zoë South' in changed and art.read_bytes() == replacement.read_bytes()
            stock = run(meta, path, '--get-cover', work/'stock-cover.jpg')
            for value in ('Northern Shores', 'Ada North & Zoë South', 'Harbour Press', 'fiction', 'coast', 'A new tide.', 'fra'):
                assert value in stock, (value, stock)
            debug = bin_dir/('calibre-debug'+exe)
            inspection = run(debug, '-c', "from PIL import Image; im=Image.open('stock-cover.jpg').convert('RGB');print(im.size,im.getpixel((0,0)))")
            nums = [int(s) for s in re.findall(r'\d+', inspection.strip().splitlines()[-1])]
            assert nums[:2] == [99,151] and all(abs(a-b)<4 for a,b in zip(nums[2:], (170,45,80))), inspection
            run(convert, path, work/'after.txt')
            assert (work/'after.txt').read_bytes() == body
            after = records(path)
            assert len(before) == len(after)
            old_exth = exth(before[0])
            header_ids = {0, *(int.from_bytes(v,'big') for k,v in old_exth if k==121 and int.from_bytes(v,'big')!=0xffffffff)}
            first_image = struct.unpack_from('>I',before[0],108)[0]
            allowed = header_ids | {first_image + int.from_bytes(v,'big') for k,v in old_exth if k in (201,202)}
            assert all(a == b for i,(a,b) in enumerate(zip(before,after)) if i not in allowed)
            edited = {100,101,103,105,201,203,503,524}
            for i in header_ids:
                assert [(k,v) for k,v in exth(before[i]) if k not in edited] == [(k,v) for k,v in exth(after[i]) if k not in edited]
                assert [v for k,v in exth(after[i]) if k==503] == [b'Northern Shores']
                assert struct.unpack_from('>I',after[i],92)[0]==12  # MOBI primary French locale
            # Model a valid book without designated cover/thumbnail tags. Its first image is
            # still a body resource and must survive the addition of separate jacket artwork.
            if name!='joint.mobi':
                bare=work/('no-designation-'+name)
                data=bytearray(path.read_bytes())
                start=struct.unpack_from('>I',data,78)[0]
                ext=start+16+struct.unpack_from('>I',data,start+20)[0]
                pos=ext+12
                for _ in range(struct.unpack_from('>I',data,ext+8)[0]):
                    code,length=struct.unpack_from('>II',data,pos)
                    if code in (201,202,203):
                        struct.pack_into('>I',data,pos,9000+code)
                    pos+=length
                bare.write_bytes(data)
                old=records(bare)
                run(native,'ebook-meta',bare,'--cover',replacement)
                new=records(bare)
                assert len(new)==len(old)+1 and new[1:-2]==old[1:-1] and new[-1]==old[-1]
                assert new[-2]==replacement.read_bytes()
                assert 'Northern Shores' in run(meta,bare,'--get-cover',work/'added-cover.jpg')
                run(convert,bare,work/'added.txt')
                assert (work/'added.txt').read_bytes()==body
            blocked=work/('encrypted-'+name)
            data=bytearray(path.read_bytes())
            offset=struct.unpack_from('>I',data,78)[0]
            data[offset+12:offset+14]=b'\0\2'
            blocked.write_bytes(data)
            assert subprocess.run([native,'ebook-meta',blocked,'--title','blocked'],capture_output=True).returncode
            assert blocked.read_bytes() == data
            print(f'{name}: stock reopened edited metadata and artwork, stock-extracted body unchanged; {len(before)-len(allowed)} other records byte-identical.')


        textile=(Path(__file__).resolve().parent/'fixtures/lighthouse.textile')
        for formatted,expected in [
            ('textile',['h1. The lighthouse at dusk','*bright lantern*','_harbour steps_',"* Caf{e'} on the quay",'* 港の灯り','|_. Port |_. Signal |','|Brest |Two lights |','bq. Always check the tide.','"logbook":https://example.org/lighthouse']),
            ('markdown',['# The lighthouse at dusk','**bright lantern**','*harbour steps*','+ Café on the quay','+ 港の灯り','> Always check the tide.','[logbook](https://example.org/lighthouse)']),
        ]:
            for engine,cmd in [('stock',[convert]),('native',[native,'ebook-convert'])]:
                txt=work/(engine+formatted+'.txt')
                run(*cmd,textile,txt,'--txt-output-formatting',formatted,'--keep-links','--unsmarten-punctuation')
                text=txt.read_text()
                assert all(s in text for s in expected),(formatted, engine, text)
        print('Stock and native formatted TXT contain the same tested Textile/Markdown headings, emphasis, Unicode lists, quotations and links; Textile also preserves table markup and punctuation tokens.')

        library=work/'Calibre Library'
        def db(command,*args):
            return run(native,'calibredb',command,'--with-library',library,*args)
        db('create')
        db('add',work/'book.mobi')
        db('add_format','1',work/'book.azw3')
        db('set_metadata','1','--field','title:Library jacket','--field','authors:Eve North & Alex South','--field','cover:'+str(replacement))
        original_files={p.suffix:records(p) for p in library.rglob('*') if p.suffix.lower() in ('.mobi','.azw3')}
        assert len(original_files)==2
        for fmt in ('mobi','azw3'):
            db('embed_metadata','1','--only-formats',fmt)
        for path in library.rglob('*'):
            if path.suffix not in original_files:
                continue
            info=run(meta,path,'--get-cover',work/'library-cover.jpg')
            assert 'Library jacket' in info and 'Eve North & Alex South' in info
            assert records(path)[1]==original_files[path.suffix][1]
        db('set_metadata','1','--field','title:Title for export')
        db('export','1','--to-dir',work/'export','--formats','mobi,azw3')
        for suffix in ('mobi','azw3'):
            attached=next(library.rglob('*.'+suffix))
            exported=next((work/'export').rglob('*.'+suffix))
            assert 'Title for export' in run(meta,exported)
            assert 'Library jacket' in run(meta,attached)
            assert records(exported)[1]==original_files[attached.suffix][1]
        print('Catalogue attached MOBI/AZW3 embedded title, author order and jacket; exported Kindle copies received newer catalogue title and left the originals intact.')


if __name__ == '__main__':
    main()
