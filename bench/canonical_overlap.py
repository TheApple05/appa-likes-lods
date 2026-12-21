"""Compare warm/cold geometry to the actual set of chunks saved after a flight."""
from pathlib import Path
import numpy as np, json, struct, sys
import image_scores as images
a,b=sys.argv[1:]
r=images.lab/'results'
fa,fb=(r/n/'settled-0.png' for n in (a,b))
def saved(path):
    chunks=set()
    for f in (path/'game/saves/LodBench/dimensions/minecraft/overworld/region').glob('r.*.*.mca'):
        rx,rz=map(int,f.name.split('.')[1:3])
        with f.open('rb') as stream:
            hdr=stream.read(4096)
        for i,w in enumerate(struct.unpack('>1024I',hdr)):
            if w:chunks.add((rx*32+i%32,rz*32+i//32))
    return chunks
def traced(name):
    with (r/name/'events.jsonl').open() as f:
        rows=[json.loads(l) for l in f if '"kind": "status"' in l]
    tags={}
    for row in rows:
        for t,tag,x,z,k,n in row['lod']['trace'][2]:
            if k==0 and tag in ['saved','decorated','generate','baked']:
                tags[(x,z)]=tag
    return tags
s=saved(fa.parent)
old,new=traced(a),traced(b)
world={k for k,v in new.items() if v=='saved' and old.get(k)!='saved'}
x,y,z=json.loads(images.cases.read_bytes())[0]['from']
print('After flight',len(s),'region slots, saved on warm only per trace',len(world))
d,e=(images.horizon_depth(f,0)*16 for f in [fa,fb])
m=(np.minimum(d,e)>=240)&(np.minimum(d,e)<480)&np.isfinite(d)&np.isfinite(e)
yy,xx=np.nonzero(m)
dv=d[yy,xx]
ev=e[yy,xx]
diff=np.abs(dv-ev)
raw=images.zlib.decompress(fa.with_suffix('.png.depth.z').read_bytes())
vp=np.frombuffer(raw,dtype='<f4',count=16,offset=16).reshape(4,4).T
u=2*(xx+.5)/2560-1;v=1-2*(yy+.5)/1440
iv=np.linalg.inv(vp)
def axis(i):return iv[i,0]*u+iv[i,1]*v+iv[i,3]
dx,dz=axis(0),axis(2);ln=np.hypot(dx,dz)
def keys(radius):
    return np.floor((x+dx*radius/ln)/16).astype('i8')*10000000+np.floor((z+dz*radius/ln)/16).astype('i8')
for title,cat in [('post-flight save',s),('newly read from save',world)]:
    ids=np.array([cx*10000000+cz for cx,cz in cat],dtype='i8')
    for offset in [1.,.998]:
        cold=np.isin(keys(dv*offset),ids)
        warm=np.isin(keys(ev*offset),ids)
        print(title,'lookup offset',offset,'for chunk attribution only')
        for label,mask in [('all',np.ones_like(cold)),('change > 1 block',diff>1.)]:
            print(label,mask.sum(),'both',np.sum(mask&cold&warm),'either',np.sum(mask&(cold|warm)),'neither',np.sum(mask&~(cold|warm)))
