"""Link against the same optimized world library used in grid_pairs.py and read the saved benchmark."""
import os,json,subprocess,sys
from pathlib import Path
lab=Path(os.environ.get("APPA_LAB",r"D:\AppaLOD"))
tag=sys.argv[1]
data=json.loads((lab/"bin/p4/source.json").read_text())
link=data["linker"]
link[link.index('--extern')+1]='horizon_world='+str(lab/'target264/fast/deps/libhorizon_world-bcd858e9586679c1.rlib')
core=next(k for k in data['compiler'] if k.startswith('horizon_core='))
out=lab/f'regions-{tag}.exe'
link[link.index('--crate-name=lod_grid_bench')]='--crate-name=regions'
link=link[:-3]+["--extern",core,"-o",str(out),str(Path(__file__).with_name('read_regions.rs'))]
env=dict(os.environ,RUSTC_BOOTSTRAP='1')
subprocess.run(link,env=env,check=True)
subprocess.run([str(out),lab/"peer-runs/reference1/saves/PerfBench/dimensions/minecraft/overworld/region"],check=True)
