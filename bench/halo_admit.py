"""Actual geometry, selected batch windows and generation order. No time or structure claims."""
import sys,os,struct,statistics,collections
from pathlib import Path
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
def variants(seq,focus):
    # At launch the builder can see already-running neighbours as well as queued ones.
    lanes=[]
    for i in range(0,len(seq),5):
        group=seq[i:i+5]
        dirs=focus[i//5]
        assert [j[0][:2]for j in group]==dirs[:len(group)]
        lane=[]
        for batch in group:
            a,b=batch[0][:2]
            neighbours=[(a+dx*8,b+dz*8)for dx in (-1,0,1)for dz in (-1,0,1)if dx or dz]
            dist={k:dirs.index(k)+1 if k in dirs else 9999 for k in neighbours}
            trace=[]
            for ax,bz,x,z in batch:
                assert ax==a and bz==b
                dx=-8 if x<a+2 else 8 if x>=a+6 else 0
                dz=-8 if z<b+2 else 8 if z>=b+6 else 0
                if dx==dz==0:continue
                ordered=min([dist[a+xx,b+zz]for xx,zz in ((dx,0),(0,dz),(dx,dz)) if xx or zz])
                trace.append(((x,z),ordered))
            lane.append(trace)
        lanes.extend(v for sub in zip(*lane)for v in sub)
    return lanes
def cache(order,size,limit):
    pool=collections.deque()
    known=set()
    hits=writes=0
    for key,order in order:
        if key in known:
            hits+=1
        elif order<=limit:
            if len(known)==size:known.remove(pool.popleft())
            pool.append(key)
            known.add(key)
            writes+=1
    return hits,writes
def main():
    original=lab/'results'/sys.argv[1]
    identities=lab/'results'/sys.argv[2]
    inputs=[]
    for f in sorted(original.glob('*.path')):
        w=[]
        for line in (identities/(f.stem+'.pending')).read_text().splitlines():
            values=iter(map(int,line.split()))
            w.append(list(zip(values,values)))
        v=list(struct.iter_unpack('<4i',f.read_bytes()))
        inputs.append(variants([v[i:i+144]for i in range(0,len(v),144)],w))
    assert len(inputs)==11
    print('cameras',len(inputs),'shared requests',sum(map(len,inputs)),'upper hits',sum(len(a)-len({k for k,_ in a})for a in inputs))
    for cap in (128,192,256,384,512):
        for take in (9999,5,6,8,10,12,16,32,999):
            hits,writes=zip(*(cache(order,cap,take)for order in inputs))
            if take==9999:baseline=hits
            print(cap,take,sum(hits),sum(writes),'min delta',min(h-b for h,b in zip(hits,baseline)),flush=True)
if __name__=='__main__':main()
