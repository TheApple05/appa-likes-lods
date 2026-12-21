"""Extract a read-only stream from the legacy saved summary regions for a byte-for-byte replay."""
from pathlib import Path
import argparse
import struct
import zlib

def parse(data):
    if data[:3] != b'\x0a\x00\x00':
        raise ValueError("unnamed compound required")
    off=3
    root={}
    while data[off]:
        tag,n=struct.unpack_from('>BH',data,off)
        off+=3
        key=data[off:off+n].decode()
        off+=n
        if tag==7:
            length=struct.unpack_from('>I',data,off)[0]
            off+=4
            if length>8<<20: raise ValueError('payload too large')
        else: length={1:1,3:4,4:8}[tag]
        root[key]=data[off:off+length]
        off+=length
    if off+1!=len(data) or root.get('HorizonFarSummary')!=b'\x00\x00\x00\x02':
        raise ValueError('expected a version 2 Horizon summary')
    if 'HorizonFarNone' in root:
        return root['States'][::-1]+b'\x00'
    return root['States'][::-1]+b'\x01'+root['Columns']

def records(src):
    for f in sorted(src.glob('r.*.*.mca')):
        _,rx,rz,_=f.name.split('.')
        blob=f.read_bytes()
        stamps=struct.unpack_from('>1024I',blob,4096)
        for i,entry in enumerate(struct.unpack_from('>1024I',blob)):
            if entry==0: continue
            offset=(entry>>8)*4096
            size,kind=struct.unpack_from('>IB',blob,offset)
            if kind!=2 or size>1<<20 or size<=1 or size+offset+4>len(blob):
                raise ValueError((f,i))
            raw=zlib.decompressobj()
            uncompressed=raw.decompress(blob[offset+5:offset+4+size],8<<20)
            if not raw.eof or raw.unused_data: raise ValueError((f,i))
            yield int(rx)*32+i%32,int(rz)*32+i//32,stamps[i],parse(uncompressed)

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('src',type=Path)
    p.add_argument('out',type=Path)
    args=p.parse_args()
    count=none=raw=0
    with args.out.open('xb') as out:
        for x,z,revision,body in records(args.src):
            out.write(struct.pack('<iiII',x,z,revision,len(body)))
            out.write(body)
            count+=1
            none+=body[8]==0
            raw+=len(body)
    print('legacy_bytes',sum(f.stat().st_size for f in args.src.glob('r.*.*.mca')),
          'records',count,'proto',none,'raw_bytes',raw)
