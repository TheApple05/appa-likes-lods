"""Validate independent voxel rays against native Java rasterization. Compare unadjusted reach."""
from pathlib import Path
import argparse,csv,io,json,math,struct,subprocess
import numpy as np
import image_scores as s

ap=argparse.ArgumentParser()
ap.add_argument("tag")
ap.add_argument("runs",nargs="*")
ap.add_argument("--step",type=int,default=8)
ap.add_argument("--validate",action='store_true')
ap.add_argument("--save-plan",action='store_true',help="save voxel footprints and real ray totals for offline planner testing")
ap.add_argument("--geometry",type=Path,default=s.lab/'fixtures/java-volume.hvr')
args=ap.parse_args()
if args.validate:
    sets=[('summit','ref32-multi'),('holdout','hold-ref32')]
else:
    sets=[('distant',None)]
sh=(1440,2560)
small=(slice(args.step//2,None,args.step),)*2
ys,xs=np.mgrid[0:sh[0],0:sh[1]][:,small[0],small[1]]
u=2*(xs+.5)/2560-1
v=1-2*(ys+.5)/1440
def projection(scene):
    a,b=scene['from'],scene['to']
    yaw=math.radians(scene.get('yaw',math.degrees(math.atan2(a[0]-b[0],b[2]-a[2]))))
    pitch=math.radians(scene['pitch'])
    eye=np.array(a,dtype=float)
    eye[1]+=1.62
    front=np.array([-math.sin(yaw)*math.cos(pitch),-math.sin(pitch),math.cos(yaw)*math.cos(pitch)])
    right=np.array([-math.cos(yaw),0,-math.sin(yaw)])
    up=np.cross(right,front)
    ray=front+math.tan(math.radians(35))*((16/9)*u[:,:,None]*right+v[:,:,None]*up)
    return eye,ray

def check_matrix(proj,rays):
    inv=np.linalg.inv(proj)
    actual=np.stack([inv[i,0]*u+inv[i,1]*v+inv[i,3] for i in range(3)],axis=-1)
    def unit(x):return x/np.linalg.norm(x,axis=-1,keepdims=True)
    delta=np.linalg.norm(unit(actual)-unit(rays),axis=-1)
    if delta.max()>.0005: raise ValueError(('unmatched camera',delta.min(),np.median(delta),delta.max()))
    return float(delta.max())

req=io.BytesIO()
cases=[(a,b,i,scene) for a,b in sets for i,scene in enumerate(json.loads(Path(__file__).with_name(a+'.json').read_bytes()))]
req.write(struct.pack('<I',len(cases)))
for a,b,i,scene in cases:
    eye,ray=projection(scene)
    req.write(struct.pack('<4dI',*eye,4096.,u.size))
    req.write(ray.astype('<f8').tobytes())
vol=subprocess.run([s.lab/'outer-trace.exe',args.geometry],input=req.getvalue(),stdout=subprocess.PIPE,check=True).stdout
ref=np.frombuffer(vol,dtype='<f4').reshape(len(cases),*u.shape,4)
rows=[]
if args.save_plan:
    dist=(s.lab/'results'/'outer-counts.txt').open('w')
    with args.geometry.open('rb') as source:
        assert source.read(4)==b'HVR1'
        chunks=[]
        while head:=source.read(12):
            x,z,count=struct.unpack('<3i',head)
            chunks.append((x,z));source.seek(4*count,1)
    print(len(chunks),file=dist)
    for x,z in chunks:print(x,z,file=dist)
for (a,b,i,scene),hit in zip(cases,ref):
    s.cases=Path(__file__).with_name(a+'.json')
    radius,kind,through,height=hit.transpose(2,0,1)
    eye,ray=projection(scene)
    certain=((kind==1)|(kind>=8))&(through==0)
    if args.save_plan:
        test=certain&(radius>=32*16)&(radius<160*16)
        d=ray[:, :, [0,2]][test]
        coords=(eye[[0,2]]+d/np.linalg.norm(d,axis=1,keepdims=True)*(radius[test,None]+.0005))//16
        ix,n=np.unique(coords.astype(int),axis=0,return_counts=True)
        print(scene['name'],*scene['from'],scene['yaw'],len(ix),file=dist)
        for (x,z),count in zip(ix,n):print(x,z,count,file=dist)
    for run in ([b] if b else args.runs or [None]):
        measured=None
        if run is not None:
            path=next(s.source(run,i))
            if path.parent.name=='screenshots':
                meta=s.projection(path.parent.parent,i,path.name)
                proj=np.array(meta['viewProjection']).reshape(4,4).T
                measured=s.peer_depth(path.parent.parent,i,path.name)[small]*16
            else:
                import zlib
                measured=s.horizon_depth(path,i)[small]*16
                block=zlib.decompress(path.with_suffix('.png.depth.z').read_bytes())
                proj=np.frombuffer(block,dtype='<f4',count=16,offset=16).reshape(4,4).T.astype(float)
            angle=check_matrix(proj,ray)
        for lo,hi in ([(15,30)] if args.validate else [(15,30),(32,48),(48,64),(64,96),(96,128),(128,160),(32,160)]):
            band=(radius>=lo*16)&(radius<hi*16)
            for label,scope in [('solid',certain),('canopy',kind==2),('water',kind==3),('all',kind>0)]:
                mask=band&scope
                n=int(mask.sum())
                if not n:continue
                row=dict(scene=scene['name'],run=run,lo=lo,hi=hi,kind=label,n=n,mean_y=float(np.mean(height[mask])))
                if measured is not None:
                    e=abs(measured[mask]-radius[mask])
                    y=measured[mask]
                    row.update(matrix_max=angle,missing=np.mean(~np.isfinite(y)),within_025=np.mean(e<=.25),within_2=np.mean(e<=2),
                        within_8=np.mean(e<=8),within_16=np.mean(e<=16),within_32=np.mean(e<=32),
                        p50=np.quantile(e,.5,method='inverted_cdf'),p95=np.quantile(e,.95,method='inverted_cdf'))
                rows.append(row)
                if label=='solid' and (args.validate or (lo==32 and hi==160)):
                    print(scene['name'],run,'solid rays',n,*[(k,round(float(row[k]),5)) for k in ('within_025','within_2','within_8','p50','p95') if k in row],flush=True)
destination=s.lab/'results'/(args.tag+'.csv')
if args.save_plan:dist.close()
assert rows
with destination.open('w',newline='') as f:
    w=csv.DictWriter(f,fieldnames=rows[0].keys());w.writeheader();w.writerows(rows)
print(len(rows),'measurements in',destination.name)
