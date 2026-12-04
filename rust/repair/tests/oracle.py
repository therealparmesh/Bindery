"""Record the upstream plugin's real plan and compare the native edition and field decisions."""
import argparse
import json
import os
import shutil
import shlex
import subprocess
import sys
import tempfile
from contextlib import nullcontext
from datetime import datetime
from pathlib import Path
from threading import Event

ISBN='9781736110591'
PRINT='9781736110577'
ASIN='B012345678'
STORES=('Google Books','Amazon Kindle','Barnes & Noble')


COVER_CASES = {
    'cover-source-order': ('', '', [(2,'navy900'),(1,'navy800'),(0,'navy700')]),
    'cover-source-fallback': ('', '', [(2,'navy900'),(1,'navy800')]),
    'cover-good-library': ('navy700', '', [(1,'navy1200')]),
    'cover-empty-library': ('', '', [(1,'navy1200')]),
    'cover-upgrade-small': ('navy250', '', [(1,'navy1200')]),
    'cover-different-library': ('red800', '', [(1,'navy1200')]),
    'cover-mixed-stores': ('', '', [(1,'red800'),(0,'navy1200')]),
    'cover-embedded-differs': ('', 'red800', [(0,'navy800')]),
    'cover-independent-confirmation': ('', 'red800', [(0,'navy800'),(2,'navy800')]),
    'cover-embedded-tiebreak': ('', 'red800', [(0,'navy800'),(2,'red800')]),
    'cover-oversize-library': ('oversize', '', [(0,'red800')]),
    'cover-failed-download': ('', '', [(1,'offline')]),
    'cover-ignore-small': ('', '', [(1,'navy180')]),
}


def cover_fixture():
    import runpy
    from PIL import Image
    source = Path(os.environ['REPAIR_ORIGINAL']) / 'ebook-metadata-repair/tests/integration.py'
    make = runpy.run_path(str(source))['artwork']
    directory = Path(os.environ['REPAIR_ART'])
    directory.mkdir(exist_ok=True)
    for size in (180,250,700,800,900,1200):
        (directory / f'navy{size}').write_bytes(make('navy',size))
    (directory/'red800').write_bytes(make('red',800))
    Image.new('RGB',(5200,5200),'navy').save(directory/'oversize','JPEG')


def case(name):
    if name in COVER_CASES:
        current,embedded,offers=COVER_CASES[name]
        return dict(directory=os.environ['REPAIR_ART'], current=current, embedded=embedded, offers=[(STORES[i],key) for i,key in offers])
    original=dict(title='Imported Title',authors=['N. Bhatia'],title_sort='Imported Title',author_sort='Bhatia, N.',publisher='Old Press',pubdate=None,
                  languages=['eng'],series='Old Series',series_index=5.,identifiers={'isbn':PRINT,'amazon':ASIN,'custom':'123'},comments='Personal note',tags=['mine'],rating=3.)
    evidence=dict(title='Bitcoin Age',authors=['Nik Bhatia'],isbns=[PRINT,ISBN],asins=[ASIN],labelled=[ISBN])
    base=dict(source=STORES[2],title='Bitcoin Age',authors=['Nik Bhatia'],publisher='The Bitcoin Layer',pubdate='2025-03-17',language='eng',series='',number=None,covers=[],needs_ebook_evidence=False,listed_isbn='')
    rows={STORES[2]+'|'+ISBN:[dict(base)]}
    mode='merge'
    failures=[]
    def put(i,k,**v):rows[STORES[i]+'|'+k]=[base|dict(source=STORES[i])|v]
    if name=='wipe':mode='wipe'
    if name=='wipe-unsupported':mode='wipe';rows={}
    if name=='source-outage':mode='wipe';failures=[STORES[0]+'|'+ISBN];put(2,ISBN,publisher='',pubdate='',language='')
    if name=='conflicting-authors':put(2,ISBN,authors=['Someone Else'])
    if name=='retailer-subtitle':put(2,ISBN,title='Bitcoin Age: Notes on Bitcoin')
    if name=='different-subtitles':evidence['title']='Bitcoin Age: Another Book';put(2,ISBN,title='Bitcoin Age: Completely Different Book')
    if name=='high-priority-publisher':put(0,ISBN,publisher='Google Press',pubdate='2025')
    if name=='conflicting-provider-records':
        put(0,ISBN,publisher='Google Press');rows[STORES[0]+'|'+ISBN].append(base|dict(source=STORES[0],publisher='Another Press'))
    if name=='unlabelled-feed-only':evidence['labelled']=[];evidence['asins']=[];rows={};put(0,ISBN,needs_ebook_evidence=True)
    if name=='labelled-feed-only':rows={};put(0,ISBN,needs_ebook_evidence=True)
    if name=='asin-only':evidence['labelled']=[];evidence['isbns']=[];rows={};put(1,ASIN)
    if name=='asin-linked-isbn':evidence['labelled']=[];evidence['isbns']=[];put(1,ASIN,listed_isbn=ISBN)
    if name=='ambiguous-labels':evidence['labelled']=[ISBN,PRINT]
    if name=='multiple-editions':evidence['labelled']=[];put(2,PRINT)
    if name=='too-many-identifiers':evidence['labelled']=[];evidence['isbns']=[str(i) for i in range(4)]
    if name=='partial-date':put(0,ISBN,pubdate='2025-03');put(2,ISBN,pubdate='2025-03-18')
    if name=='conflicting-date':put(0,ISBN,pubdate='2024');put(2,ISBN,pubdate='2025-03-18')
    if name=='invalid-date':put(2,ISBN,pubdate='2025-02-31')
    if name=='unconfirmed-series':put(2,ISBN,series='Monographs',number=None)
    if name=='numbered-series':put(2,ISBN,series='Monographs',number=2.5)
    if name=='unresolved-series':put(2,ISBN,series='Old Series',number=None)
    if name=='incomplete-wipe':mode='wipe';put(2,ISBN,publisher='',pubdate='')
    if name=='literal-ampersand':evidence['authors']=['Smith & Co.'];put(2,ISBN,authors=['Smith & Co.','Alex Reader'])
    if name=='normalize-author-order':evidence['authors']=['Bhatia, Nik']
    if name=='unknown-embedded-title':evidence['title']='Unknown';evidence['authors']=[];original['title']='Bitcoin Age';original['authors']=['Nik Bhatia']
    return dict(original=original,evidence=evidence,rows=rows,mode=mode,failures=failures)


CASES='merge wipe wipe-unsupported source-outage conflicting-authors retailer-subtitle different-subtitles high-priority-publisher conflicting-provider-records unlabelled-feed-only labelled-feed-only asin-only asin-linked-isbn ambiguous-labels multiple-editions too-many-identifiers partial-date conflicting-date invalid-date unconfirmed-series numbered-series unresolved-series incomplete-wipe literal-ampersand normalize-author-order unknown-embedded-title'.split() + list(COVER_CASES)


def original(c):
    from calibre.customize.ui import initialized_plugins
    from calibre_plugins.ebook_metadata_repair_calibre_plugin import repair,edition,stores
    if 'offers' in c:
        from calibre_plugins.ebook_metadata_repair_calibre_plugin.covers import choose_cover
        read=lambda key: (Path(c['directory'])/key).read_bytes() if key else b''
        rows=[stores.Record(source, 'Edition', covers=[key]) for source,key in c['offers']]
        winner=choose_cover(read(c['current']), read(c['embedded']), rows, Event(), [], download=lambda k,_:read(k))
        return {'cover':next((key for _,key in c['offers'] if key!='offline' and read(key)==winner),None)}
    orig=c['original'].copy()
    orig['sort']=orig.pop('title_sort');orig['authors']=tuple(orig['authors']);orig['languages']=tuple(orig['languages']);orig['tags']=tuple(orig['tags']);orig['cover']=b''
    if orig['pubdate']:orig['pubdate']=datetime.fromisoformat(orig['pubdate'])
    e=edition.Evidence(**(c['evidence']|{k:set(c['evidence'][k]) for k in ('isbns','labelled','asins')}))
    class Recorded:
        def lookup(self,s,k,by_isbn):
            key=s+'|'+k
            if key in c['failures']:raise ValueError('fixture offline')
            return [stores.Record(**(v|dict(authors=tuple(v['authors'])))) for v in c['rows'].get(key,[])]
        def download(self,*a):raise ValueError('offline')
    try:
        values,cover=repair.plan(orig,e,c['mode'],Event(),[],sources=Recorded())
    except ValueError as err:return {'error':str(err)}
    out={}
    for k,v in values.items():
        if k=='identifiers':v=', '.join(f'{a}:{b}' for a,b in sorted(v.items()))
        elif k=='authors':v=' & '.join(n.replace('&','&&') for n in v)
        elif isinstance(v,(list,tuple)):v=', '.join(v)
        elif k=='rating' and v is None:v='0'
        elif k=='pubdate':v=v.isoformat()
        elif isinstance(v,float):v=f'{v:g}'
        out['title_sort' if k=='sort' else k]='' if v is None else str(v)
    return {'changes':out}


def output(value):print(json.dumps(value,ensure_ascii=False,sort_keys=True,separators=(',',':')))


if __name__=='__main__':
    if len(sys.argv)>1 and sys.argv[1]=='make-artwork':
        cover_fixture()
    elif len(sys.argv)>1 and sys.argv[1]=='original-run':
        output(original(case(sys.argv[2])))
    elif len(sys.argv)>1 and sys.argv[1] in ('reference','native'):
        mode,name=sys.argv[1:]
        if mode=='reference':
            r=subprocess.check_output([os.environ['REPAIR_DEBUG'],'-e',Path(__file__).resolve(),'--','original-run',name],text=True)
        else:
            with tempfile.TemporaryDirectory() as tmp:
                f=Path(tmp)/'case.json';f.write_text(json.dumps(case(name)))
                r=subprocess.check_output([os.environ['REPAIR_REPLAY'],f],text=True)
        output(json.loads(r))
    else:
        parser=argparse.ArgumentParser(description=__doc__)
        for key in ('calibre_bin','original_checkout','tool','native_replay'):parser.add_argument(key,type=Path)
        parser.add_argument("--proof-dir",type=Path,help="Preserve original outputs and replay report in a new directory")
        p=parser.parse_args()
        runtime=p.calibre_bin.resolve();source=p.original_checkout.resolve()
        if p.proof_dir: p.proof_dir.mkdir(parents=True,exist_ok=False)
        with (nullcontext(p.proof_dir.resolve()) if p.proof_dir else tempfile.TemporaryDirectory()) as temp:
            repo=Path(temp);adapter=repo/'adapter.py';shutil.copy2(__file__,adapter)
            env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(repo/'settings'),QT_QPA_PLATFORM='offscreen',REPAIR_DEBUG=str(runtime/'calibre-debug'),REPAIR_REPLAY=str(p.native_replay.resolve()))
            env.pop('CALIBRE_DEVELOP_FROM',None)
            env.update(REPAIR_ORIGINAL=str(source),REPAIR_ART=str(repo/'cover-art'))
            # Build the oracle ZIP from the actual checkout under test; install only into this disposable profile.
            from zipfile import ZipFile
            pkg=repo/'original.zip'
            with ZipFile(pkg,'w') as z:
                for f in (source/'ebook-metadata-repair/plugin').glob('*'):
                    if f.suffix in ('.py','.txt'):z.write(f,f.name)
            subprocess.run([runtime/'calibre-customize','-a',pkg],check=True,env=env)
            subprocess.run([runtime/'calibre-debug','-e',adapter,'--','make-artwork'],check=True,env=env)
            (repo/'cases.jsonl').write_text(''.join(json.dumps({'name':n,'args':[n]})+'\n' for n in CASES))
            tool=p.tool.resolve()
            subprocess.run([tool,'app','record',repo,'--inputs',repo/'cases.jsonl','--no-traps','--timeout','60','--',sys.executable,'adapter.py','reference'],check=True,env=env)
            recorded = {entry.stem: json.loads(entry.read_text()) for entry in (repo/'rust/app-cases').glob('*.stdout')}
            expected = json.loads(Path(__file__).with_name('reference.json').read_text())
            if recorded != expected:
                raise RuntimeError("Original outputs differ from the checked-in 9.20.0 reference")
            subprocess.run([tool,'app','replay',repo,'--timeout','300','--build',shlex.join([sys.executable,str(adapter),'native'])],check=True,env=env)
