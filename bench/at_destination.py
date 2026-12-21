"""A cold generator benchmark with no stale spawn requests and no preloaded region files."""
from pathlib import Path
import gzip,hashlib,os,shutil,struct,sys,json
repo=Path(os.environ.get('APPA_HORIZON',r'C:\Users\Main\.codex\worktrees\appa-lods-263\horizon'))
sys.path.insert(0,str(repo/'tools'))
from world_players import read_nbt,write_nbt,field,describe

root=Path(os.environ['CARGO_TARGET_DIR']).parent
src=root/'peer-runs/reference1/saves/PerfBench'
dest=root/'summit-26.3'
assert src.resolve()==src.absolute()
dest.mkdir()
def replace(compound,key,payload):
    for i,(kind,k,v) in enumerate(compound[1]):
        if k==key.encode():
            compound[1][i]=(kind,k,payload)
            return
    raise ValueError(key)
def save(path,n,r):
    path.parent.mkdir(parents=True,exist_ok=True)
    path.write_bytes(gzip.compress(gzip.decompress(write_nbt(n,r)),mtime=0))
    assert read_nbt(path.read_bytes())==(n,r)
spawn=[560,280,860]
yaw=-90.
pitch=12.
name,r=read_nbt((src/'level.dat').read_bytes())
_,data=field(r,'Data')
_,target=field(data,'spawn')
replace(target,'pos',struct.pack('>4i',3,*spawn))
replace(target,'yaw',struct.pack('>f',yaw))
replace(target,'pitch',struct.pack('>f',pitch))
assert field(data,'singleplayer_uuid')[1]==struct.pack('>5i',4,0,0,0,0)
save(dest/'level.dat',name,r)
f=src/'players/data/00000000-0000-0000-0000-000000000000.dat'
name,player=read_nbt(f.read_bytes())
replace(player,'Pos',('list',6,[struct.pack('>d',v) for v in spawn]))
replace(player,'Motion',('list',6,[struct.pack('>d',0.) for _ in spawn]))
replace(player,'Rotation',('list',5,[struct.pack('>f',v) for v in [yaw,pitch]]))
save(dest/f.relative_to(src),name,player)
assert describe(player)==(tuple(spawn),'minecraft:overworld')
data=dest/'data/minecraft'
data.mkdir(parents=True)
for file in ['world_gen_settings.dat','game_rules.dat','world_clocks.dat','weather.dat']:
    shutil.copy2(src/'data/minecraft'/file,data/file)
_,world=read_nbt((data/'world_gen_settings.dat').read_bytes())
assert field(field(world,'data')[1],'seed')[1]==struct.pack('>q',1234)
files={p.relative_to(dest).as_posix():hashlib.sha256(p.read_bytes()).hexdigest() for p in dest.rglob('*') if p.is_file()}
assert len(files)==6 and not (dest/'dimensions').exists()
checks=json.dumps(files,sort_keys=True,indent=2)
(root/'logs/summit-26.3-manifest.json').write_text(checks)
print(dest,len(files),'files with no chunks',hashlib.sha256(checks.encode()).hexdigest())
