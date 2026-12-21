"""Alternating direct-grid measurements. Stop immediately on a content mismatch."""
from __future__ import annotations
import argparse
import csv
import hashlib
import json
from pathlib import Path
import re
import statistics as stats
import subprocess
import time

LINE = re.compile(r'^level (\d+) .*?: ([.0-9]+) ms/tile, .*?output (\w+), heights (\w+), p50 ([.0-9]+) ms, p95 ([.0-9]+) ms',re.M)

def parse(text):
    results={int(level):dict(mean=float(mean), content=content, heights=heights,p50=float(p50),p95=float(p95))
          for level,mean,content,heights,p50,p95 in LINE.findall(text)}
    if not results:
        raise ValueError('missing grid output')
    return results

def main():
    p=argparse.ArgumentParser()
    p.add_argument('before',type=Path)
    p.add_argument('after',type=Path)
    p.add_argument('resources',type=Path)
    p.add_argument('output',type=Path)
    p.add_argument('--seeds',default='1234,0,-5827336,672123456789')
    p.add_argument('--levels',default='0,1,2,3,4,5,6,7,8,9,10,12,16,20,22')
    p.add_argument('--tiles',type=int,default=25)
    p.add_argument('--pairs',type=int,default=4)
    p.add_argument('--modes',default='full,reduced')
    p.add_argument('--dimensions',default='minecraft:overworld')
    p.add_argument('--profile',action='store_true')
    args=p.parse_args()
    assert args.pairs > 0 and args.tiles>0
    seeds=[int(n) for n in args.seeds.split(',')]
    levels=[int(n) for n in args.levels.split(',')]
    bins={'a':args.before, 'b':args.after}
    out=args.output
    out.mkdir(parents=True)
    (out/'conditions.json').write_text(json.dumps(dict(args=vars(args),
        epoch=time.time(),sha256={key:hashlib.sha256(file.read_bytes()).hexdigest() for key,file in bins.items()}),
        default=str,indent=2))
    rows=[]
    for dim in args.dimensions.split(','):
        for mode in args.modes.split(','):
            assert mode in ('full','reduced')
            for i in range(args.pairs):
                seed=seeds[i%len(seeds)]
                raw={}
                name=f"{dim.replace(':','-')}-{mode}-{i}"
                order=['ab','ba','ba','ab'][i%4]
                for key in order:
                    cmd=[str(bins[key]),str(args.resources),'--tiles',str(args.tiles),'--seed',str(seed),'--levels',args.levels]
                    if dim != 'minecraft:overworld':
                        cmd+=['--dimension',dim]
                    if mode=='reduced':
                        cmd.append('--approximate')
                    if args.profile:
                        cmd.append('--profile')
                    log=out/f'{name}-{key}.txt'
                    with log.open('w') as f:
                        subprocess.run(cmd,stdout=f,stderr=subprocess.STDOUT,check=True,timeout=300)
                    raw[key]=parse(log.read_text())
                    if list(raw[key])!=levels:
                        raise RuntimeError('wrong keys '+str(log))
                sums=[]
                for key in 'ab':
                    sums.append(sum(r['mean']*args.tiles for r in raw[key].values()))
                for level in levels:
                    a,b=raw['a'][level],raw['b'][level]
                    if (a['content'],a['heights']) != (b['content'],b['heights']):
                        raise SystemExit(f'{name} level {level}: content mismatch {a} {b}')
                    rows.append(dict(dim=dim,mode=mode,pair=i,order=order,seed=seed,level=level,**a,
                         new_mean=b['mean'],new_p50=b['p50'],new_p95=b['p95'],ratio=b['mean']/a['mean']))
                print(name,order,'seed',seed, 'ms',round(sums[0],2),round(sums[1],2),'b/a',round(sums[1]/sums[0],4),'exact',flush=True)
                with (out/'levels.csv').open('w',newline='') as f:
                    csvout=csv.DictWriter(f,fieldnames=list(rows[0]))
                    csvout.writeheader()
                    csvout.writerows(rows)
            subset=[r for r in rows if r['mode']==mode and r['dim']==dim]
            by_level={str(n):round(stats.median(r['ratio'] for r in subset if r['level']==n),4) for n in levels}
            print(dim,mode,'median b/a by level',by_level,flush=True)
    print('exact',len(rows),'level pairs,', len(rows)*args.tiles,'tiles per binary')
if __name__=='__main__':
    main()
