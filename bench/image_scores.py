"""Fixed camera visual diagnostics. Compare only terrain pixels at the desired true distance.
A 32-chunk rasterized reference supplies the mask. No invented depth for LOD renderers.
"""
import argparse
import csv
import math
import struct
from functools import lru_cache
import json
import os
from pathlib import Path
import zlib
import numpy as np
from PIL import Image
import scipy.ndimage as nd

lab=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))
cases=Path(__file__).with_name('summit.json')

def color(path):
    with Image.open(path) as im:
        a=np.asarray(im.convert('RGB')).astype('float32')
        assert a.shape==(1440,2560,3), (path,a.shape)
        return a

def luminance(a):
    return .2126*a[:,:,0]+.7152*a[:,:,1]+.0722*a[:,:,2]

def projection(root,i,filename):
    events=[json.loads(l) for l in next(root.glob('*.events.jsonl')).read_text().splitlines()]
    camera=next(e for e in events if e['event']=='camera' and e['file']==filename)
    target=json.loads(cases.read_text())[i]
    pose=np.array(target['from'],dtype=float)
    pose[1]+=1.62
    assert np.allclose(pose,[camera[k] for k in 'xyz'],rtol=0,atol=.01)
    assert abs(camera['pitch']-target['pitch'])<.01 and abs(camera['fov']-70)<.01
    a,b=target['from'],target['to']
    yaw=target.get('yaw',math.degrees(math.atan2(a[0]-b[0],b[2]-a[2])))
    assert abs((camera['yaw']-yaw+180)%360-180)<.01
    return camera

def ground(ref,i):
    f=f'settled-{i}.png'
    return color(ref/'screenshots'/f),peer_depth(ref,i,f)

def peer_depth(ref,i,f):
    cam=projection(ref,i,f)
    proj=np.array(cam['viewProjection'],dtype=np.float64).reshape(4,4).T
    data=zlib.decompress((ref/'screenshots'/(f+'.depth.z')).read_bytes())
    depth=np.frombuffer(data,dtype='<f4').reshape(1440,2560)
    sidecar=ref/'screenshots'/(f+'.dh.json')
    # At high altitude the native 12-chunk terrain can be entirely out
    # of frame while DH's separate pass draws the whole landscape.
    radius=radius_from_depth(proj,depth,early=f.startswith('scene-') or sidecar.exists())
    if sidecar.exists():
        # DH's native Blaze pass retains its own depth attachment. Check
        # both matrix conventions against the actual main camera before
        # accepting any DH distance. Keep native near occlusion intact.
        state=json.loads(sidecar.read_text())
        assert state['file']==f and state['pass']=='OPAQUE_AND_TRANSPARENT'
        assert (state['direction'],state['range'])==('REVERSE_Z','ZERO_TO_POS_ONE')
        mat=lambda k:np.array(state[k],dtype=np.float64).reshape(4,4)
        assert np.allclose(mat('mcProjection')@mat('mcView'),proj,rtol=0,atol=2e-5)
        assert np.allclose(mat('projection')@mat('view'),mat('world'),rtol=0,atol=2e-5)
        raw=zlib.decompress(sidecar.with_suffix('.z').read_bytes())
        far=radius_from_depth(mat('world'),np.frombuffer(raw,dtype='<f4').reshape(1440,2560),early=f.startswith('scene-'))
        radius=np.where(np.isfinite(radius),radius,far)
    native=ref/'screenshots'/(f+'.voxy.json')
    if native.exists():
        assert not sidecar.exists()
        state=json.loads(native.read_bytes())
        assert state['file']==f and state['pass']=='NormalRenderPipeline'
        assert state['clipMode']==0x935F
        assert np.allclose([state[k] for k in 'xyz'],[cam[k] for k in 'xyz'],atol=.001,rtol=0)
        mat=lambda k:np.array(state[k],dtype=np.float64).reshape(4,4).T
        assert np.allclose(mat('vanillaProjection')@mat('view'),proj,rtol=0,atol=2e-5)
        assert np.allclose(mat('projection')@mat('view'),mat('mvp'),rtol=0,atol=2e-5)
        assert mat('projection')[2,3]>0 and mat('projection')[3,2]==-1
        raw=zlib.decompress(native.with_suffix('.z').read_bytes())
        far=radius_from_depth(mat('mvp'),np.frombuffer(raw,dtype='<f4').reshape(1440,2560),early=f.startswith('scene-'))
        # Voxy writes one depth value for everything beyond Minecraft's
        # far plane. Replace only these saturated depths. Main-pass holes
        # and all unclipped pixels retain exactly their recorded values.
        clipped=(depth>0)&(depth<=1.21e-7)
        radius=np.where(clipped,far,radius)
    return radius

def radius_from_depth(proj,depth,early=False):
    # Reverse Z clears to 0. During joining, especially with distinct DH
    # and main passes, an entire attachment can still be untouched. Do
    # not invent terrain or accept this in any settled reference frame.
    if early and not np.any(depth):
        return np.full(depth.shape, np.inf, dtype='f')
    inv=np.linalg.inv(proj).astype('float32')
    if not (np.isfinite(depth).all() and 0<np.max(depth)<=1 and np.min(depth)>=0):
        raise ValueError('depth capture is invalid')
    x=np.arange(2560,dtype='f')[None,:]
    y=np.arange(1440,dtype='f')[:,None]
    u=2*(x+.5)/2560-1
    v=1-2*(y+.5)/1440
    def dot(n):return inv[n,0]*u+inv[n,1]*v+inv[n,2]*depth+inv[n,3]
    w=dot(3)
    radius=np.hypot(dot(0),dot(2))/np.maximum(w,1e-9)/16.0
    radius[depth==0]=np.inf
    return radius

def horizon_depth(f,i):
    raw=zlib.decompress(f.with_suffix('.png.depth.z').read_bytes())
    magic,w,h=struct.unpack_from('<8sII',raw)
    if (magic,w,h)!=(b'HZDP\x01\0\0\0',2560,1440):
        raise ValueError('bad depth stream')
    proj=np.frombuffer(raw,dtype='<f4',count=16,offset=16).reshape(4,4).T
    observed=np.frombuffer(raw,dtype='<f8',count=3,offset=80)
    depth=np.frombuffer(raw,dtype='<f4',offset=104).reshape(h,w)
    target=np.array(json.loads(cases.read_text())[i]['from'],dtype=float)
    target[1]+=1.62
    assert np.allclose(observed,target,atol=.01,rtol=0),(f,observed,target)
    return radius_from_depth(proj,depth,early=f.name.startswith('scene-'))

def box(a):
    return nd.uniform_filter(a,size=9,mode='nearest')

def ssim(a,b):
    # Local luminance SSIM with a 9-pixel square window. See Wang et al., 2004.
    am,bm=box(a),box(b)
    v1=np.maximum(box(a*a)-am*am,0)
    v2=np.maximum(box(b*b)-bm*bm,0)
    cov=box(a*b)-am*bm
    ca,cb=(.01*255)**2,(.03*255)**2
    s=(2*am*bm+ca)*(2*cov+cb)/((am*am+bm*bm+ca)*(v1+v2+cb))
    return np.clip(s,-1.,1.)

def edges(a):
    return np.hypot(nd.sobel(a,axis=0),nd.sobel(a,axis=1))/8

def metrics(a,b,d,observed=None):
    yref,yimg=luminance(a),luminance(b)
    grad,grad_b=edges(yref),edges(yimg)
    structural=ssim(yref,yimg)
    delta=np.abs(a-b).mean(axis=2)
    # An edge, or diffuse blue in its place. The latter is a proxy for empty or
    # completely fogged-out terrain, reported separately from image similarity.
    flat=(nd.maximum_filter(grad_b,size=5)<1.0)&(b[:,:,2]>b[:,:,0]+18)&(b[:,:,2]>160)
    near=(d>=4)&(d<=10)
    far=(d>=15)&(d<=30)
    for region,mask in [('near',near),('far',far),('15-20',(d>=15)&(d<20)),('20-25',(d>=20)&(d<25)),('25-30',(d>=25)&(d<=30))]:
        if not np.any(mask): continue
        # Registration from the native camera only. No fitted colour correction.
        ref_edges=(grad>=12)&mask
        measured=(grad_b>=12)&mask
        recall=np.mean(nd.maximum_filter(grad_b,size=3)[ref_edges]>=12) if ref_edges.any() else None
        precision=np.mean(nd.maximum_filter(grad,size=3)[measured]>=12) if measured.any() else None
        depth_metrics=dict(depth_missing=None,depth_p50_blocks=None,depth_p95_blocks=None,within_one_block=None,within_two_blocks=None)
        if observed is not None:
            difference=np.abs(observed[mask]-d[mask])*16.
            depth_metrics['depth_missing']=float(np.mean(~np.isfinite(difference)))
            depth_metrics['within_one_block']=float(np.mean(difference<=1))
            depth_metrics['within_two_blocks']=float(np.mean(difference<=2))
            depth_metrics['depth_p50_blocks'],depth_metrics['depth_p95_blocks']=map(float,np.quantile(difference,[.5,.95],method='inverted_cdf'))
        yield dict(region=region,pixels=int(mask.sum()),mae=float(delta[mask].mean()),ssim=float(structural[mask].mean()),**depth_metrics,
                   edge_recall=float(recall) if recall is not None else None,
                   edge_precision=float(precision) if precision is not None else None,
                   texture=float(grad_b[mask].mean()/max(grad[mask].mean(),1e-6)),
                   blue_on_edge=float(flat[ref_edges].mean()) if ref_edges.any() else None)

@lru_cache(maxsize=32)
def poses(path):
    last=None
    result={}
    with (path/'events.jsonl').open() as stream:
        for line in stream:
            if '"kind": "status"' in line:
                row=json.loads(line)
                last={k:row[k] for k in ('index','pos','yaw','pitch')}
            elif '"kind": "capture"' in line:
                result[json.loads(line)['file']]=last
    return result

def check_horizon(path,i,f):
    last=poses(path)[f.name]
    target=json.loads(cases.read_text())[i]
    a,b=target['from'],target['to']
    yaw=target.get('yaw',math.degrees(math.atan2(a[0]-b[0],b[2]-a[2])))
    assert last and last['index']==i and np.allclose(last['pos'],a,rtol=0,atol=.01),f
    assert abs((last['yaw']-yaw+180)%360-180)<.01 and abs(last['pitch']-target['pitch'])<.01,f

def source(n,i,early=False,excluded=None):
    peer=lab/'peer-runs'/n
    if peer.is_dir():
        path=peer/'screenshots'
        files=[path/f'settled-{i}.png']
        if early: files=list(sorted(path.glob(f'scene-{i}-*.png')))+files
        for f in files:
            if f.exists():
                if early and excluded is not None and f.name.startswith("scene-"):
                    events=(json.loads(l) for l in next(peer.glob('*.events.jsonl')).read_text().splitlines())
                    camera=next(e for e in events if e['event']=='camera' and e['file']==f.name)
                    if abs(camera['fov']-70)>=.01:
                        excluded.append(dict(run=n,file=f.name,fov=camera['fov'],reason='camera FOV outside tolerance'))
                        print('EXCLUDED',n,f.name,'fov',camera['fov'],flush=True)
                        continue
                projection(peer,i,f.name)
                yield f
    else:
        path=lab/'results'/n
        files=[path/f'settled-{i}.png',path/f'timeout-{i}.png']
        if early: files=list(sorted(path.glob(f'scene-{i}-*.png')))+files
        for f in files:
            if f.is_file():
                check_horizon(path,i,f)
                yield f

def main():
    global cases
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('out')
    p.add_argument('names',nargs='+')
    p.add_argument('--indices',default='0,1,2,3,4')
    p.add_argument('--early',action='store_true')
    p.add_argument('--ref',default='ref32-multi')
    p.add_argument('--scenes',type=Path,default=cases)
    args=p.parse_args()
    cases=args.scenes
    rows=[]
    excluded=[]
    out=lab/'results'/(args.out+'.csv')
    for i in map(int,args.indices.split(',')):
        a,d=ground(lab/'peer-runs'/args.ref,i)
        for n in args.names:
            for f in source(n,i,args.early,excluded):
                observed=None
                if f.parent.parent==lab/'results' and f.with_suffix('.png.depth.z').exists():
                    observed=horizon_depth(f,i)
                elif f.parent.name=='screenshots' and f.with_suffix('.png.depth.z').exists() and (
                        n.startswith(('v','hold-v')) or f.with_suffix('.png.dh.json').exists()):
                    observed=peer_depth(f.parent.parent,i,f.name)
                for row in metrics(a,color(f),d,observed):
                    row.update(run=n,index=i,capture=f.name)
                    rows.append(row)
                    if row['region']=='far':
                        print(i,n,f.name,' '.join(f'{k}={row[k]:.4f}' for k in ['mae','ssim','edge_recall','texture','blue_on_edge'] if row[k] is not None),flush=True)
                with out.with_suffix('.partial.csv').open('w',newline='') as fp:
                    csvout=csv.DictWriter(fp,fieldnames=rows[0])
                    csvout.writeheader()
                    csvout.writerows(rows)
    out.with_suffix('.excluded.json').write_text(json.dumps(excluded,indent=2))
    if not rows: raise RuntimeError('No matched frames')
    with out.open('w',newline='') as fp:
        csvout=csv.DictWriter(fp,fieldnames=rows[0])
        csvout.writeheader()
        csvout.writerows(rows)
    out.with_suffix('.partial.csv').unlink(missing_ok=True)

if __name__=='__main__': main()
