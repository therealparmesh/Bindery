"""Exercise purchase imports through the real catalogue, CLI and optional Rune controls."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from zipfile import ZipFile
from contracts import bookcase, PAYLOAD

cli=Path(os.environ["CALIBRE_IMPORT_CLI"])
desktop=os.environ.get("CALIBRE_IMPORT_DESKTOP")
with tempfile.TemporaryDirectory() as tmp:
    work=Path(tmp); lib=work/"Library"
    env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(work/"config"),CALIBRE_CACHE_DIRECTORY=str(work/"cache"))
    def run(*args,ok=True):
        result=subprocess.run(list(map(str,[cli,*args])),cwd=work,env=env,capture_output=True,text=True,timeout=50)
        if ok:assert result.returncode==0,(args,result.stderr)
        else:assert result.returncode!=0,args
        return result.stdout.strip()
    def db(*args,**opts):return run("calibredb",*args,"--with-library",lib,**opts)
    def rows():
        with sqlite3.connect(lib/"metadata.db") as conn:
            return list(conn.execute("SELECT b.id,b.title,b.path,d.name,d.format FROM books b JOIN data d ON d.book=b.id ORDER BY b.id,d.format"))
    def newdir(name):
        d=work/name;d.mkdir();return d
    db("create")
    source,key=bookcase("kobo",newdir("kobo"))
    sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
    src_hash={p:sha(p) for p in [source/"kepub/A",source/"kepub/B",source/"Kobo.sqlite",key]}
    bad=work/"other.key";bad.write_bytes(bytes(range(16,32)))
    def kadd(*opts,ok=True):return run("calibre-import","kobo-add",source,"A","--with-library",lib,*opts,ok=ok)
    kadd("--key-file",bad,ok=False);assert not rows()
    file,key2=bookcase("adobe",newdir("adobe"));src_hash[file]=sha(file)
    db("add",file,"--key-file",bad,ok=False);assert not rows()
    # Start with the same catalogue edition and just a TXT, then attach the purchased EPUB.
    existing=work/"plain.txt";existing.write_text("A different original file")
    db("add",existing,"--title","Test edition","--authors","Test Author")
    assert kadd("--key-file",key).endswith("duplicate")
    assert kadd("--key-file",key,"--duplicates","format").endswith("1")
    assert kadd("--key-file",key,"--duplicates","format").endswith("duplicate")
    for _,_,directory,stem,ext in rows():
        dest=lib/directory/(stem+"."+ext.lower())
        if ext=="EPUB":
            with ZipFile(dest) as z: assert z.read("chapter.xhtml")==PAYLOAD
        else:assert dest.read_bytes()==existing.read_bytes()
    assert kadd("--key-file",key,"--duplicates","new").endswith("2")
    db("add",file,"--key-file",key2,"--title","Retail EPUB","--authors","Author B")
    assert [(r[0],r[-1]) for r in rows()]==[(1,"EPUB"),(1,"TXT"),(2,"EPUB"),(3,"EPUB")]
    out=work/"output.epub";out.write_bytes(b"existing output")
    run("calibre-import","export",file,out,"--key-file",key2,ok=False);assert out.read_bytes()==b"existing output"
    if desktop:
        glib=work/"GUI library"
        run("calibredb","create","--with-library",glib)
        click=lambda t,k:{"t":t,"type":"click","key":k}
        dialog=lambda t,p:{"t":t,"type":"file-dialog","path":str(p)}
        events=[click(.3,"purchased"),click(.7,"choose-import-key"),dialog(1,key),click(1.4,"browse-kobo"),
                dialog(1.7,source),click(2.8,"kobo-book-A"),click(3.2,"kobo-add")]
        script=work/"ui.json";script.write_text(json.dumps(events));tree=work/"tree.json"
        subprocess.run([desktop,"--library",glib,"--script",script,"--tree",tree,"--at","5.8","--snap",work/"view.png","--realtime","--fps","10"],env=env,check=True,timeout=35,stdout=subprocess.DEVNULL)
        assert "Imported 1 books" in tree.read_text(),tree.read_text()[-1800:]
        with sqlite3.connect(glib/"metadata.db") as conn:assert conn.execute("SELECT title FROM books").fetchall()==[("Test edition",)]
    assert all(sha(p)==v for p,v in src_hash.items())
    print("Catalogue import, wrong-key rollback, all three Kobo duplicate choices, metadata overrides, payload preservation and refusal to overwrite passed." )
    if desktop:print("Rune opened the source, selected and imported the purchased Kobo title through its normal controls.")
