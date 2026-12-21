"""Validate and score first-control GPU samples against independently rendered vanilla depth.
The submitted scene stays fixed. A new pose, loss, hole, time gap or invalid frame breaks a hold.
"""
import argparse, json, struct, zlib
from pathlib import Path
import numpy as np
import image_scores as s

W,H=160,90
HEADER=struct.Struct('<IIIQ3d16f')
BYTES=HEADER.size+4*W*H
PREFIX=struct.pack('<8sII',b'HZSP\1\0\0\0',W,H)
U=2*(np.arange(W,dtype='f')[None,:]*16+8.5)/2560-1
V=1-2*(np.arange(H,dtype='f')[:,None]*16+8.5)/1440
def records(path):
    dec=zlib.decompressobj()
    pending=bytearray()
    n=0
    seen=False
    with path.open('rb') as f:
        while data:=f.read(1<<16):
            while data:
                pending.extend(dec.decompress(data,4*BYTES))
                data=dec.unconsumed_tail
                if not seen and len(pending)>=16:
                    if bytes(pending[:16])!=PREFIX:raise ValueError('Bad probe header')
                    del pending[:16]
                    seen=True
                while seen and len(pending)>=BYTES:
                    rec=bytes(pending[:BYTES])
                    del pending[:BYTES]
                    idx,w,h,us,x,y,z,*m=HEADER.unpack_from(rec)
                    n+=1
                    if idx>=5120 or n>5120 or (w,h)!=(2560,1440):raise ValueError('Probe range exceeded')
                    p=np.array(m,dtype='d').reshape(4,4).T
                    d=np.frombuffer(rec,offset=HEADER.size,dtype='<f4').reshape(H,W)
                    if not (np.isfinite([x,y,z]).all() and np.isfinite(p).all() and np.isfinite(d).all()
                            and 0<=d.min() and d.max()<=1):
                        raise ValueError(('invalid sample',path,idx))
                    yield idx,(us,np.array((x,y,z)),p,d)
                if dec.unused_data:raise ValueError('Trailing bytes in probe')
    if pending or not seen or not dec.eof:
        raise ValueError(('Truncated stream',path))

def stream(path):
    out={}
    for idx,data in records(path):
        if idx in out: raise ValueError(('repeated index',idx))
        out[idx]=data
    return out

def voxy_readback(values):
    # texelFetch returns the correctly rounded D24 ratio. On the test GPU
    # glGetTexImage uses a single-precision reciprocal followed by a multiply.
    # Reproduce the latter only after checking the input round-trips exactly.
    n=(1<<24)-1
    codes=np.rint(values.astype('d')*n)
    if not np.array_equal((codes/n).astype('f'),values):
        raise ValueError('Voxy attachment is not normalized 24-bit depth')
    return codes.astype('f')*np.float32(1/n)

def checked_inverse(m,view):
    key=m.tobytes()
    if key in view: return view[key]
    inv=np.linalg.inv(m)
    # Reconstruct rays including the four corners against a 70 degree, +X, 12 degree down camera.
    pitch=np.deg2rad(12)
    c,t=np.cos(pitch),np.sin(pitch)
    front=np.array([c,-t,0])
    right=np.array([0,0,1])
    up=np.cross(right,front)
    a=np.array([-1,-1,0,1,1])
    b=np.array([-1,1,0,-1,1])
    ray=front+np.tan(np.deg2rad(35))*((16/9)*a[:,None]*right+b[:,None]*up)
    xyz=(inv@np.stack((a,b,a*0,a*0+1)))[:3].T
    unit=lambda x:x/np.linalg.norm(x,axis=-1,keepdims=True)
    err=np.linalg.norm(unit(ray)-unit(xyz),axis=-1).max()
    if not err<.0005: raise ValueError(('camera projection',err))
    view[key]=inv.astype('f')
    return view[key]

def radius(m,d,view):
    inv=checked_inverse(m,view)
    def dot(n): return inv[n,0]*U+inv[n,1]*V+inv[n,2]*d+inv[n,3]
    w=dot(3)
    return np.where((d>0)&(w>0),np.hypot(dot(0),dot(2))/np.maximum(w,1e-12)/16,np.inf)

def held(rows,key):
    start=last=prev=None
    for row in rows:
        t=row['sec']
        if row[key]<.95 or last is None or t-last>.1 or row['seq']!=prev+1:start=None
        if row[key]>=.95:
            if start is None:start=t
            if t-start>=.5:return start
        last,prev=t,row['seq']
    return None

def verify_capture(root,cap,engine,streams,offset):
    native=engine=='horizon'
    base=(root if native else root/'screenshots')/cap['file']
    begin=cap['seconds']
    end=cap.get('end_seconds',begin)
    checks=[]
    for label,track in zip(('depth',engine),streams):
        side=Path(str(base)+'.'+label+'.z')
        if not side.exists():
            if label=='depth':raise FileNotFoundError(side)
            continue
        data=zlib.decompress(side.read_bytes())
        pic=np.frombuffer(data,offset=104 if native else 0,dtype='<f4').reshape(1440,2560)[8::16,8::16]
        options=[]
        for k,(time,_,_,image) in track.items():
            sec=time/1e6+offset
            if (begin-.012<=sec<=end+.012 if native else abs(sec-begin)<.000002):
                if label=='voxy':image=voxy_readback(image)
                options.append((int(np.count_nonzero(pic!=image)),round(abs(sec-begin),6),k))
        diff,dt,index=min(options) if options else (-1,None,None)
        checks.append(dict(file=side.name,sample=index,differ=diff,dt=dt,nonzero=int(np.count_nonzero(pic))))
    return checks

def score(name,ref,check=False):
    root=s.lab/'peer-runs'/name
    peer=root.is_dir()
    if peer:
        cfg=json.loads(next(root.glob('*.run.json')).read_text())
        engine='voxy' if cfg['args']['kind'].startswith('vox') else cfg['args']['kind']
        events=list(map(json.loads,next(root.glob('*.events.jsonl')).read_text().splitlines()))
        if not events or events[-1]['event']!='done':raise ValueError('unfinished peer trial')
        ctrl=next(e['epoch_ms']for e in events if e['event']=='playable')
        # In this pinned 26.3 driver the title event immediately precedes
        # the openWorld call in the same client step.
        start=next((e['epoch_ms']for e in events if e['event']=='title'),None)
        join=(ctrl-start)/1000 if start else None
        before=ctrl/1000-cfg['epoch']
        caps=[e for e in events if e['event']=='capture']
        offset=0.0
    else:
        root=s.lab/'results'/name
        engine='horizon'
        with (root/'events.jsonl').open()as f:
            events=[e for e in map(json.loads,f) if e.get('index',0)==0]
        arrival=next(e.get('clock_start',e['t'])for e in events if e['kind']=='arrival')
        offset=min(e['t']-e['lod']['trace'][0]/1e6 for e in events if e['kind']=='status' and e['lod'].get('trace'))-arrival
        caps=[e for e in events if e['kind']=='capture']
        before=arrival
        summary=json.loads((root/'summary.json').read_text())
        join=summary.get('join_seconds')
        del events
    main=stream(root/'depth.hzsp')
    other=stream(root/'secondary.hzsp') if engine in ('dh','voxy') else {}
    if not main or not other.keys()<=main.keys():raise ValueError('invalid primary or secondary index')
    checks=[]
    if check:
        for cap in caps:checks.extend(verify_capture(root,cap,engine,[main,other] if other else [main],offset))
        if not checks:raise ValueError('no capture checks')
    view={}
    masks={k:(ref>=a)&(ref<=b)for k,a,b in [('near',4,10),('far',15,30),('inner',15,20),('mid',20,25),('outer',25,30)]}
    rows=[]
    ignored=bad=0
    for i,(time,eye,m,d)in sorted(main.items()):
        sec=time/1e6+offset
        if sec<0:
            ignored+=1
            continue
        if not np.allclose(eye,(560.,281.62,860.),atol=.01,rtol=0):
            bad+=1
            continue
        a=radius(m,d,view)
        if i in other:
            t,pos,mat,extra=other[i]
            if time!=t or not np.array_equal(eye,pos):raise ValueError('different times or eyes')
            r=radius(mat,voxy_readback(extra) if engine=='voxy' else extra,view)
            if engine=='voxy':a=np.where((d>0)&(d<=1.21e-7),r,a)
            if engine=='dh':a=np.where(np.isfinite(a),a,r)
        elif engine=='voxy':
            a=np.where((d>0)&(d<=1.21e-7),np.inf,a)
        if rows and sec<=rows[-1]['sec']:raise ValueError('non-monotonic or rounded time')
        row={'seq':i,'sec':round(sec,7)}
        for zone,mask in masks.items():
            diff=np.abs(a[mask]-ref[mask])*16
            if not len(diff):raise ValueError('empty reference')
            for k,ok in [('present',np.isfinite(diff)),('32',diff<=32),('16',diff<=16),('8',diff<=8),('2',diff<=2),('025',diff<=.25)]:
                row[zone+'_'+k]=round(float(np.mean(ok)),7)
        rows.append(row)
    if not rows:raise ValueError(f'{name}: no matching frames. Pre-control {ignored}, wrong pose {bad}, recorded {len(main)}')
    if not check and len(main)==5120 and rows[-1]['sec']<20:
        raise ValueError(f'{name}: recorder exhausted at {rows[-1]["sec"]}s')
    keys=list(rows[0])[2:]
    sustained={k:held(rows,k) for k in keys}
    gaps=np.diff([r['sec'] for r in rows])
    stats=dict(name=name,engine=engine,checks=checks,frames=len(rows),pre_control=ignored,wrong_pose=bad,delay_launch=before,
               delay_join=join,source_coverage=[rows[0]['sec'],rows[-1]['sec']],secondary=len(other),
               offset=offset,dropped=max(main)-min(main)+1-len(main),masks={k:int(v.sum())for k,v in masks.items()},
               gaps_gt_100ms=int(np.count_nonzero(gaps>.1)),max_gap=float(gaps.max(initial=0)),
               sustained=sustained,from_join={k:(round(t+join,6)if t is not None and join is not None else None)
                                              for k,t in sustained.items()},last=rows[-1])
    (root/'probe-score.json').write_text(json.dumps(dict(stats=stats,rows=rows),indent=1))
    print(name,len(rows),stats['source_coverage'],'pre',ignored,'pose',bad,'gaps',stats['gaps_gt_100ms'],'lost',stats['dropped'],
          'first holds',{k:sustained[k] for k in ('near_2','far_present','far_32','far_16','far_8','far_2')},
          'end',[rows[-1][k]for k in ('far_present','far_16','far_2')],flush=True)
    if checks:
        print('full matches',[(c['file'],c['sample'],c['differ'],c['dt'],c['nonzero'])for c in checks])
        if any(c['differ'] for c in checks):raise ValueError('disagrees with full capture')
    return stats

def main():
    p=argparse.ArgumentParser()
    p.add_argument('runs',nargs='+')
    p.add_argument('--check',action='store_true')
    a=p.parse_args()
    ref=s.peer_depth(s.lab/'peer-runs/ref32-multi',0,'settled-0.png')[8::16,8::16].copy()
    for n in a.runs:score(n,ref,a.check)

if __name__=='__main__':main()
