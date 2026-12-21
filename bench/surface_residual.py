"""Break down errors by the reference surface normal, using world positions obtained from native depth.
The optional second depth number explains a shader offset in settled views. All ranked results stay raw.
"""
import argparse,csv,json,sys
import numpy as np
import image_scores as s

def kinds(ref,i,d):
    cam=s.projection(ref,i,f'settled-{i}.png')
    proj=np.array(cam['viewProjection'],dtype=np.float64).reshape(4,4).T
    inv=np.linalg.inv(proj)
    yy,xx=np.where((d>=15)&(d<=30))
    u=2*(xx+.5)/2560-1
    v=1-2*(yy+.5)/1440
    ray=np.array([inv[n,0]*u+inv[n,1]*v+inv[n,3] for n in range(3)])
    ray*=d[yy,xx]*16/np.hypot(ray[0],ray[2])
    x,y,z=ray+np.array([cam[k] for k in 'xyz'])[:,None]
    top=np.abs(y-np.round(y))<.001
    middle=(np.abs(y*8-np.round(y*8))<.008)&~top
    wall=(np.abs(x-np.round(x))<.001)|(np.abs(z-np.round(z))<.001)
    return (yy,xx),{'horizontal':top&~wall,'fractional':middle&~wall,'wall':wall&~top&~middle,
                    'other':~(top|middle|wall),'all':np.ones_like(top)}

def measure(args,i):
    ref=s.lab/'peer-runs'/args.ref
    a,d=s.ground(ref,i)
    idx,groups=kinds(ref,i,d)
    if not len(idx[0]):return
    r,g,b=a[idx].T
    groups.update(bright=(r>164)&(b>174)&(g>166),green=(g>r*1.1)&(g>b*1.1),
                  blue=(b>g*1.2)&(b>r*1.2))
    y=s.luminance(a)
    for name in args.names:
        f=next(s.source(name,i))
        m=s.color(f)
        measured=s.luminance(m)
        delta=measured[idx]-y[idx]
        structural=s.ssim(y,measured)[idx]
        adjusted=None
        if (s.lab/'results'/name).exists() and f.with_suffix('.png.depth.z').exists():
            actual=s.horizon_depth(f,i)[idx]
            raw=(actual-d[idx])*16
            adjusted=(actual*.998-d[idx])*16
        for k,mask in groups.items():
            if not mask.any(): continue
            row=dict(index=i,run=name,kind=k,n=int(mask.sum()),signed=delta[mask].mean(),
                     mae=np.abs(delta[mask]).mean(),ssim=structural[mask].mean(),
                     p50_raw='',p50_corrected='',precise='',beyond_block='')
            if adjusted is not None:
                e=np.abs(adjusted[mask])
                row.update(p50_raw=np.median(raw[mask]),p50_corrected=np.median(e),
                           precise=np.mean(e<.01),beyond_block=np.mean(e>1))
            yield row

def main():
    p=argparse.ArgumentParser()
    p.add_argument('out')
    p.add_argument('names',nargs='+')
    p.add_argument('--ref',default='ref32-multi')
    p.add_argument('--indices',default='0,1,2,3,4')
    p.add_argument('--scenes',type=s.Path,default=s.cases)
    a=p.parse_args()
    s.cases=a.scenes
    rows=[]
    for i in map(int,a.indices.split(',')):
        rows.extend(measure(a,i))
    with (s.lab/'results'/(a.out+'.csv')).open('w',newline='') as f:
        w=csv.DictWriter(f,fieldnames=rows[0].keys())
        w.writeheader()
        w.writerows(rows)
    print('capture, class, count, bias, mae, structural, raw-depth-bias, corrected-median, exact-corrected, large-delta')
    for name in a.names:
        for cat in ['all','horizontal','fractional','wall','other','bright','green','blue']:
            sel=[row for row in rows if row['run']==name and row['kind']==cat]
            count=sum(b['n'] for b in sel)
            if count<1:continue
            print(name,cat,count,*[round(sum(b[key]*b['n'] for b in sel)/count,4)
                for key in ('signed','mae','ssim','p50_raw','p50_corrected','precise','beyond_block') if sel[0][key]!=''])
if __name__=='__main__':main()
