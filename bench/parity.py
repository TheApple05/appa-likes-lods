"""Compute paired deltas for the same camera in two native Horizon runs."""
import argparse,csv, json
import image_scores as images
import numpy as np
from pathlib import Path
p=argparse.ArgumentParser()
p.add_argument('first')
p.add_argument('second')
p.add_argument('--count',type=int,default=1)
p.add_argument('--poses',default='summit')
p.add_argument('--capture',default='settled')
a=p.parse_args()
root=images.lab/'results'
images.cases=Path(__file__).with_name(a.poses+'.json')
data=[json.loads((root/run/'summary.json').read_text()) for run in [a.first,a.second]]
for k in ('near','far','width','height','detail'):
    assert data[0]['args'][k]==data[1]['args'][k],k
rows=[]
for i in range(a.count):
    paths=[]
    for n in [a.first,a.second]:
        f=root/n/(a.capture+'-'+str(i)+'.png')
        if not f.is_file() and a.capture=='settled':
            f=root/n/('timeout-'+str(i)+'.png')
        paths.append(f)
    d1,d2=(images.horizon_depth(f,i)*16 for f in paths)
    c1,c2=(images.color(f) for f in paths)
    err=np.abs(c1-c2)
    first,second=np.isfinite(d1),np.isfinite(d2)
    for lo,hi in [(0,12),(12,15),(15,30),(30,64),(64,160),(160,65536)]:
        radius=np.minimum(d1,d2)
        mask=(radius>=16*lo)&(radius<16*hi)
        if not mask.any():continue
        du=mask&first&second
        de=np.abs(d1[du]-d2[du])
        rgb=err[mask]
        record=dict(scene=i,lo=lo,hi=hi,pixels=int(mask.sum()),
          first_only=int((mask&~second).sum()),second_only=int((mask&~first).sum()),
          depth_change_over_cm=int((de>.01).sum()),over_quarter=int((de>.25).sum()),
          over_block=int((de>1).sum()),rgb_mae=float(rgb.mean()),
          rgb_changed=int((rgb.max(axis=1)>0).sum()),over_12=int((rgb.max(axis=1)>12).sum()),
          timeout=any('timeout' in f.name for f in paths))
        rows.append(record)
        print(i,f'{lo}-{hi}',record['pixels'],'lost/gained',record['first_only'],record['second_only'],
              'over .01/1 block',record['depth_change_over_cm'],record['over_block'],
               'MAE',round(record['rgb_mae'],5),'changed',record['rgb_changed'],'>12',record['over_12'])
out=root/f'parity-{a.first}-{a.second}.csv'
assert rows
with out.open('w',newline='') as f:
    w=csv.DictWriter(f,fieldnames=rows[0].keys());w.writeheader();w.writerows(rows)
