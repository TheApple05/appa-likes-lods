"""Verify benchmark evidence on the bulk volume before releasing temporary SSD space."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sys

ap=argparse.ArgumentParser()
ap.add_argument('lab',type=Path)
ap.add_argument('scratch',type=Path)
ap.add_argument('names',nargs='+')
ap.add_argument('--retain',action='store_true')
ap.add_argument('--peer',action='store_true')
a=ap.parse_args()
assert a.lab.resolve()==Path(r'D:\AppaLOD')
assert a.scratch.parent.resolve()==(Path(os.environ['LOCALAPPDATA'])/'Temp').resolve()
assert a.scratch.name=='appa-lod-measure-01a29107' and a.scratch.resolve()==a.scratch.absolute()
for name in a.names:
    assert re.fullmatch('[a-z0-9][-a-z0-9_]+',name)
    folder='peer-runs' if a.peer else 'results'
    src=a.scratch/folder/name
    dst=a.lab/folder/name
    assert src.resolve().parent==(a.scratch/folder) and dst.resolve().parent==a.lab/folder
    assert not dst.exists() and src.is_dir()
    f=next(src.glob('*.events.jsonl')) if a.peer else src/'events.jsonl'
    events=[json.loads(l) for l in f.read_text().splitlines()]
    if a.peer: assert events[-1]['event']=='done'
    else: assert events[-1]['kind']=='shutdown'
    assert not (src/'control.json').exists()
    log=a.scratch/(name+'.log')
    target_log=a.lab/'logs'/(name+'.log')
    assert log.is_file() and not target_log.exists()
    files=[]
    dirs=[]
    for p in src.rglob('*'):
        if p.is_symlink() or p.resolve()!=p.absolute():raise RuntimeError('untrusted entry')
        if p.is_file():files.append((p,dst/p.relative_to(src)))
        elif p.is_dir():dirs.append(p)
        else:raise RuntimeError(p)
    files.append((log,target_log))
    dst.mkdir()
    for d in sorted(dirs): (dst/d.relative_to(src)).mkdir()
    def digest(p):
        with p.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
    evidence={}
    total=0
    for f,target in files:
        assert not target.exists()
        shutil.copy2(f,target)
        h=digest(f)
        if h!=digest(target):raise RuntimeError('archival mismatch')
        evidence[str(target.relative_to(a.lab))]=h
        total+=f.stat().st_size
    (dst/'archive.sha256.json').write_text(json.dumps(evidence,indent=2,sort_keys=True))
    if not a.retain:
        for f,target in files:
            if digest(f)!=evidence[str(target.relative_to(a.lab))]:
                raise RuntimeError('changed during verification')
            f.unlink()
        for d in sorted(dirs,reverse=True):d.rmdir()
        src.rmdir()
    print(name,len(files),total,events[-1])
