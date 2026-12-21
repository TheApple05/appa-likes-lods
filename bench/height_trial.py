"""Estimate spatial height encodings. Every mode retains the source's lights, indices and gaps."""
import collections,statistics,math,struct,sys
import numpy as np
from record_lanes import lab,chunks,sections
from zlib import compress

def varint(data):
    n=b=0
    for v in data:
        n|=(v&127)<<b
        if v<128:
            yield n
            n=b=0
        else:b+=7
    assert not b

def put(buf,n):
    assert n>=0
    while n>127:buf.append(n&127|128);n>>=7
    buf.append(n)

def parse(raw):
    pal,header,heights,ids,lights,surface=sections(raw)[1]
    hh=list(varint(header)); count=hh[::2]
    assert len(count)==256 and sum(count)==len(lights)
    h=iter(varint(heights))
    mat=list(varint(ids))
    end,starts=[],[]
    gaps=bytearray()
    skipped=[]
    idx=0
    for n in count:
        y=-64
        for j in range(n):
            amount=next(h);gap=64 if j==0 else 0
            if amount==0:
                g=next(h);amount=next(h)
                gap+=-(g+1)//2 if g&1 else g//2
            y+=gap
            assert gap>=0 and amount>0
            skipped.append(gap!=0)
            if gap:put(gaps,gap)
            starts.append(y);y+=amount;end.append(y)
            idx+=1
    assert next(h,None)==None and idx==len(mat)==len(lights)
    return (pal,header,heights,ids,lights,surface),np.asarray(count),np.asarray(starts),np.asarray(end),np.asarray(mat),np.asarray(skipped),gaps

def stream(raw):
    (p,h,v,i,l,s),n,a,b,mat,hole,gaps=parse(raw)
    c=np.repeat(np.arange(256),n)
    y=b+63
    assert y.min()>=0 and y.max()<384
    cuts=np.zeros((256,384),dtype='u1')
    cuts[c,y]=1
    assert cuts.sum()==len(mat)
    packed=np.packbits(cuts,axis=1,bitorder='little')
    rows=np.packbits(cuts.T,axis=1,bitorder='little')
    flag=np.packbits(hole,bitorder='little').tobytes()
    q=bytes(flag+gaps)
    yield 'base',raw
    for name,data in [('vert',packed),('vert-segments',packed.T),('horiz',rows),('horiz16',rows.reshape(384,16,2).transpose(1,0,2))]:
        yield name,p+h+data.tobytes()+q+i+l+s
    rev=np.argsort(y,kind='stable')
    # Use fixed-width test lanes only with a small palette.
    if mat.max()<127:
        tags=bytes(list(varint(h))[1::2])
        for name,data in [('y-vert',packed),('y-horiz',rows)]:
            yield name,p+tags+data.tobytes()+np.packbits(hole[rev]).tobytes()+gaps+mat[rev].astype('u1').tobytes()+np.frombuffer(l,dtype='u1')[rev].tobytes()+s
    extents=b-a
    if extents.max()<255 and mat.max()<127:
        base=extents.astype('u1')
        for name,key in [('simple',None),('order-state',mat),('order-light',np.frombuffer(l,dtype='u1')),('order-cell',np.arange(len(c))-np.repeat(np.cumsum(n)-n,n))]:
            seq=base if key is None else base[np.argsort(key,kind='stable')]
            yield name,p+h+seq.tobytes()+q+i+l+s
        v2=base|(hole.astype('u1')<<7)
        if base.max()<128:yield 'gap-flag',p+h+v2.tobytes()+gaps+i+l+s
        # A compact contour mask for each group of eight blocks.
        block=packed.reshape(-1)
        for name,seq in [('live',block),('live-ends',packed.T.flatten())]:
            present=seq!=0
            yield name,p+h+np.packbits(present).tobytes()+seq[present].tobytes()+q+i+l+s
        for name,first in [('drop-one',base==1),('over-four',base>4),('zig',base>8)]:
            code=np.packbits(first).tobytes()+base[~first].tobytes()
            if name!='drop-one':code+=base[first].tobytes()
            yield name,p+h+code+q+i+l+s
        # Per-column ends in bytes, including one explicit bit for higher Y.
        if y.max()<256:
            for name,current in [('plain',y),('striped',y[np.argsort(mat,kind='stable')])]:
                yield 'end-'+name,p+h+current.astype('u1').tobytes()+q+i+l+s
        # Subtract all matching end positions in the column directly to the left.
        for name,g in [('left',1),('north',16)]:
            shifted=np.zeros_like(cuts)
            shifted[g:]=cuts[:-g]
            same=cuts&shifted
            tags=np.packbits(same[shifted>0]).tobytes()
            diff=cuts&~same
            extra=np.packbits(diff,axis=1)
            yield 'xor-'+name,p+h+np.bitwise_xor(packed,np.packbits(shifted,axis=1,bitorder='little')).tobytes()+q+i+l+s
            yield 'predict-'+name,p+h+tags+extra.tobytes()+q+i+l+s
    if mat.max()<127:
        # A gap may itself be the terminal of a run, with index 0 standing for air.
        cut2=cuts.copy()
        pick=np.flatnonzero(hole)
        cut2[c[pick],a[pick]+63]=1
        i2=np.zeros(len(y)+len(pick),dtype='u1')
        i2[np.cumsum(hole)+np.arange(len(y))]=mat+1
        for name,data in [('vert-air',np.packbits(cut2,axis=1)),('horiz-air',np.packbits(cut2.T,axis=1))]:
            yield name,p+h+data.tobytes()+i2.tobytes()+l+s
if __name__=='__main__':
    sizes=collections.defaultdict(list)
    for idx,raw in enumerate(chunks(lab/'fixtures/records38a.bin')):
        if idx%int(sys.argv[1]):continue
        for name,data in stream(raw):
            size=len(compress(data,6,wbits=-15))
            if name=='base':baseline=size
            sizes[name].append((size,baseline))
    vals=[(sum(a for a,b in data)/sum(b for a,b in data),name,len(data))for name,data in sizes.items()]
    for ratio,name,n in sorted(vals):print(name,n,round(ratio,5))
