"""Compare the native Textile import with a book converted by stock calibre."""
import argparse
import os
import subprocess
import tempfile
from pathlib import Path
from xml.etree import ElementTree as ET
from zipfile import ZipFile


def contents(epub):
    with ZipFile(epub) as z:
        opf_name = ET.fromstring(z.read('META-INF/container.xml')).find('.//{*}rootfile').attrib['full-path']
        opf = ET.fromstring(z.read(opf_name))
        names = {n.get('id'): n.get('href') for n in opf.findall('.//{*}manifest/{*}item')}
        sections = []
        for ref in opf.findall('.//{*}spine/{*}itemref'):
            member = (Path(opf_name).parent / names[ref.get('idref')]).as_posix()
            sections.append(ET.fromstring(z.read(member)))
    words = {}
    for tag in ('h1', 'strong', 'em', 'li', 'th', 'td', 'blockquote', 'a'):
        words[tag] = [' '.join(''.join(e.itertext()).split()) for tree in sections for e in tree.iter() if e.tag.split('}')[-1] == tag]
    return words


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('reference', type=Path, help='Stock ebook-convert')
    p.add_argument('native', type=Path, help='Native ebook-convert alias or formats convert example')
    a = p.parse_args()
    source = Path(__file__).absolute().parent / 'fixtures/lighthouse.textile'
    with tempfile.TemporaryDirectory() as temp:
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(Path(temp) / 'settings'), CALIBRE_CACHE_DIRECTORY=str(Path(temp) / 'cache'))
        env.pop('CALIBRE_DEVELOP_FROM', None)
        results = []
        for i, exe in enumerate([a.reference, a.native]):
            epub = Path(temp) / f'book{i}.epub'
            command = [exe.absolute()]
            if exe.stem == 'calibre-cli':
                command.append('ebook-convert')
            subprocess.run([*command, source, epub], env=env, check=True, stdout=subprocess.DEVNULL)
            results.append(contents(epub))
        for tag, expected in {'h1':['The lighthouse at dusk'], 'strong':['bright lantern'], 'em':['harbour steps'], 'li':['Café on the quay','港の灯り'], 'th':['Port','Signal'], 'td':['Brest','Two lights','Oslo','One light'], 'blockquote':['Always check the tide.'], 'a':['logbook']}.items():
            for projection in results:
                assert all(t in projection[tag] for t in expected), (tag, expected, projection)
    print('Stock and native EPUBs preserve Textile headings, emphasis, Unicode list items, table cells, quotations and links.')
