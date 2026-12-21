"""Count actual generated-detail locations. This is a storage diagnostic, not visible coverage."""
from pathlib import Path
import struct,os,sys,json,math
from collections import Counter
lab=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))

def records(folder):
    for path in sorted(folder.glob('r.*.*.hlod')):
        data=path.read_bytes()
        magic,version,key=struct.unpack_from('<4sIQ',data)
        assert magic==b'HLOD' and version in [1,4],path
        p=16
        while p<len(data):
            if version==1:
                cx,cz,n=struct.unpack_from('<iiI',data,p)
                p+=12
            else:
                cx,cz,rev,n=struct.unpack_from('<iiII',data,p)
                p+=16
            if p+n>len(data):raise ValueError((path,p,n,len(data)))
            yield cx,cz,n
            p+=n

def measure(name):
    work=lab/'results'/name
    base=work/'game/saves/LodBench/dimensions/minecraft/overworld/data'
    detail=list(records(base/'horizon_far_terrain'))
    cells={(x,z):n for x,z,n in detail}
    bins=Counter()
    for x,z in cells:
        dx,dz=x+.5-35,z+.5-53.75
        distance=math.hypot(dx,dz)
        zone=next((r for r in [12,16,32,64,80] if distance<=r),10000)
        bins[(zone,'view' if dx>0 and abs(dz)<1.245*dx else 'rest')]+=1
    report=dict(cells=len(cells),written=len(detail),derived_bytes=sum(cells.values()),
                by_radius={str(r):[bins[r,'view'],bins[r,'rest']] for r in [12,16,32,64,80,10000]})
    print(name,report)
    (work/'decoration.json').write_text(json.dumps(report,indent=2))
if __name__=='__main__':
    for n in sys.argv[1:]:measure(n)
