"""Identify which visible surfaces and occluders account for mismatched distances.
Attribution uses the full-detail hit position. Reported errors always use uncorrected distances.
"""
from pathlib import Path
import argparse,csv,json,struct
import numpy as np
import image_scores as s

def read_volume(path):
    index={}
    with path.open("rb") as f:
        assert f.read(4)==b'HVR1'
        while header:=f.read(12):
            cx,cz,n=struct.unpack("<iiI",header)
            data=np.frombuffer(f.read(4*n),dtype="<u4")
            index[cx,cz]=data
    return index

def classify(volume,origin,unit,r):
    x,y,z=np.floor(origin[:,None]+unit*(r+.002)).astype(np.int32)
    labels=np.full(r.size,7,dtype=np.uint8)
    key=(x>>4)*65536+(z>>4)+32768
    order=np.argsort(key,kind="stable")
    codes,idx=np.unique(key[order],return_index=True)
    ends=np.append(idx[1:],order.size)
    for c,a,b in zip(codes,idx,ends):
        chunk=volume.get((c//65536,c%65536-32768))
        if chunk is None: continue
        pix=order[a:b]
        h=y[pix]+64
        good=(h>=0)&(h<384)
        pos=((z[pix]&15)*16+(x[pix]&15))*384+h
        hit=np.searchsorted(chunk&0xffffff,pos[good],side="right")
        labels[pix[good]]=chunk[hit]>>24
    return np.minimum(labels,8)

def run(volume,ref,i,names,models):
    img,d=s.ground(ref,i)
    f=f"settled-{i}.png"
    cam=s.projection(ref,i,f)
    inv=np.linalg.inv(np.array(cam['viewProjection']).reshape(4,4).T)
    eye=np.array([cam[k] for k in 'xyz'])
    ys,xs=np.where((d>=15)&(d<=30))
    u=2*(xs+.5)/2560-1
    v=1-2*(ys+.5)/1440
    ray=np.stack([inv[k,0]*u+inv[k,1]*v+inv[k,3] for k in range(3)])
    ray/=np.hypot(ray[0],ray[2])
    radius=d[ys,xs]*16
    label=classify(volume,eye,ray,radius)
    depths=[]
    errors=[]
    for name in names:
        path=next(s.source(name,i))
        obs=s.horizon_depth(path,i) if path.parent.name!='screenshots' else s.peer_depth(path.parent.parent,i,path.name)
        depths.append(obs[ys,xs]*16-radius)
        errors.append(np.abs(s.color(path)[ys,xs]-img[ys,xs]).mean(axis=1))
    if models is not None:
        pix=label==5
        xyz=np.floor(eye[:,None]+ray[:,pix]*(radius[pix]+.002)).astype(int)
        unique,inverse=np.unique(xyz.T,axis=0,return_inverse=True)
        inverse=inverse.ravel()
        wrong0,wrong1=(np.abs(d[pix])>2 for d in depths)
        vals=[np.bincount(inverse,weights=m) for m in (np.ones(inverse.size),wrong0,wrong1,wrong0&~wrong1,wrong1&~wrong0,errors[0][pix],errors[1][pix])]
        for (x,y,z),row in zip(unique,zip(*vals)):
            models.setdefault((x>>4,z>>4),[]).append((i,x,y,z,row))
    for j,delta in enumerate(depths):
        err=np.abs(delta)
        other=np.abs(depths[1-j])
        for k,kind in enumerate(["air","solid","leaves","water","lava","model","full","unseen","snow","all"]):
            select=label==k if kind!="all" else np.ones_like(label,dtype=bool)
            if not np.any(select):continue
            miss=select&(err>2)
            yield dict(index=i,run=names[j],kind=kind,pixels=select.sum(),mae_sum=np.sum(errors[j][select],dtype=np.float64),
                       close_25=(select&(err<=.25)).sum(),wrong=miss.sum(),too_near=(miss&(delta<0)).sum(),
                       too_far=(miss&(delta>0)&np.isfinite(delta)).sum(),empty=(select&~np.isfinite(delta)).sum(),
                       only=(miss&(other<=2)).sum(),correct_other=(select&(err<=2)&(other>2)).sum(),
                       large_rgb=(select&(errors[j]>35)).sum())

def classify_models(out,models):
    import map_cases as mc
    from collections import defaultdict
    world=s.lab/'peer-runs/reference1/saves/PerfBench'
    rows=defaultdict(lambda:np.zeros(7))
    for cx,cz,chunk in mc.chunks(Path(mc.wc.region_folder(world,'overworld')),models):
        layers={sec['Y']:sec['block_states'] for sec in chunk['sections'] if 'block_states' in sec}
        for i,x,y,z,row in models[cx,cz]:
            section=layers[y>>4]
            p=section['palette']
            n=0
            if len(p)>1:
                bits=max(4,(len(p)-1).bit_length())
                word,shift=divmod(int(((y&15)*16+(z&15))*16+(x&15)),64//bits)
                n=(int(section['data'][word])>>(bits*shift))&((1<<bits)-1)
            name,attrs=mc.wc.entry(p[n])
            half=dict(attrs).get('half','')
            rows[i,name,half]+=np.array(row)
    assert int(sum(v[0] for v in rows.values()))==int(sum(r[4][0] for chunk in models.values() for r in chunk))
    with out.open('x',newline='') as f:
        writer=csv.writer(f)
        writer.writerow(['index','block','half','pixels','wrong_a','wrong_b','wrong_a_only','wrong_b_only','err_a','err_b'])
        for key,row in sorted(rows.items()):writer.writerow([*key,*row])
    kinds=defaultdict(lambda:np.zeros(7))
    for (_,name,half),row in rows.items(): kinds[name,half]+=row
    for key,row in sorted(kinds.items(),key=lambda it:-it[1][3])[:15]:print(*key,*(int(v) for v in row[:5]),*(round(v/row[0],2) for v in row[5:]))

def main():
    p=argparse.ArgumentParser()
    p.add_argument('out')
    p.add_argument('names',nargs=2)
    p.add_argument('--ref',default='ref32-multi')
    p.add_argument('--scenes',type=Path,default=s.cases)
    p.add_argument('--models',action='store_true')
    a=p.parse_args()
    s.cases=a.scenes
    volume=read_volume(s.lab/'fixtures/java-volume.hvr')
    rows=[]
    models={} if a.models else None
    for i in range(len(json.loads(s.cases.read_bytes()))):
        rows.extend(run(volume,s.lab/'peer-runs'/a.ref,i,a.names,models))
    with (s.lab/'results'/(a.out+'.csv')).open('x',newline='') as f:
        out=csv.DictWriter(f,fieldnames=rows[0].keys())
        out.writeheader()
        out.writerows(rows)
    for name in a.names:
        for kind in dict.fromkeys(r['kind'] for r in rows):
            data=[r for r in rows if r['kind']==kind and r['run']==name]
            n=sum(r['pixels'] for r in data)
            if n<256: continue
            print(name,kind,n,*[sum(r[k] for r in data) for k in ['wrong','too_near','too_far','empty','only','correct_other','large_rgb']],round(sum(r['mae_sum'] for r in data)/n,2))
    if models is not None:classify_models(s.lab/'results'/(a.out+'-models.csv'),models)

if __name__=='__main__':
    main()
