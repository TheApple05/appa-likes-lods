"""Check whether the game's shared depth buffer actually includes distant terrain.
Use this only as a diagnostic when a mod composites a separate far buffer.
"""
import argparse,sys
import json
import numpy as np
from pathlib import Path
import image_scores as scores

def main():
    p=argparse.ArgumentParser()
    p.add_argument('ref')
    p.add_argument('name')
    p.add_argument('--scenes',type=Path,default=scores.cases)
    p.add_argument('--indices')
    args=p.parse_args()
    scores.cases=args.scenes
    ids=range(len(json.loads(args.scenes.read_text()))) if args.indices is None else list(map(int,args.indices.split(',')))
    peer=scores.lab/'peer-runs'/args.name
    data=[]
    for i in ids:
        _,ref=scores.ground(scores.lab/'peer-runs'/args.ref,i)
        if peer.is_dir():
            _,actual=scores.ground(peer,i)
        else:
            frame=next(scores.source(args.name,i))
            actual=scores.horizon_depth(frame,i)
        row={'index':i}
        for name,mask in {'near':(ref>=4)&(ref<10),'far':(ref>=15)&(ref<=30)}.items():
            if not mask.any(): continue
            delta=np.abs(ref[mask]-actual[mask])*16
            row[name]=dict(pixels=int(mask.sum()),sky=float(np.mean(~np.isfinite(actual[mask]))),
                           filled=float(np.mean(np.isfinite(actual[mask]))),
                           near=float(np.mean(actual[mask]<12)),
                           one_block=float(np.mean(delta<=1)),two_blocks=float(np.mean(delta<=2)),
                           ten_blocks=float(np.mean(delta<=10)))
        print(i,'ref pixels',row.get('far',{}).get('pixels'), *[n+': '+','.join(k+'='+str(round(row[n][k],4)) for k in ('sky','one_block','ten_blocks')) for n in ('near','far') if n in row],flush=True)
        data.append(row)
    postfix='-partial' if args.indices else ''
    (scores.lab/'results'/f'{args.name}-depth{postfix}.json').write_text(json.dumps(data,indent=2))
if __name__=='__main__': main()
