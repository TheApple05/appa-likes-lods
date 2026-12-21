"""Compare retention and local scheduling on fixed full-detail leaves."""
from pathlib import Path
from collections import OrderedDict
import os,sys,struct,subprocess,itertools,statistics
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
root=Path.cwd()
work=lab/'results'/sys.argv[1]
def paths():
    src=work/'route.rs'
    exe=src.with_suffix('.exe')
    vanilla=(root/'crates/horizon-world/src/worldgen/decoration_order.rs').read_text().replace('use horizon_core::','use crate::')
    src.write_text('#![allow(dead_code,unused_imports)]\n#[path=r"'+str(root/'crates/horizon-core/src/fast_hash.rs')+'"] mod fast_hash;\nmod decoration_order {\n'+vanilla+'\n}\n'+Path(__file__).with_name('halo_paths.rs').read_text())
    subprocess.run(['rustc','--edition','2024','-C','opt-level=2',str(src),'-o',str(exe)],check=True)
    subprocess.run([exe,work],check=True)
def stream(file,threads):
    values=list(struct.iter_unpack('<4i',file.read_bytes()))
    seq=[values[i:i+144]for i in range(0,len(values),144)]
    for start in range(0,len(seq),threads):
        for group in zip(*seq[start:start+threads]):
            for a,b,x,z in group:
                key=(x,z)
                count=(1+int(x%8 not in range(2,6)))*(1+int(z%8 not in range(2,6)))
                if count==1:continue
                yield key,count,1<<((a//8&1)+(b//8&1)*2)
def test(inp,cap,mode):
    pool=OrderedDict()
    done=OrderedDict()
    hits=0
    for k,num,owner in inp:
        v=pool.get(k)
        if v is not None:
            hits+=1
            if mode=='lru':pool.move_to_end(k)
            if mode=='fifo': continue
            v|=owner
        else:
            if len(pool)==cap:
                if done:pool.pop(done.popitem(last=False)[0])
                else:pool.popitem(last=False)
            v=owner
        pool[k]=v
        if mode in ('spent','clock','remove','retain') and v.bit_count()==num:
            if mode=='remove':del pool[k]
            else:done[k]=True
        elif mode=='clock' and num==4 or mode=='retain' and num==2:
            pool.move_to_end(k)
    return hits

def main():
    if not list(work.glob('*.path')):paths()
    files=sorted(work.glob('*.path'))
    modes=['fifo','lru','spent','remove','clock','retain']
    for threads in (1,5,12):
        samples=[list(stream(file,threads))for file in files]
        bounded=sum(len(inp)-len({p[0]for p in inp})for inp in samples)
        print('workers',threads,'cameras',len(files),'upper reuse',bounded,'requests',sum(len(inp)for inp in samples),flush=True)
        for cap in (128,256,384,512):
            rows=[(mode,sum(test(inp,cap,mode)for inp in samples))for mode in modes]
            print(cap,*rows,flush=True)
if __name__=='__main__':main()
