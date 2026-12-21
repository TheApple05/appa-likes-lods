"""Stream the reversible field groups from a batch of raw current detail records."""
import collections,math,os
from pathlib import Path
from zlib import compress
lab=Path(os.getenv('APPA_LAB',r'D:\AppaLOD'))

def chunks(path):
    with path.open('rb') as f:
        while code:=f.read(4):
            n=int.from_bytes(code,"little")
            assert len(code)==4 and 0<n<=16<<20
            data=f.read(n)
            assert len(data)==n
            yield data

def sections(data):
    i=0
    def read():
        nonlocal i
        v=0
        for j in range(5):
            b=data[i];i+=1
            v|=(b&127)<<(7*j)
            if b<128:return v
        raise ValueError
    assert read()==256
    kind=read()
    if kind==0:return None
    assert kind==2
    n=read()
    for _ in range(n):
        read();read()
    sizes=[read() for _ in range(4)]
    result=[data[:i]]
    for length in sizes:
        result.append(data[i:i+length])
        i+=length
    result.append(data[i:])
    assert sum(len(p) for p in result)==len(data)
    return n,result

if __name__=='__main__':
    size=lambda data:len(compress(data,6,wbits=-15)) if data else 0
    dist=collections.Counter()
    info=[collections.Counter()for _ in range(6)]
    lengths=[[0,0,0,0]for _ in range(6)]
    for idx,raw in enumerate(chunks(lab/'fixtures/records38a.bin')):
        if idx%5:continue
        sample=sections(raw)
        if sample is None:continue
        n,parts=sample
        dist[n]+=1
        for i,p in enumerate(parts):
            counts=collections.Counter(p)
            info[i].update(counts)
            lengths[i][0]+=len(p)
            lengths[i][1]+=size(p)
            lengths[i][2]+=sum(x*math.log2(len(p)/x)for x in counts.values())/8
            lengths[i][3]+=sum(a!=b for a,b in zip(p,p[1:]))
    print('materials',min(dist),max(dist),dist.most_common(4))
    for i,key in enumerate(['palette','header','height','index','light','surface']):
        print(key,*[round(v/sum(dist.values()))for v in lengths[i]],[(k,round(v/info[i].total(),3))for k,v in info[i].most_common(6)])
