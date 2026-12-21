"""Link an unchanged upstream example against the existing fast-profile artifacts."""
import os, subprocess, sys
from pathlib import Path
root=Path.cwd()
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
deps=lab/'target/fast/deps'
name,out,*crates=sys.argv[1:]
src=next((root/'crates').glob(f'*/examples/{name}.rs'))
args=['rustc','--edition=2024','-L','dependency='+str(deps),'-C','opt-level=3','-C','debug-assertions=off',
      '-C','codegen-units=16','-o',str(Path(out).resolve()),str(src)]
for dep in crates:
    libs=list(deps.glob(f'lib{dep}-*.rlib'))
    if len(libs)!=1: raise RuntimeError(f'cannot disambiguate {libs}')
    args+=['--extern',dep+'='+str(libs[0])]
    print('link',libs[0])
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:
            args+=['-L',line.split('rustc-link-search=',1)[1]]
sys.exit(subprocess.call(args))
