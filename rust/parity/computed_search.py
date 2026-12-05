"""Record stock calculated columns and full-text results, then replay the same library with Rust."""
import json
import os
from pathlib import Path
import subprocess
import sys

COLUMNS = [
    ("label", "{title} / {authors}", "text", False),
    ("next", "program: uppercase(field('#label'))", "text", False),
    ("raw", "program: raw_field('#label')", "text", False),
    ("many", "{tags}", "text", True),
    ("quantity", "{#copies}", "number", False),
    ("day", "{#isodate}", "date", False),
    ("empty", "{series}", "text", False),
    ("loop", "{#loop}", "text", False),
    ("stored", "program: wave_label($title)", "text", False),
    ("nested", "program: wave_nested($title, 'edition')", "text", False),
    ("simple", "{title:wave_label(shelf)}", "text", False),
    ("globaltest", "program: wave_global()", "text", False),
    ("exists", "program: field_exists('#day') & field_exists('#missing')", "text", False),
]
SEARCHES = ["#label:shore", "#next:ADA", "#raw:shore", "#many:=Coast", "#many:#>1",
            "#many:false", "#quantity:>2", "#quantity:=0", "#day:>2023", "#empty:false",
            "not #many:=Sea", "#label:~Gate$", "#next:true"]
QUERIES = [["lighthouse", False], ['"silver lantern"', False], ["silver AND lantern", False],
           ["silver NOT harbour", False], ["amber OR harbour", False], ["lan*", False],
           ["cafe", False], ["sailing", False], ["sail", False], ["sail", True],
           ["unmentioned", True], ["lighthouse AND", False], ["hiddenmarkup", False]]
PROGRAMS = [
    ["wave_label","","-1","program: arguments(name, prefix='Book'); strcat(prefix, ': ', name)"],
    ["wave_nested","","-1","program: arguments(name, prefix); wave_label(name, uppercase(prefix))"],
    ["wave_global","","-1","program: x='outside'; set_globals(x); wave_inner(); globals(x); x"],
    ["wave_inner","","-1","program: globals(x); x=x & ' inside'; set_globals(x)"],
]
TEMPLATES = ["program: wave_label($title)", "{title:wave_label(Place)}",
             "program: wave_nested('harbour', 'Book')",
             "program: a='local'; wave_nested('other','A'); a",
             "program: book_count('tags:coast',0)",
             "program: book_values('series','series:true',',',0)",
             "program: book_values('authors','id:2',' & ',0)",
             "program: field_exists('#label')", "program: field_exists('#invalid')"]

def stock(mode, directory):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.db.fts.text import extract_text
    from calibre_extensions.sqlite_extension import set_ui_language
    set_ui_language("en")
    library = directory / "Library"
    if mode == "setup":
        old = LibraryDatabase(str(library))
        api = old.new_api
        for label, expression, sorting, multiple in COLUMNS:
            api.create_custom_column(label, label.upper(), "composite", multiple,
                                     display={"composite_template":expression,"composite_sort":sorting})
        for label, kind in [("copies","int"),("isodate","text")]:
            api.create_custom_column(label,label,kind,False)
        api.set_pref("user_template_functions", [[a,b,int(n),code] for a,b,n,code in PROGRAMS])
        old.close()
        old = LibraryDatabase(str(library)); api = old.new_api
        for title, authors in [("South Shore",["Ada Gate","Lou Marsh"]),("North Pole",["Nils Ash"])]:
            api.create_book_entry(Metadata(title,authors))
        api.set_field("tags",{1:["Travel","Coast"]})
        api.set_field("#copies",{1:7,2:0})
        api.set_field("#isodate",{1:"2024-05-02",2:"2022-09-10"})
        api.set_field("series",{2:"East"})
        for book, fmt, name in [(1,"TXT","shore.txt"),(1,"EPUB","shore.epub"),(2,"TXT","pole.txt")]:
            api.add_format(book,fmt,str(directory/name))
        old.close()
        return
    old = LibraryDatabase(str(library)); api = old.new_api
    set_ui_language("en")
    if mode == "computed":
        rows = [{key: api.field_for(key,book) for key in ["#"+c[0] for c in COLUMNS]} for book in [1,2]]
        ans = [rows,{q:sorted(api.search(q)) for q in SEARCHES}]
    elif mode=="templates":
        from calibre.utils.formatter_functions import formatter_functions
        mi=api.get_proxy_metadata(1)
        ans=[mi.formatter.safe_format(template,mi,"TEMPLATE ERROR",mi,template_functions=formatter_functions().get_functions(),database=api) for template in TEMPLATES]
    else:
        fts=api.enable_fts(start_pool=False)
        for book in [1,2]:
            for fmt in api.formats(book):
                text=extract_text(api.format_abspath(book,fmt))
                fts.add_text(book,fmt,text)
        ans=[]
        for q,stem in QUERIES:
            try:
                matches=api.fts_search(q,use_stemming=stem,highlight_start="[",highlight_end="]",snippet_size=24)
                ans.append(sorted([r["book_id"],r["format"]] for r in matches))
            except Exception as e:
                from calibre.db import FTSQueryError
                if not isinstance(e,FTSQueryError):raise
                ans.append("invalid")
    old.close()
    print(json.dumps(ans,ensure_ascii=True,sort_keys=True,separators=(",",":")))

def dispatch():
    mode,directory=sys.argv[1:3]; directory=Path(directory).resolve()
    if mode=="stock":
        return stock(sys.argv[3],directory)
    stock_dir=Path(os.environ["CALIBRE_BIN_DIR"]).resolve()
    script=Path(__file__).resolve()
    env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(directory/"config"),CALIBRE_CACHE_DIRECTORY=str(directory/"cache"),TZ="UTC")
    if mode=="invoke":
        if sys.argv[3]=="stock":
            from tempfile import TemporaryDirectory
            from shutil import copytree
            with TemporaryDirectory() as base:
                private=Path(base)
                copytree(directory/"Library",private/"Library")
                isolated=dict(env,CALIBRE_CONFIG_DIRECTORY=str(private/"config"),CALIBRE_CACHE_DIRECTORY=str(private/"cache"))
                cp=subprocess.run([stock_dir/"calibre-debug","-e",script,"--","stock",private,sys.argv[4]],env=isolated,check=True,stdout=subprocess.PIPE,text=True)
        else:
            cp=subprocess.run([os.environ["RUNE_SEARCH_FIXTURE"],directory,sys.argv[4]],env=env,check=True,stdout=subprocess.PIPE,text=True)
        print(json.dumps(json.loads(cp.stdout.splitlines()[-1]),sort_keys=True,ensure_ascii=True,separators=(",",":")))
        return
    directory.mkdir(exist_ok=True)
    if mode=="record":
        (directory/"shore.txt").write_text("\ufeffSailing with a silver lantern from the café harbour.\nA lighthouse shines.")
        (directory/"pole.txt").write_text("An amber lantern shines over ice.")
        (directory/"shore.html").write_text('<html><head><title>Sample</title></head><body><p>A silver lantern and lighthouse.</p><script>hiddenmarkup</script></body></html>')
        subprocess.run([stock_dir/"ebook-convert",directory/"shore.html",directory/"shore.epub"],env=env,stdout=subprocess.DEVNULL,check=True)
        subprocess.run([stock_dir/"calibre-debug","-e",script,"--","stock",directory,"setup"],env=env,check=True)
        (directory/"queries.json").write_text(json.dumps([SEARCHES,QUERIES,TEMPLATES]))
        (directory/"inputs.jsonl").write_text(''.join(json.dumps({"name":c,"args":[c]})+'\n' for c in ["computed","fulltext","templates"]))
    tool=os.environ.get("RUST_ANYTHING","rust-anything")
    prefix=[sys.executable,str(script),"invoke",str(directory)]
    if mode=="record":
        subprocess.run([tool,"app","record",directory,"--name","rune-computed-search","--inputs",directory/"inputs.jsonl","--no-traps","--",*prefix,"stock"],env=env,check=True)
    else:
        import shlex
        subprocess.run([tool,"app","replay",directory,"--build",shlex.join(prefix+["native"])],env=env,check=True)
if __name__ in ("__main__","site"):
    dispatch()
