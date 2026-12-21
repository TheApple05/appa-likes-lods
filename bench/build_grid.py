"""A frozen dependency graph for short worldgen experiments while the game builds separately."""
import os,subprocess,sys,json,hashlib
from pathlib import Path
lab=Path(os.environ.get("APPA_LAB",r'D:\AppaLOD'))
root=Path.cwd()
deps=lab/'target264/fast/deps'
fp=deps.parent/'.fingerprint'
crate=root/'crates/horizon-world'
tag=sys.argv[1]
assert tag.isalnum()
out=lab/'bin'/tag
env=dict(os.environ,CARGO_MANIFEST_DIR=str(crate),CARGO_PKG_NAME='horizon-world',CARGO_PKG_VERSION='0.1.0',RUSTC_BOOTSTRAP='1')
meta=json.loads((fp/'horizon-world-bcd858e9586679c1/lib-horizon_world.json').read_text())
common=['rustc','--edition=2024','-Zthreads=2','-C','opt-level=3','-C','codegen-units=16','-C','debug-assertions=off',
        '-L','dependency='+str(deps)]
def dependencies(m):
    result={}
    for _,dep,_,value in m['deps']:
        names={dep,dep.replace('_','-')}
        resolutions=[]
        for base in names:
            for candidate in fp.glob(base+'-*/lib-'+dep):
                word=candidate.read_text(encoding='ascii')
                if not word or int.from_bytes(bytes.fromhex(word),'little')!=value: continue
                token=candidate.parent.name.split('-')[-1]
                paths=[deps/f'lib{dep}-{token}.rlib',deps/f'{dep}-{token}.dll']
                resolutions.extend((p,candidate.with_suffix(".json")) for p in paths if p.exists())
        if len(resolutions)!=1: raise RuntimeError((dep,resolutions))
        result[dep]=resolutions[0]
    return result
out.mkdir(exist_ok=False)
base_deps=dependencies(meta)
overrides={}
def external(m):
    return [x for k,v in m.items() for x in ['--extern',f'{k}={overrides.get(k,v[0])}']]
if '--reuse-core' in sys.argv:
    linked=lab/'bin'/sys.argv[sys.argv.index('--reuse-core')+1]
    for name in ('horizon_core','horizon_assets'):
        overrides[name]=linked/f'lib{name}.rlib'
        assert overrides[name].exists()
    common+=['-L','dependency='+str(linked)]
elif '--core' in sys.argv:
    for name in ('horizon_core','horizon_assets'):
        source=root/'crates'/name.replace('_','-')
        build=dependencies(json.loads(base_deps[name][1].read_text()))
        dest=out/f'lib{name}.rlib'
        args=common+['--crate-type=rlib','--crate-name='+name,'-C','metadata=lod_'+name,
                     '-C','incremental='+str(lab/(name+'-inc'))]+external(build)
        args+=['-o',str(dest),str(source/'src/lib.rs')]
        print('building',name,flush=True)
        subprocess.run(args,env=dict(env,CARGO_MANIFEST_DIR=str(source),CARGO_PKG_NAME=source.name),check=True)
        overrides[name]=dest
    common+=['-L','dependency='+str(out)]
identity='lod_world_control' if '--control' in sys.argv else 'lod_world_grid'
compiler=common+['--crate-type=rlib','--crate-name=horizon_world','-C','metadata='+identity]+external(base_deps)
library=out/'libhorizon_world.rlib'
linker=common+['--crate-name=lod_grid_bench','--extern','horizon_world='+str(library)]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:linker+=['-L',line.split('rustc-link-search=',1)[1]]
if '--check' in sys.argv:
    compiler+=['--emit=metadata']
    library=library.with_suffix('.rmeta')
elif '--no-incremental' not in sys.argv:
    compiler+=['-C','incremental='+str(lab/'grid-inc')]
compiler+=['-o',str(library),str(crate/'src/lib.rs')]
linker+=['-o',str(out/'lod_grid_bench.exe'),str(crate/'examples/lod_grid_bench.rs')]
(out/'source.json').write_text(json.dumps(dict(compiler=compiler,linker=linker,
    sha256=hashlib.sha256((crate/'src/worldgen/generator.rs').read_bytes()).hexdigest(),
    commit=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip()),indent=2))
print(tag,'building',library,flush=True)
subprocess.run(compiler,check=True,env=env)
if '--check' not in sys.argv:
    print('linking',flush=True)
    subprocess.run(linker,check=True,env=env)
print('ok',tag,flush=True)
