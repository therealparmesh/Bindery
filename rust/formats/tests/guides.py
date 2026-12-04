"""Check multi-chapter Kindle and Kobo conversion using calibre's six bundled user guides."""
import argparse
import os
import json
import posixpath
import re
import subprocess
import tempfile
import unicodedata
import urllib.parse
import xml.etree.ElementTree as ET
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[3]


def inspect(path, by_chapter=False):
    with ZipFile(path) as archive:
        package = ET.fromstring(archive.read('META-INF/container.xml')).find('.//{*}rootfile').get('full-path')
        opf = ET.fromstring(archive.read(package))
        manifest = {item.get('id'): (posixpath.normpath(posixpath.join(posixpath.dirname(package), urllib.parse.unquote(item.get('href')))), item.get('media-type')) for item in opf.findall('.//{*}manifest/{*}item')}
        spine = [manifest[i.get('idref')][0] for i in opf.findall('.//{*}spine/{*}itemref')]
        resources = {member: archive.read(member) for member, mime in manifest.values() if mime and (mime.startswith('image/') or mime == 'text/css')}
        paragraphs = []
        for member in spine:
            group=[] if by_chapter else paragraphs
            if by_chapter: paragraphs.append(group)
            root = ET.fromstring(archive.read(member))
            for el in root.iter():
                if el.tag.rsplit('}', 1)[-1] in {'p','li','h1','h2','h3','td'}:
                    text = unicodedata.normalize('NFKC', ''.join(el.itertext())).casefold()
                    words = ' '.join(re.findall(r'\w+', text))
                    if words:
                        group.append(words)
        return spine, resources, paragraphs


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('cli', type=Path, help='Native calibre-cli')
    p.add_argument('reference', type=Path, help='Stock ebook-convert')
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(Path(temp) / 'settings'), CALIBRE_CACHE_DIRECTORY=str(Path(temp) / 'cache'))
        env.pop('CALIBRE_DEVELOP_FROM', None)
        work = Path(temp)
        for book in sorted((ROOT / 'resources/quick_start').glob('*.epub')):
            original, art, text = inspect(book)
            kobo = work / (book.stem + '.kepub')
            kindle = work / (book.stem + '.azw3')
            returned = work / (book.stem + '.epub')
            for output in [kobo, kindle]:
                subprocess.run([args.cli.absolute(), 'ebook-convert', book, output], env=env, check=True, timeout=100)
            spine, images, kobo_groups = inspect(kobo, by_chapter=True)
            kobo_text = [paragraph for group in kobo_groups for paragraph in group]
            assert original == spine and text == kobo_text and all(images[n] == b for n,b in art.items()), book
            stock_kobo=work / (book.stem + '-stock.kepub')
            subprocess.run([args.reference.absolute(), book, stock_kobo], env=env, check=True, timeout=180, stdout=subprocess.DEVNULL)
            _, _, stock_groups=inspect(stock_kobo, by_chapter=True)
            assert kobo_groups == stock_groups, (book, 'Kobo chapter boundaries or reading order differ from stock')
            subprocess.run([args.reference.absolute(), kindle, returned], env=env, check=True, timeout=180, stdout=subprocess.DEVNULL)
            _, _, readback = inspect(returned)
            combined = ' '.join(readback)
            # Compare nonoverlapping twelve-word excerpts from every paragraph.
            excerpts = []
            for para in text:
                words = para.split()
                excerpts.extend(' '.join(words[i:i+12]) for i in range(0,len(words)-7,12))
            matches = sum(e in combined for e in excerpts)
            print(json.dumps(dict(guide=book.stem, kobo_chapters=len(spine), preserved_images_and_styles=len(art), kobo_paragraphs=len(text), kindle_excerpts=matches, expected_excerpts=len(excerpts))), flush=True)
            if not excerpts or matches * 100 < 95 * len(excerpts):
                raise RuntimeError(f'Kindle read-back retained fewer than 95% of excerpts from {book.name}')


if __name__ == '__main__':
    main()
