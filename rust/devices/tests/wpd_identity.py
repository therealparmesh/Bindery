"""Compare Windows driveinfo identity against calibre's original WPD driver."""
import json
import os
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

STOCK = """
from io import BytesIO
from types import SimpleNamespace
from calibre.constants import numeric_version
from calibre.devices.mtp.driver import MTP_DEVICE
from calibre.devices.mtp.filesystem_cache import FilesystemCache
from calibre.devices.mtp.windows.driver import sorted_storage
from pathlib import Path
import json,sys
if numeric_version!=(9,20,0): raise RuntimeError(numeric_version)
result=[]
for ids, friendly, model, prior in [
 ([('00:µ','removable_ram'),('ab-FLASH','fixed_ram'),('zz','removable_rom')],'My reader','Model',{}),
 ([('real-storage-1','fixed_ram')],None,'Model',{}),
 ([('changed','fixed_ram')],'New name','Model',{'device_name':'My volume','device_store_uuid':'saved','mtp_prefix':'mtp:::12345:::', 'unknown':7}),
]:
    inputs=[dict(id=i,type=t,name='Volume',size=53,is_folder=True) for i,t in ids]
    ordered=sorted_storage(inputs)
    cache=FilesystemCache(ordered,[])
    driver=SimpleNamespace(current_friendly_name=friendly or model,driveinfo={},find_calibre_file_path=lambda *a: [],get_mtp_file=lambda *a: BytesIO(json.dumps(prior).encode()),put_calibre_file=lambda *a:None)
    for i,e in enumerate(ordered):
        root=next(s for s in cache.entries if s.object_id==e['id'])
        MTP_DEVICE._update_drive_info(driver,root,['main','A','B'][i])
    results=[{k:v for k,v in row.items() if k in ('device_name','mtp_prefix','unknown') or (k=='device_store_uuid' and prior)} for row in driver.driveinfo.values()]
    result.append(dict(inputs=ids, friendly=friendly,model=model,prior=prior,expected=results))
Path(sys.argv[-1]).write_text(json.dumps(result))
"""
def main():
    crate=Path(__file__).resolve().parents[1]
    bins=Path(os.environ['CALIBRE_BIN_DIR'])
    with TemporaryDirectory() as tmp:
        root=Path(tmp); replay=root/'drives.json'
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(root/'config'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'),CALIBRE_WPD_IDENTITY_FIXTURE=str(replay))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        subprocess.run([bins/'calibre-debug','-c',"exec("+repr(STOCK)+",{'__name__':'__main__'})",'--',replay],check=True,env=env)
        subprocess.run(['cargo','test','--quiet','--manifest-path',crate/'Cargo.toml','--lib','wpd_identity_reference','--','--ignored'],check=True,env=env)
        print(f"Matched {sum(len(d['expected']) for d in json.loads(replay.read_text()))} WPD storage records from calibre 9.20")
if __name__=='__main__':main()
