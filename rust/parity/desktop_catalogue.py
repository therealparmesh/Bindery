"""Compare desktop catalogue exports with calibre 9.20 using disposable book records."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

def original(root):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.library.catalogs.bibtex import BIBTEX
    from calibre.library.catalogs.csv_xml import CSV_XML
    from types import SimpleNamespace
    lib = root / 'Library'
    db = LibraryDatabase(str(lib))
    api = db.new_api
    api.create_custom_column('shelf', 'Shelf', 'text', False)
    db.close()
    db = LibraryDatabase(str(lib))
    api = db.new_api
    for title, authors in [('The Côte, "Ledger"', ['Ana García', 'John Roe']), ('Atlas & Maps', ['Ed Smith'])]:
        metadata = Metadata(title, authors)
        metadata.languages = ['eng', 'fra']
        if title.startswith('The'):
            metadata.series = 'Maps'
            metadata.series_index = 2.5
            metadata.rating = 7
            metadata.tags = ['Waters', 'Travel']
            metadata.set_identifier('isbn', '9780156030304')
        book = api.create_book_entry(metadata)
        path = root / 'book.txt'
        path.write_text(title)
        api.add_format(book, 'TXT', str(path))
        if book == 1:
            api.set_field('#shelf', {book: 'First'})
    db.close()
    db = LibraryDatabase(str(lib))
    for ext in ('csv', 'xml'):
        for label, fields in [('all', 'all'), ('selected', 'id,title,authors,series,series_index,tags,formats,identifiers,languages,library_name')]:
            opts = SimpleNamespace(fields=fields, verbose=False, ids=[1,2], search_text=None,
                                   connected_device={'is_device_connected':False}, sort_by='id',
                                   library_path=str(lib), catalog_title='My catalogue')
            CSV_XML(None).run(str(root / f'stock-{label}.{ext}'), opts, db)
    for label, fields in [('all', 'all'), ('selected', 'id,title,authors,series,series_index,tags,formats,identifiers,languages,library_name')]:
        opts = SimpleNamespace(fields=fields, verbose=False, ids=[1,2], search_text=None,
                               connected_device={'is_device_connected':False}, sort_by='id',
                               library_path=str(lib), bibfile_enc='utf8', bibfile_enctag='strict',
                               bib_entry='mixed', bib_cit='{authors}{id}', impcit='True', addfiles='True')
        BIBTEX(None).run(str(root / f'stock-{label}.bib'), opts, db)
    db.close()

def compare(reference, root):
    env=dict(os.environ, CATALOGUE_REFERENCE=str(root),CALIBRE_CONFIG_DIRECTORY=str(root/'config'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
    subprocess.run([reference/'calibre-debug','-e',Path(__file__).resolve(),'--','original',root],env=env,check=True)
    subprocess.run(['cargo','test','--locked','--manifest-path','rust/catalogue/Cargo.toml','--test','export_catalogue','--','--ignored'],env=env,check=True)
    for ext in ('epub','azw3','mobi'):
        text=root/f'catalogue-{ext}.txt'
        subprocess.run([reference/'ebook-convert',root/f'catalogue.{ext}',text],env=env,check=True,stdout=subprocess.DEVNULL)
        content=text.read_text(encoding='utf-8-sig')
        for fragment in ('Ledger','García','Atlas','Ed Smith'):
            assert fragment in content, (ext,fragment)
    print('Stock CSV/XML files and all three ebook catalogue readbacks matched.')

if __name__ in ('site','__main__'):
    if sys.argv[1]=='original':
        original(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory() as t:
            compare(Path(sys.argv[1]).resolve(),Path(t).resolve())
