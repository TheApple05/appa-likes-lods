"""Which of the silhouette discrepancies really come from vines? Use reference hits and the world NBT."""
from pathlib import Path
import json, argparse, collections
import numpy as np
import pose_stability as pose
import image_scores as ref
import map_cases as mc
import hit_errors as hits

def name(b,x,y,z):
    section=b.get(y>>4)
    if not section:return "minecraft:air"
    p=section['palette']
    n=0
    if len(p)>1:
        bits=max(4,(len(p)-1).bit_length())
        w,t=divmod(int(((y&15)*16+(z&15))*16+(x&15)),64//bits)
        n=(int(section['data'][w])>>(bits*t))&((1<<bits)-1)
    return mc.wc.entry(p[n])[0]

def main():
    p=argparse.ArgumentParser()
    p.add_argument("out")
    p.add_argument("reference")
    p.add_argument("engine")
    p.add_argument("--scenes",type=Path,default=ref.cases)
    args=p.parse_args()
    ref.cases=args.scenes
    world=ref.lab/'peer-runs/reference1/saves/PerfBench'
    pixels=collections.defaultdict(collections.Counter)
    for i,scene in enumerate(json.loads(args.scenes.read_text())):
        mat=pose.camera(args.reference,i)
        _,d=pose.frame(args.reference,i,mat)
        _,a=pose.frame(args.engine,i,mat)
        for key,mask in [('missing',~np.isfinite(a)),('too_far',np.isfinite(a)&(a>d+2)),('nearer',np.isfinite(a)&(a<d-2))]:
            y,x=np.where(mask & (d>=240)&(d<480))
            # sample just inside, and either side of the nearest integer plane
            xyz=np.floor(pose.unproject(mat[0],y,x,(d[y,x]+.015)/16)+mat[1][:,None]).astype(int)
            unique,count=np.unique(xyz.T,axis=0,return_counts=True)
            for ((x,y,z),cnt)in zip(unique,count):
                pixels[int(x)>>4,int(z)>>4][(key,int(x),int(y),int(z))]+=int(cnt)
    report=collections.defaultdict(collections.Counter)
    for cx,cz,chunk in mc.chunks(Path(mc.wc.region_folder(world,'overworld')),pixels):
        blocks={sec['Y']:sec['block_states'] for sec in chunk['sections'] if 'block_states'in sec}
        for (key,x,y,z),count in pixels[cx,cz].items():
            v=name(blocks,x,y,z)
            if v=='minecraft:vine':
                cover=next((q for i in range(y+1,320)if (q:=name(blocks,x,i,z))not in ('minecraft:vine','minecraft:air')),None)
                v+=' covered' if cover else ' exposed'
            report[key][v]+=count
    for key,counts in report.items():
        print(key,sum(counts.values()),counts.most_common(7))
    with (ref.lab/'results'/(args.out+'.json')).open('x') as f:json.dump(report,f,indent=2)
if __name__=='__main__':main()
