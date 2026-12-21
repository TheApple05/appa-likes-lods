"""Count foreground pixel footprints by chunk using full terrain in all fixed cameras."""
import json,math,struct,zlib
import numpy as np
import image_scores as views
from pathlib import Path
out=views.lab/'results'/'projected-counts.txt'
with out.open('w') as dst:
    for name,run in [('summit','ref32-multi'),('holdout','hold-ref32')]:
        views.cases=Path(__file__).with_name(name+'.json')
        ref=views.lab/'peer-runs'/run
        for i,scene in enumerate(json.loads(views.cases.read_text())):
            f=f'settled-{i}.png'
            cam=views.projection(ref,i,f)
            inv=np.linalg.inv(np.array(cam['viewProjection']).reshape(4,4).T)
            base=np.frombuffer(zlib.decompress((ref/'screenshots'/(f+'.depth.z')).read_bytes()),'<f4').reshape(1440,2560)
            radius=views.peer_depth(ref,i,f)
            xx,_,zz=scene['from']
            tx,_,tz=scene['to']
            yaw=scene.get('yaw',math.degrees(math.atan2(xx-tx,tz-zz)))
            y,x=np.where((radius>=15)&(radius<=30))
            v=inv@np.stack((2*(x+.5)/2560-1,1-2*(y+.5)/1440,base[y,x],np.ones(len(x))))
            cx=np.floor((v[0]/v[3]+cam['x'])/16).astype(int)
            cz=np.floor((v[2]/v[3]+cam['z'])/16).astype(int)
            ux,counts=np.unique((cx+2048)*4096+(cz+2048),return_counts=True)
            assert sum(counts)==len(x)
            print(scene['name'],xx,zz,yaw,len(ux),len(x),flush=True)
            print(scene['name'],xx,zz,yaw,len(ux),file=dst)
            for k,n in zip(ux,counts):
                print(k//4096-2048,k%4096-2048,n,file=dst)
