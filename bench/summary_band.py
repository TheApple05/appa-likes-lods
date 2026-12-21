"""Separate old field layout from the lossless eight-block band experiment on saved summaries."""
from height_trial import *
def summaries(path):
    with path.open('rb')as f:
        while header:=f.read(16):
            x,z,t,n=struct.unpack('<iiII',header)
            assert n<=8<<20
            yield x,z,t,f.read(n)
def formats(body):
    if body[8]==0:return
    assert body[8]==1
    s=iter(varint(body[9:]))
    n=next(s)
    palette=[(next(s),next(s),next(s)) for _ in range(n)]
    header=bytearray(body[:8]);header.append(2)
    for x in (n,*[v for a in palette for v in a]):put(header,x)
    lengths,gaps,heights,ids=map(bytearray,[(),(),(),()])
    bands=bytearray(48*85)
    idx=bytearray()
    indexed=bytearray()
    shades=bytearray()
    tag=bytearray()
    table={}
    invalid=False
    high=0
    for c in range(85):
        count=next(s);put(lengths,count)
        y=0;floor=-64
        for _ in range(count):
            g,h,m=next(s),next(s),next(s)
            put(gaps,g);put(heights,h);put(ids,m)
            y+=-(g+1)//2 if g&1 else g//2
            if y<floor or y+h>320 or h<1:invalid=True
            if invalid:continue
            if y>floor:
                at=y+63
                bands[(at//8)*85+c]|=1<<(at%8)
                idx.append(0);indexed.append(0)
            y+=h
            at=y+63
            bands[(at//8)*85+c]|=1<<(at%8)
            floor=y;high=max(high,y+64)
            put(idx,m+1)
            state,biome,light=palette[m]
            if light&0x0f0f:invalid=True
            slot=table.setdefault((state,biome),len(table)+1)
            put(indexed,slot);shades.append((light>>8)|(light&255)>>4)
    assert next(s,None)is None
    hh=header.copy()
    for section in lengths,gaps,heights:put(hh,len(section))
    yield 'baseline',hh+lengths+gaps+heights+ids
    if invalid or not high:return
    bands=bands[:((high+7)//8)*85]
    base=header.copy()
    put(base,len(bands))
    yield 'mixed',base+bands+idx
    if len(table)<=255:
        base=bytearray(body[:8]);base.append(3)
        put(base,len(table))
        for item in table:
            put(base,item[0]);put(base,item[1])
        put(base,len(bands))
        put(base,len(indexed))
        yield 'split',base+bands+indexed+shades
        if len(table)<=127:
            yield 'split-common',base+bytes(85)+bands+indexed+shades
if __name__=='__main__':
    sizes=collections.defaultdict(list)
    for j,(_,_,_,body)in enumerate(summaries(lab/'saved32.rawdata')):
        if j%int(sys.argv[1]):continue
        for name,data in formats(body):
            size=len(compress(data,6,wbits=-15))
            if name=='baseline':base=size
            sizes[name].append((size,base))
    for name,records in sizes.items():
        print(name,len(records),sum(v for v,b in records),sum(b for v,b in records),round(sum(v for v,b in records)/sum(b for v,b in records),5))
