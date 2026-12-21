"""Separate missing interior support from sky at a boundary. Depth means the captured opaque pass."""
from pathlib import Path
import argparse, json
import numpy as np
from scipy.ndimage import label,find_objects,maximum_filter, minimum_filter
import pose_stability as pose
import image_scores as ref

def describe(mask,depth,finite,matrix,details):
    labs,n=label(mask,structure=np.ones((3,3),np.uint8))
    points=np.bincount(labs.ravel())[1:]
    sizes=np.argsort(-points)[:details]
    slices=find_objects(labs)
    out=[]
    for idx in sizes:
        sr,sc=slices[idx]
        yy,xx=np.where(labs[sr,sc]==idx+1)
        y=yy+sr.start
        x=xx+sc.start
        p=pose.unproject(matrix[0],y,x,depth[y,x]/16)+matrix[1][:,None]
        out.append(dict(n=int(points[idx]),box=[sc.start,sr.start,sc.stop-sc.start,sr.stop-sr.start],
                        center=np.round(np.median(p,axis=1),1).tolist(),
                        radius=float(np.median(depth[y,x])),sky=int((~finite[y,x]).sum())))
    return dict(area=int(mask.sum()),islands=n,groups=out)

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("out")
    p.add_argument("reference")
    p.add_argument("names",nargs="+")
    p.add_argument("--scenes",type=Path,default=ref.cases)
    p.add_argument("--near",type=float,default=15)
    p.add_argument("--far",type=float,default=30)
    p.add_argument("--details",type=int,default=8)
    args=p.parse_args()
    ref.cases=args.scenes
    result=[]
    for i,scene in enumerate(json.loads(args.scenes.read_text())):
        mat=pose.camera(args.reference,i)
        _,d=pose.frame(args.reference,i,mat)
        valid=(d>=args.near*16)&(d<args.far*16)
        clean=np.where(np.isfinite(d),d,np.inf)
        sky=~np.isfinite(d)
        interior=~maximum_filter(sky,size=5,mode="constant",cval=1)
        close=(maximum_filter(clean,size=5)-minimum_filter(clean,size=5,mode='constant',cval=0))<4
        for n in args.names:
            _,a=pose.frame(n,i,mat)
            holes=valid&~np.isfinite(a)
            row=dict(scene=scene['name'],index=i,run=n,n=int(valid.sum()),missing=int(holes.sum()))
            for name,mask in [('skyline',holes&~interior),('interior',holes&interior),('flat',holes&close&interior),
                              ('behind',valid&interior&np.isfinite(a)&(a>d+4)),
                              ('front',valid&interior&np.isfinite(a)&(a<d-4))]:
                row[name]=describe(mask,d,np.isfinite(a),mat,args.details)
            assert row['skyline']['area']+row['interior']['area']==row['missing']
            print(i,n,row['n'],row['missing'],*(row[k]['area']for k in ['skyline','interior','flat','behind','front']),flush=True)
            result.append(row)
    with (ref.lab/'results'/(args.out+'.json')).open('x') as f:
        json.dump(result,f,indent=2)
if __name__=='__main__':main()
