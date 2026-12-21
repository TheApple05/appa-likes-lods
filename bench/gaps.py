"""Find empty pixels over a projected fixed reference. Classify enclosed gaps separately from open sky."""
from pathlib import Path
import argparse, json, math, struct, zlib
import numpy as np
import scipy.ndimage as ndi
import image_scores as views

ap=argparse.ArgumentParser()
ap.add_argument('out')
ap.add_argument('runs',nargs='+')
ap.add_argument('--scene',type=int,default=0)
ap.add_argument('--ref',default='ref32-multi')
ap.add_argument('--scenes',type=Path,default=views.cases)
ap.add_argument('--cap',default='all')
ap.add_argument('--settled',action='store_true')
a=ap.parse_args()
views.cases=a.scenes
i=a.scene
ref=views.lab/'peer-runs'/a.ref
f=f'settled-{i}.png'
camera=views.projection(ref,i,f)
inv=np.linalg.inv(np.array(camera['viewProjection']).reshape(4,4).T)
base=np.frombuffer(zlib.decompress((ref/'screenshots'/(f+'.depth.z')).read_bytes()),'<f4').reshape(1440,2560)
_,radius=views.ground(ref,i)
mask=(radius>=15)&(radius<=30)
def position(x,y):
    v=inv@np.array([2*(x+.5)/2560-1,1-2*(y+.5)/1440,base[y,x],1.])
    return [round(float(v[j]/v[3]+camera[n]),2) for j,n in enumerate('xyz')]
def extent(d):
    # A skyline extending beyond 30 chunks is clipped to the actual mask.
    valid=(d<=30)
    return np.where(valid.any(axis=0),np.argmax(valid,axis=0),len(d))
reference_top=extent(radius)
valid=(reference_top<1440)
out=[]
for run in a.runs:
    for path in views.source(run,i,not a.settled,[]):
        if a.cap!='all' and path.name not in a.cap.split(','):continue
        if not path.with_suffix('.png.depth.z').exists():continue
        peer=path.parent.name=='screenshots'
        if peer:
            depth=views.peer_depth(path.parent.parent,i,path.name)
        else:
            depth=views.horizon_depth(path,i)
        sky=~np.isfinite(depth)
        missing=sky&mask
        # An enclosed hole has no 4-connected path to the boundary of the frame.
        filled=ndi.binary_fill_holes(~sky)
        closed=missing&filled
        labels,count=ndi.label(missing)
        sizes=np.bincount(labels.ravel())
        components=[]
        loc=ndi.find_objects(labels)
        for label in np.argsort(sizes[1:])[-5:][::-1]+1:
            y,x=loc[label-1]
            iy,ix=np.where(labels[y,x]==label)
            k=len(iy)//2
            px,py=int(x.start+ix[k]),int(y.start+iy[k])
            components.append(dict(size=int(sizes[label]),enclosed=bool(closed[py,px]),
                                   bbox=[x.start,y.start,x.stop,y.stop],reference=position(px,py),
                                   ref_chunks=round(float(radius[py,px]),2),sample=[px,py]))
        line=extent(depth)
        delta=np.where(line<1440,abs(line-reference_top),1440)[valid]
        data=dict(run=run,capture=path.name,empty=int(missing.sum()),closed=int(closed.sum()),
                  mask=int(mask.sum()),p50=float(np.median(delta)),p95=float(np.percentile(delta,95)),
                  mae=float(np.mean(delta)),skyline_columns=int(valid.sum()),components=components)
        out.append(data)
        print(run,path.name,'empty',data['empty'],'enclosed',data['closed'],'skyline',round(data['mae'],2),
              'largest',components[0] if components else None,flush=True)
assert out
(views.lab/'results'/(a.out+'.json')).write_text(json.dumps(out,indent=2))
