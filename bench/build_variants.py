"""Build directly comparable worldgen changes without relinking a game or running cargo."""
import os,sys,json,subprocess,hashlib
from pathlib import Path
lab=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))
base,tag=sys.argv[1:3]
assert base.isalnum() and tag.isalnum()
root=Path.cwd()
crate=root/'crates/horizon-world'
source=lab/'bin'/base
dest=lab/'bin'/tag
meta=json.loads((source/'source.json').read_text())
cmd=meta['compiler']
assert Path(cmd[-1]).samefile(crate/'src/lib.rs')
assert str(source)==str(Path(cmd[-2]).parent)
cmd[-2]=str(dest/'libhorizon_world.rlib')
identity='metadata=lod_world_control' if 'metadata=lod_world_grid' in cmd else 'metadata=lod_world_grid'
cmd[next(i for i,s in enumerate(cmd) if s.startswith('metadata='))]=identity
if '--no-inc' in sys.argv:
    i=next(i for i,s in enumerate(cmd) if s.startswith('incremental='))
    del cmd[i-1:i+1]
meta['linker']=[s.replace(str(source)+'\\',str(dest)+'\\') for s in meta['linker']]
meta['sha256']=hashlib.sha256((crate/'src/worldgen/generator.rs').read_bytes()).hexdigest()
meta['baseline']=meta['commit']
meta['commit']=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip()
diff=subprocess.check_output(['git','diff','--binary',meta['baseline'],'--','crates/horizon-world'])
meta['variant_sha256']=hashlib.sha256(diff).hexdigest()
dest.mkdir(exist_ok=False)
(dest/'source.json').write_text(json.dumps(meta,indent=2))
(dest/'variant.patch').write_bytes(diff)
print('Building',base,tag,identity,meta['variant_sha256'][:12],len(diff),'bytes diff',flush=True)
env=dict(os.environ,CARGO_MANIFEST_DIR=str(crate),CARGO_PKG_NAME='horizon-world',CARGO_PKG_VERSION='0.1.0',RUSTC_BOOTSTRAP='1')
subprocess.run(cmd,env=env,check=True)
print('OK',tag,Path(cmd[-2]).stat().st_size,flush=True)
