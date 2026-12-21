"""Restore only the camera pose of a completed local lab run. Leave that run intact."""
from pathlib import Path
import argparse, hashlib, json, os, re, shutil,sys, uuid
sys.path.insert(0,str(Path.cwd()/'tools'))
from world_players import read_nbt, write_nbt, field, describe

parser=argparse.ArgumentParser()
parser.add_argument("runs",nargs="+")
parser.add_argument("--lab",type=Path,default=Path(os.environ["CARGO_TARGET_DIR"]).parent)
a=parser.parse_args()
root=a.lab.resolve(strict=True)
original=root/'summit-26.3'
def player(path):
    data=field(read_nbt((path/'level.dat').read_bytes())[1],"Data")[1]
    key=uuid.UUID(bytes=field(data,'singleplayer_uuid')[1][4:])
    return path/'players/data'/f"{key}.dat"
reference=read_nbt(player(original).read_bytes())[1]
assert describe(reference)==((560,280,860),"minecraft:overworld")
def digest(path):
    h=hashlib.sha256()
    for p in sorted(path.rglob('*')):
        assert not p.is_symlink() and not (hasattr(p,'is_junction') and p.is_junction())
        if p.is_file() and p.name!='session.lock' and p!=playerfile[path]:
            h.update(p.relative_to(path).as_posix().encode()+b'\x00')
            with p.open('rb') as f:
                h.update(hashlib.file_digest(f,'sha256').digest())
    return h.hexdigest()
for name in a.runs:
    assert re.fullmatch('[a-z0-9-]+',name)
    r=root/'results'/name
    if r.is_dir():
        info=json.loads((r/'summary.json').read_bytes())
        assert info['exit_code']==0 and not info['shutdown']['forced']
        world=r/'game/saves/LodBench'
    else:
        r=root/'peer-runs'/name
        assert json.loads(next(r.glob("*.events.jsonl")).read_bytes().splitlines()[-1])['event']=='done'
        world=r/'saves/PerfBench'
    dest=root/'fixtures'/('revisit-'+name)
    assert not dest.exists() and world.resolve(strict=True).is_relative_to(root) and dest.resolve().is_relative_to(root)
    assert (r/'archive.sha256.json').is_file()
    playerfile={world:player(world)}
    checksum=digest(world)
    shutil.copytree(world,dest,ignore=shutil.ignore_patterns('session.lock'))
    f=player(dest)
    playerfile[dest]=f
    tag,old=read_nbt(f.read_bytes())
    assert describe(old)[1]==describe(reference)[1]
    pose={b'Pos',b'Motion',b'Rotation'}
    vals=[(k,n,field(reference,n.decode())[1] if n in pose else v) for k,n,v in old[1]]
    f.write_bytes(write_nbt(tag,('compound',vals)))
    actual=read_nbt(f.read_bytes())[1]
    assert describe(actual)==describe(reference)
    for _,n,v in actual[1]:
        if n in pose:assert v==field(reference,n.decode())[1]
    assert [item for item in old[1] if item[1] not in pose]==[item for item in actual[1] if item[1] not in pose]
    assert digest(dest)==checksum
    out=dict(source=name,before=describe(old),after=describe(actual),world_and_cache_sha256=checksum)
    (dest.with_suffix('.json')).write_text(json.dumps(out,indent=2))
    print(out,flush=True)
