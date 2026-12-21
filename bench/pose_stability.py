"""Track the same reference points through all views. No renderer supplies the mask.
This is view consistency across discrete camera moves. It cannot see intervening flashes.
"""
from pathlib import Path
import json,os,sys,csv,argparse,zlib
import numpy as np
from scipy.ndimage import map_coordinates
import image_scores as metrics

lab=metrics.lab
width,height=2560,1440
def camera(name,i):
    path=lab/'peer-runs'/name
    if path.is_dir():
        cam=metrics.projection(path,i,f'settled-{i}.png')
        mat=np.array(cam['viewProjection']).reshape((4,4)).T
        pos=np.array([cam[k] for k in 'xyz'])
    else:
        f=next(metrics.source(name,i))
        data=zlib.decompress(f.with_suffix('.png.depth.z').read_bytes())
        mat=np.frombuffer(data,'<f4',count=16,offset=16).reshape(4,4).T.astype('d')
        pos=np.frombuffer(data,'<f8',count=3,offset=80)
    if not np.isfinite(mat).all() or not np.allclose(mat[[0,1,3],3],0,atol=1e-5):
        raise ValueError(f'non-relative camera at {name} {i}')
    return mat,pos

def world_matrix(proj):
    return proj[[0,1,3],:3]

def unproject(mat,row,col,radius):
    x=(col+.5)*(2/width)-1
    y=1-(row+.5)*(2/height)
    relative=np.linalg.inv(world_matrix(mat))@np.array([x,y,np.ones_like(x)])
    return relative*(radius*16./np.hypot(relative[0],relative[2]))

def project(mat,points):
    coords=world_matrix(mat)@points
    w=coords[2]
    with np.errstate(invalid='ignore',divide='ignore'):
        col=(coords[0]/w+1)*(width/2)-.5
        row=(1-coords[1]/w)*(height/2)-.5
    return row,col,(w>0)&(row>=.5)&(row<height-1.5)&(col>=.5)&(col<width-1.5)

def frame(n,i,refcam):
    file=next(metrics.source(n,i))
    c=metrics.color(file)
    if file.parent.name=='screenshots':
        d=metrics.peer_depth(file.parent.parent,i,file.name)
    else:
        d=metrics.horizon_depth(file,i)
    a,b=camera(n,i)
    if not (np.allclose(world_matrix(a),world_matrix(refcam[0]),atol=2e-5,rtol=0)
            and np.linalg.norm(b-refcam[1])<.01):
        raise ValueError(('projection mismatch',n,i,np.max(np.abs(world_matrix(a)-world_matrix(refcam[0]))),b-refcam[1]))
    return c,d*16

def sample(c,where):
    return np.vstack([map_coordinates(c[:,:,k],where,order=1,mode='nearest',prefilter=False) for k in range(3)])

def track(index,nxt,reference,engines,step,near,far):
    a,b=camera(reference,index),camera(reference,nxt)
    ca,da=frame(reference,index,a)
    cb,db=frame(reference,nxt,b)
    row,col=np.where((da[::step,::step]>=16*near)&(da[::step,::step]<16*far))
    row*=step;col*=step
    points=unproject(a[0],row,col,da[row,col]/16.)
    sy,sx,visible=project(a[0],points)
    assert np.allclose(row,sy,rtol=0,atol=1e-6) and np.allclose(col,sx,rtol=0,atol=1e-6)
    points+=np.subtract(a[1],b[1])[:,None]
    ty,tx,visible=project(b[0],points)
    dst=np.hypot(points[0],points[2])
    visible&=(dst>=16*near)&(dst<16*far)
    mapped=int(visible.sum())
    if not mapped:
        return
    ty,tx=ty[visible],tx[visible]
    y=np.rint(ty).astype(int);x=np.rint(tx).astype(int)
    # The same surface must actually be visible at the rounded second
    # pixel. Reject disocclusions and ambiguous depth boundaries first.
    good=np.abs(db[y,x]-dst[visible])<=1.
    if not good.any():return
    ys,xs=row[visible][good],col[visible][good]
    yt,xt=y[good],x[good]
    interp=[ty[good],tx[good]]
    expected=(da[ys,xs],db[yt,xt])
    refdelta=sample(cb,interp)-ca[ys,xs].T
    refchange=np.mean(np.abs(refdelta),axis=0)
    static=refchange<=8.
    del ca,da,cb,db
    for n in engines:
        im,d=frame(n,index,a)
        incoming=im[ys,xs].T
        erra=np.abs(d[ys,xs]-expected[0])
        del im,d
        im,d=frame(n,nxt,b)
        errb=np.abs(d[yt,xt]-expected[1])
        delta=sample(im,interp)-incoming
        del im,d
        shifted=np.mean(np.abs(delta-refdelta),axis=0)
        gooda=erra<=2.;goodb=errb<=2.
        out=dict(run=n,first=index,second=nxt,projected=mapped,visible=len(ys),still=int(static.sum()),
            first_ok=int(gooda.sum()),second_ok=int(goodb.sum()),both_ok=int((gooda&goodb).sum()),
            changed_ok=int((gooda^goodb).sum()),missing=int((~np.isfinite(erra)|~np.isfinite(errb)).sum()),
            ref_mean_rgb=float(refchange.mean()),residual=float(shifted.mean()),
            static_residual=float(shifted[static].mean())if static.any()else 0.,
            static_p95=float(np.percentile(shifted[static],95))if static.any()else 0.)
        if n==reference:
            assert out['both_ok']==out['visible'] and not out['changed_ok'] and out['residual']<1e-6
        yield out

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('out')
    p.add_argument('names',nargs='+')
    p.add_argument('--step',default=2,type=int)
    p.add_argument('--near',type=float,default=15)
    p.add_argument('--far',type=float,default=30)
    p.add_argument('--scenes',type=Path,default=metrics.cases)
    p.add_argument('--reference',default='ref32-multi')
    p.add_argument('--pairs',default='0-1,1-2,2-3,3-0,0-4')
    a=p.parse_args()
    metrics.cases=a.scenes
    assert a.step>0 and a.near>0 and a.near<a.far
    items=[]
    pairs=[tuple(map(int,pair.split('-')))for pair in a.pairs.split(',')]
    for x,y in pairs:
        rows=list(track(x,y,a.reference,a.names,a.step,a.near,a.far))
        if not rows:raise RuntimeError(f'no overlap on {x} {y}')
        print(x,y,rows[0]['visible'],flush=True)
        items.extend(rows)
    file=lab/'results'/(a.out+'.csv')
    with file.open('x',newline='')as f:
        writer=csv.DictWriter(f,fieldnames=list(items[0]))
        writer.writeheader()
        writer.writerows(items)
    file.with_suffix('.json').write_text(json.dumps(vars(a),indent=2,default=str))
    for name in a.names:
        rows=[r for r in items if r['run']==name]
        total=sum(r['visible']for r in rows)
        counts=[sum(r[k]for r in rows)for k in ('both_ok','changed_ok','missing')]
        cost=sum(r['still']*r['static_residual']for r in rows)/sum(r['still']for r in rows)
        print(name,total,counts,round(cost,3))
if __name__=='__main__':main()
