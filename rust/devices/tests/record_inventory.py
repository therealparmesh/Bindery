"""Regenerate Rust's model facts with the pinned original calibre-debug executable."""
import ast
import json
from pathlib import Path
import sys
from calibre.constants import numeric_version
from calibre.customize.ui import builtin_plugins, device_plugins, is_disabled
from calibre.devices.interface import DevicePlugin
from calibre.devices.folder_device.driver import FOLDER_DEVICE_FOR_CONFIG
from calibre.devices.mtp.driver import MTP_DEVICE
from calibre.devices.smart_device_app.driver import SMART_DEVICE_APP
from calibre.devices.usbms.driver import USBMS
from calibre.db.legacy import LibraryDatabase
import tempfile

if numeric_version != (9,20,0):
    raise RuntimeError('Generate the native inventory with calibre 9.20.0')
out=Path(sys.argv[1])
records=[]
hooks=('open','post_open_callback','upload_books','_sanity_check','upload_cover','get_main_ebook_dir','get_carda_ebook_dir','get_cardb_ebook_dir','create_upload_path','filename_callback','sanitize_callback','sanitize_path_components','add_books_to_metadata','sync_booklists','booklist_class','books','formats_to_scan_for','is_allowed_book_file','update_metadata_item','book_from_path','parse_metadata_cache')
def func(cls,name):
    f=getattr(cls,name,None)
    return getattr(f,'__func__',f)
def array(v):
    return v if isinstance(v,list) else [v or '']
def mtp_platforms():
    # The same public driver inherits a different platform-specific class on
    # Windows. Reading only the class loaded by this host drops the other OS.
    base=Path(__file__).resolve().parents[3]/'src/calibre/devices/mtp'
    result=[]
    for backend in ('unix','windows'):
        tree=ast.parse((base/backend/'driver.py').read_text())
        cls=next(n for n in tree.body if isinstance(n,ast.ClassDef) and n.name=='MTP_DEVICE')
        expr=next(n.value for n in cls.body if isinstance(n,ast.Assign) and any(isinstance(t,ast.Name) and t.id=='supported_platforms' for t in n.targets))
        result.extend(ast.literal_eval(expr))
    return list(dict.fromkeys(result))
loaded={type(d):d for d in device_plugins(True) if d.installation_type.name=='BUILTIN'}
classes=sorted((cls for cls in builtin_plugins if issubclass(cls,DevicePlugin)),key=lambda cls:cls.priority,reverse=True)
for cls in classes:
    # Windows-only mass-storage devices are registered in the upstream ordered
    # list even when the host's plugin loader filters them out.
    d=loaded[cls] if cls in loaded else cls(None)
    transport=next((s for typ,s in ((FOLDER_DEVICE_FOR_CONFIG,'folder'),(MTP_DEVICE,'MTP'),(SMART_DEVICE_APP,'wireless'),(USBMS,'USB mass storage')) if isinstance(d,typ)),'specialized')
    row=dict(name=d.name, enabled=not is_disabled(d),transport=transport, origin='BUILTIN',models=[m.settings_key for m in d.model_metadata()],platforms=d.supported_platforms, vendor=getattr(d,'VENDOR_ID',[]),product=getattr(d,'PRODUCT_ID',[]),bcd=getattr(d,'BCD',[]))
    row['class']=cls.__module__+'.'+cls.__qualname__
    if transport=='MTP':
        row['platforms']=mtp_platforms()
    if transport=='USB mass storage':
        if cls.__name__ in ('ANDROID','BOOX','TOLINO','NOOK_COLOR','ORIZON'):
            d.device_being_opened=(0,0,0,'','','')
            d.post_open_callback()
        opts=d.settings()
        supported=cls.__name__ in ('ANDROID','BOOX','TOLINO','ODYSSEY','MOOVYBOOK','COBY','EX124G','WAYTEQ','JETBOOK','AZBOOKA','KINDLE','NOOK_COLOR','KINDLE2','KINDLE_DX','KINDLE_FIRE','KOBO','KOBOTOUCH','CYBOOK','MUSE','DIVA','ORIZON','PDNOVEL','PDNOVEL_KOBO','ALEX','LUMIREAD','NOOK','WEBOS','PRS505','PRST1')
        get_dirs=not any(func(cls,n) is not func(USBMS,n) for n in ('get_main_ebook_dir','get_carda_ebook_dir','get_cardb_ebook_dir')) or supported
        row['profile']=dict(main=array(d.EBOOK_DIR_MAIN),card_a=array(d.EBOOK_DIR_CARD_A),card_b=array(d.EBOOK_DIR_CARD_B),formats=d.FORMATS,
                            cache=d.METADATA_CACHE,delete_exts=d.DELETE_EXTS,supports_subdirs=bool(d.SUPPORTS_SUB_DIRS),subdirs=bool(d.SUPPORTS_SUB_DIRS and opts.use_subdirs),recursive=bool(d.SUPPORTS_SUB_DIRS or d.SUPPORTS_SUB_DIRS_FOR_SCAN),
                            scan_root=d.SCAN_FROM_ROOT,template=d.save_template(),config=d._config_base_name(), overrides=[n for n in hooks if func(cls,n) is not func(USBMS,n)])
        row['profile']['extra']=getattr(opts,'extra_customization',None)
        row['profile']['model_rules']=supported
        if get_dirs:
            for slot, getter in [('main', d.get_main_ebook_dir), ('card_a',d.get_carda_ebook_dir), ('card_b',d.get_cardb_ebook_dir)]:
                row['profile'][slot]=array(getter(for_upload=True))
                row['profile']['scan_'+slot]=array(getter(for_upload=False))
        else:
            for slot in ('main','card_a','card_b'):
                row['profile']['scan_'+slot]=row['profile'][slot]
    records.append(row)
(out/'drivers.json').write_text(json.dumps(records,sort_keys=True,ensure_ascii=False,indent=1,default=lambda x:list(x))+'\n')
(out/'extensions.json').write_text(json.dumps(SMART_DEVICE_APP.ALL_FORMATS)+'\n')
with tempfile.TemporaryDirectory() as tmp:
    db=LibraryDatabase(tmp)
    (out/'field_metadata.json').write_text(json.dumps(db.new_api.field_metadata.all_metadata(),sort_keys=True,separators=(',',':'),ensure_ascii=False,default=str)+'\n')
    db.close()
