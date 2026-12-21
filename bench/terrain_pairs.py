"""Compare actual terrain, decoration and scheduled fluid work across worldgen builds."""
from pathlib import Path
import argparse,sys,subprocess,os,json,statistics,csv,hashlib
lab=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))
p=argparse.ArgumentParser()
p.add_argument('name')
p.add_argument('--before',default='p44')
p.add_argument('--after',default='p56')
p.add_argument('--dimensions',default='overworld,the_nether,the_end')
p.add_argument('--seeds',default='1234,0,-5827336,672123456789')
p.add_argument('--count',type=int,default=8)
p.add_argument('--side',type=int,default=8)
p.add_argument('--exe',type=Path)
p.add_argument('--stats',action='store_true')
a=p.parse_args()
dest=lab/'results'/a.name
src=Path(__file__).parent
def meta(tag):
    return json.loads((lab/'bin'/tag/'source.json').read_text())
def link():
    old,new=map(meta,(a.before,a.after))
    o=old['compiler']
    c=new['compiler']
    assert [s for s in c[:-2] if not s.startswith('metadata=')]==[s for s in o[:-2] if not s.startswith('metadata=')]
    assert old['sha256']==new['sha256']
    assert c[-2]!=o[-2]
    command=new['linker'][:-3]
    command[command.index('--crate-name=lod_grid_bench')]='--crate-name=paired_terrain'
    i=command.index('--extern')+1
    command[i]=command[i].replace('horizon_world=','after=')
    code=(src/'grid_interleaved.rs').read_text().split('fn main()')[0]+(src/'terrain_pairs.rs').read_text()
    file=dest/'terrain.rs'
    file.write_text(code)
    binary=dest/'terrain.exe'
    command+=['--extern','before='+o[-2],'--extern',next(s for s in c if s.startswith('horizon_core=')),'-o',str(binary),str(file)]
    subprocess.run(command,env=dict(os.environ,RUSTC_BOOTSTRAP='1'),check=True)
    return binary
def stats():
    data={}
    from collections import defaultdict
    for path in dest.glob('*.csv'):
        dim=path.name.split('-')[0]
        row=data.setdefault(dim,[])
        with path.open()as f:
            row+=list({k:int(v)for k,v in r.items()}for r in csv.DictReader(f))
    results={}
    for dim,rows in sorted(data.items()):
        if not rows:continue
        def ratio(kind,rows):
            b=sum(r['old_'+kind]for r in rows)
            return sum(r['new_'+kind]for r in rows)/b if b else None
        d={key:sum(r[key]for r in rows) for key in ('chunks','blocks','post')}
        d['batches']=len(rows)
        d['median_cycles_ratio']=statistics.median(r['new_cycles']/r['old_cycles']for r in rows)
        d['cycles_ratio']=ratio('cycles',rows)
        d['by_order']=[ratio('cycles',[r for r in rows if r['order']==i]) for i in range(2)]
        d['cycles_gain_batches']=sum(r['new_cycles']<r['old_cycles']for r in rows)
        d['elapsed_ratio']=ratio('ns',rows)
        d['median_noise_elapsed_ratio']=statistics.median(r['new_noise']/r['old_noise'] for r in rows if r['old_noise']>0)
        print(dim,d)
        results[dim]=d
    (dest/'summary.json').write_text(json.dumps(results,indent=2))
if not a.stats:
    dest.mkdir(exist_ok=False)
    (dest/'params.json').write_text(json.dumps(vars(a),indent=2,default=str))
    exe=a.exe or link()
    for seed in a.seeds.split(','):
        for dim in a.dimensions.split(','):
            print('compare',seed,dim,flush=True)
            with (dest/f'{dim}-{seed}.csv').open('w')as out:
                subprocess.run([exe,lab/'resources/26.4.1','minecraft:'+dim,seed,str(a.side),str(a.count)],
                    env=dict(os.environ,RUST_MIN_STACK='12582912'),stdout=out,check=True,timeout=1000)
stats()
