"""Screen reversible transition masks across the 16 by 16 footprint before native timing."""
from height_trial import *
def modes(raw):
    (p,h,v,i,l,s),n,a,b,mat,hole,gaps=parse(raw)
    cols=np.repeat(np.arange(256),n)
    end=b+63
    assert end.min()>=0 and end.max()<384
    yield 'base',raw
    if mat.max()>=127:return
    cuts=np.zeros((256,384),dtype='u1')
    cuts[cols,end]=1
    pick=np.flatnonzero(hole)
    cuts[cols[pick],a[pick]+63]=1
    assert cuts.sum()==len(end)+len(pick)
    i2=np.zeros(len(end)+len(pick),dtype='u1')
    pos=np.cumsum(hole)+np.arange(len(end))
    i2[pos]=mat+1
    cb=np.packbits(cuts.T,axis=1,bitorder='little')
    vc=np.packbits(cuts,axis=1,bitorder='little')
    for name,mask in [('h',cb),('v',vc),('vt',vc.T),('vh',vc.T.reshape(48,16,16).transpose(1,0,2)),('hv',cb.T)]:
        yield name,p+h+mask.tobytes()+i2.tobytes()+l+s
    for n0 in (1,2,4,8,16,32):
        block=cb.reshape(-1,n0)
        active=block.any(axis=1)
        dense=np.packbits(active,bitorder='little').tobytes()+block[active].tobytes()
        yield f'live{n0}',p+h+dense+i2.tobytes()+l+s
        vblock=vc.T.reshape(-1,n0)
        active=vblock.any(axis=1)
        dense=np.packbits(active,bitorder='little').tobytes()+vblock[active].tobytes()
        yield f'vlive{n0}',p+h+dense+i2.tobytes()+l+s
    for n0 in (4,8,16,32,64,128):
        block=cb.reshape(384//n0,n0,32)
        yield f'band{n0}',p+h+block.transpose(0,2,1).tobytes()+i2.tobytes()+l+s
        area=vc.T.reshape(48,256//n0,n0)
        yield f'w{n0}',p+h+area.transpose(1,0,2).tobytes()+i2.tobytes()+l+s
    # If a material index consumes only 7 bits, flag a leading air step in it.
    tagged=mat.astype('u1')|(hole.astype('u1')<<7)
    for matname,material in [('bare',mat.astype('u1').tobytes()+np.packbits(hole).tobytes()),('flag',tagged.tobytes()),('air',i2.tobytes())]:
        for hname,head in [('combined',h),('split',h[0::2]+h[1::2]),('dropped',h[1::2])]:
            # Omit the lengths only when they can be read from set bits.
            if hname=='dropped' and matname!='air':continue
            yield matname+hname,p+head+cb.tobytes()+material+l+s
    # Run headers in Y-major order. Compare separately for indices and light.
    block=np.zeros_like(cuts,dtype='u1')
    block[cols,end]=mat.astype('u1')+1
    lum=np.zeros_like(block)
    lum[cols,end]=np.frombuffer(l,dtype='u1')
    ix=block.T[cuts.T!=0].tobytes()
    iy=lum.T[block.T!=0].tobytes()
    yield 'y-state',p+h[1::2]+cb.tobytes()+ix+l+s
    yield 'y-both',p+h[1::2]+cb.tobytes()+ix+iy+s
    yield 'y-light',p+h[1::2]+cb.tobytes()+i2.tobytes()+iy+s
    yield 'rev',p+h+cb[::-1].tobytes()+i2.tobytes()+l+s
    yield 'transposed',p+h+cb.reshape(384,16,2).transpose(1,0,2).tobytes()+i2.tobytes()+l+s
    # Control for shortening the same logical mask at the last occupied Y.
    length=int(end.max())+1
    yield 'short',p+h+cb[:length].tobytes()+i2.tobytes()+l+s
    yield 'short-vt',p+h+vc.T[:(length+7)//8].tobytes()+i2.tobytes()+l+s
    for k in (1,2,3,4,6,8,12,16):
        nbytes=(length+7)//8
        upto=(nbytes+k-1)//k*k
        tiled=vc[:,:upto].reshape(256,upto//k,k).transpose(1,0,2).tobytes()
        yield f'vt-drop{k}',p+h[1::2]+tiled+i2.tobytes()+l+s
    yield 'short-dropped',p+h[1::2]+cb[:length].tobytes()+i2.tobytes()+l+s
    yield 'short-dropped-rev',p+h[1::2]+cb[:length][::-1].tobytes()+i2.tobytes()+l+s
    # A synthetic air step may be omitted from the palette lane by
    # predicting that every transition contributes one solid run.
    ax=mat.astype('u1')|(hole.astype('u1')<<7)
    for name,tile in [('horizontal',cb[:length]),('vertical',vc.T[:(length+7)//8])]:
        yield f'air-dropped-{name}',p+h[1::2]+tile.tobytes()+ax.tobytes()+l+s
        yield f'split-{name}',p+h[1::2]+tile.tobytes()+mat.astype('u1').tobytes()+np.packbits(hole).tobytes()+l+s
    # Group vertical bytes by their lower position in a quart or section.
    for k in (2,4,8,16):
        yield f'quart{k}',p+h+cb.reshape(384//k,k,32).transpose(1,0,2).tobytes()+i2.tobytes()+l+s
if __name__=='__main__':
    sizes=collections.defaultdict(list)
    for idx,raw in enumerate(chunks(lab/'fixtures/records38a.bin')):
        if idx%int(sys.argv[1]):continue
        for name,data in modes(raw):
            size=len(compress(data,6,wbits=-15))
            if name=='base':baseline=size
            sizes[name].append((size,baseline))
    vals=[(sum(a for a,b in data)/sum(b for a,b in data),name,len(data))for name,data in sizes.items()]
    for ratio,name,n in sorted(vals):print(name,n,round(ratio,5))
