"""Copy only local benchmark inputs to an isolated temporary directory with per-file verification."""
from pathlib import Path
import argparse,hashlib,json,os,shutil,sys,time
from collections import Counter

ap=argparse.ArgumentParser()
ap.add_argument('lab',type=Path)
ap.add_argument('scratch',type=Path)
ap.add_argument('items',nargs='+')
a=ap.parse_args()
assert a.scratch.parent.resolve() == (Path(os.environ['LOCALAPPDATA'])/'Temp').resolve()
assert a.scratch.name=='appa-lod-measure-01a29107'
a.scratch.mkdir(exist_ok=True)
m=a.scratch/'.checked'
m.mkdir(exist_ok=True)
def digest(b): return hashlib.sha256(b).hexdigest()
for item in a.items:
    path=Path(item)
    if path.is_absolute() or '..' in path.parts or path.parts[0] not in ('resources','peer-runs','bin','configs','world-26.3','world-26.4.1'):
        sys.exit('bad input '+item)
    src,dst=(a.lab/path),(a.scratch/path)
    assert src.is_dir() and src.resolve().is_relative_to(a.lab.resolve())
    assert dst.resolve().is_relative_to(a.scratch.resolve())
    manifest=m/(str(path).replace(os.sep,'_')+'.json')
    if manifest.exists(): raise FileExistsError(manifest)
    records={}
    total=0
    start=time.monotonic()
    def copy(d):
        global total
        for entry in sorted(os.scandir(d),key=lambda e:(e.is_dir(),e.name)):
            if entry.is_symlink() or getattr(entry,'is_junction',lambda:False)(): raise RuntimeError(entry.path)
            p=Path(entry.path)
            if entry.is_dir():
                copy(p)
                continue
            if not entry.is_file(): raise RuntimeError(entry.path)
            if p.name=='.horizon-prepare.lock' or p.name=='session.lock':continue
            rel=p.relative_to(src)
            dest=dst/rel
            if len(records)%256==0 and shutil.disk_usage(a.scratch).free<7*2**30:raise RuntimeError('low free space')
            if entry.stat().st_size>300*2**20: raise RuntimeError(entry.path)
            data=p.read_bytes()
            sha=digest(data)
            if not dest.exists() or digest(dest.read_bytes())!=sha:
                dest.parent.mkdir(parents=True,exist_ok=True)
                dest.write_bytes(data)
                try: shutil.copystat(p,dest)
                except OSError: pass
            if digest(dest.read_bytes())!=sha:raise IOError(dest)
            records[str(rel)]=[len(data),sha]
            total+=len(data)
            if len(records)%5000==0: print(item,len(records),total,flush=True)
    copy(src)
    assert records
    manifest.write_text(json.dumps(records,sort_keys=True,indent=1))
    print(item,len(records),total,round(time.monotonic()-start,2),digest(manifest.read_bytes()),flush=True)
