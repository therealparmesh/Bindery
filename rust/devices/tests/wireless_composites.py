"""Compare a wireless peer's actual library and book payloads to calibre 9.20."""
from pathlib import Path
from tempfile import TemporaryDirectory
import json
import os
import subprocess
from wireless import Reader

REFERENCE = """
from calibre.constants import numeric_version
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
from calibre.ebooks.metadata.book.json_codec import JsonCodec
from io import BytesIO
from pathlib import Path
import json,sys
if numeric_version!=(9,20,0): raise RuntimeError(numeric_version)
root=Path(sys.argv[-1]); library=root/'Fixture Library'
db=LibraryDatabase(str(library))
for key,title,template,multi in [('booklabel','Book label','{title} / {authors}',False),('many','Many','{tags}',True)]:
 db.new_api.create_custom_column(key,title,'composite',multi,display={'composite_template':template,'composite_sort':'text','make_category':multi})
db.close()
db=LibraryDatabase(str(library));a=db.new_api
mi=Metadata('South Shore',['Ada Gate','Lou Marsh']);mi.tags=['Coast','Travel'];key=a.create_book_entry(mi)
a.add_format(key,'EPUB',BytesIO(b'reader fixture for metadata'))
mi=a.get_metadata(key);fields=a.field_metadata.all_metadata()
out={'fields':{k:fields[k] for k in ('#booklabel','#many')},'values':JsonCodec().encode_metadata_attr(mi,'user_metadata')}
(root/'original.json').write_text(json.dumps(out,default=str))
db.close()
"""
def main():
    crate=Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--locked','--manifest-path',crate/'Cargo.toml','--example','wireless_fixture'],check=True)
    target=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))['target_directory']
    exe=Path(target)/'debug/examples'/('wireless_fixture.exe' if os.name=='nt' else 'wireless_fixture')
    with TemporaryDirectory() as tmp:
        root=Path(tmp); env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(root/'configuration'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        subprocess.run([Path(env['CALIBRE_BIN_DIR'])/'calibre-debug','-c',"exec("+repr(REFERENCE)+",{})",'--',root],env=env,check=True)
        expected=json.loads((root/'original.json').read_text())
        with subprocess.Popen([exe,root,'wire-test',root/'Fixture Library'],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as proc:
            def ask(op):
                proc.stdin.write(json.dumps({'op':op})+'\n');proc.stdin.flush()
                return json.loads(proc.stdout.readline())
            service=json.loads(proc.stdout.readline()); reader=Reader()
            reader.connect(('127.0.0.1',service['port']),'wire-test')
            try:
                assert ask('event')['connected']=='Fixture Reader'
                assert ask('send_library') is True
                assert 'books' in ask('event')
                for k,original in expected['fields'].items():
                    actual=reader.library['fieldMetadata'][k]
                    assert actual==original,(k,actual,original)
                (metadata,_),=reader.store.values()
                assert metadata['user_metadata']==expected['values'],(metadata['user_metadata'],expected['values'])
                assert 'template_fields' not in metadata and 'stored' not in metadata
            finally:
                proc.stdin.close()
                proc.wait(timeout=15)
                reader.join()
        print("Original schema and both computed values matched the wireless handshake and transferred metadata")
if __name__=='__main__':main()
