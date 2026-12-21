import argparse,subprocess,json,os
from pathlib import Path
lab=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))
target=lab/'target264/fast/deps'
p=argparse.ArgumentParser()
p.add_argument("tag")
p.add_argument('name')
p.add_argument('--before',default="bcd858e9586679c1")
p.add_argument('--levels',default='6,7,8,9,10,12,16,20,22')
p.add_argument('--dimensions',default='overworld,the_nether,the_end')
p.add_argument('--seeds',default='1234,0,-5827336,672123456789')
p.add_argument('--modes',default='reduced')
p.add_argument('--tiles',type=int,default=49)
p.add_argument('--use',type=Path)
args=p.parse_args()
dest=lab/'results'/args.name
dest.mkdir(exist_ok=False)
graph=json.loads((lab/'bin'/args.tag/'source.json').read_text())
exe=args.use or (dest/'paired.exe')
if args.use is None:
    link=graph['linker']
    link[link.index('--crate-name=lod_grid_bench')]='--crate-name=paired'
    idx=link.index('--extern')+1
    link[idx]=link[idx].replace('horizon_world=', 'after=')
    before=target/f'libhorizon_world-{args.before}.rlib'
    if not before.exists():
        before=lab/'bin'/args.before/'libhorizon_world.rlib'
        assert before.exists()
        link[-3:-3]=['-L','dependency='+str(before.parent)]
    link=link[:-3]+['--extern','before='+str(before),'-o',str(exe),str(Path(__file__).with_name('grid_interleaved.rs'))]
    subprocess.run(link,check=True,env=dict(os.environ,RUSTC_BOOTSTRAP='1'))
(dest/'params.json').write_text(json.dumps(vars(args),indent=2,default=str))
for mode in args.modes.split(','):
    for dim in args.dimensions.split(','):
        for seed in args.seeds.split(','):
            with (dest/f'{dim}-{mode}-{seed}.csv').open('w') as f:
                cmd=[exe,lab/'resources/26.4.1','minecraft:'+dim,seed,args.levels,str(args.tiles),mode]
                subprocess.run(cmd,stdout=f,check=True,timeout=660)
