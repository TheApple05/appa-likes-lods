"""Run native depth sampling through the production queue and decoder on a GPU."""
from gpu_decode import lab,src,args
import subprocess,sys,os,struct,zlib
from pathlib import Path
tag=sys.argv[1]
test=lab/(tag+'.rs')
code="""mod lod { pub mod trace {
    pub fn enabled()->bool{true}
    pub fn clock_us()->u64{
        static C:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
        let us=C.fetch_add(20_000,std::sync::atomic::Ordering::Relaxed);
        us+if us>=320_000{11_000_000}else{0}
    }
}}
"""
code+=f'#[path=r"{src/"gfx"/"lod_probe.rs"}"] mod lod_probe;\n'
code+=Path(__file__).with_name('gpu_probe.rs').read_text()
test.write_text(code)
exe=test.with_suffix('.exe')
subprocess.run(args+[str(test),'-o',str(exe)],check=True)
for backend in ['vulkan','dx12']:
    path=lab/'tmp'/f'{tag}-{backend}.hzsp'
    assert not path.exists()
    subprocess.run([exe,'--test-threads=1','--nocapture'],check=True,env=dict(os.environ,WGPU_BACKEND=backend,HORIZON_LOD_PROBE=str(path)))
    raw=zlib.decompress(path.read_bytes())
    assert raw[:8]==b'HZSP\x01\x00\x00\x00'
    w,h=struct.unpack_from('<2I',raw,8)
    stride=108+4*w*h
    assert (w,h)==(160,90)
    assert len(raw)==16+32*stride,(len(raw),stride)
    indices=[]
    for i in range(32):
        off=16+i*stride
        idx,x,y,us=struct.unpack_from('<IIIQ',raw,off)
        assert (x,y,us)==(2560,1440,idx*20000+(11000000 if idx>=16 else 0))
        assert struct.unpack_from('<3d',raw,off+20)==(-431.0,82.25,62.)
        assert struct.unpack_from('<16f',raw,off+44)==(float(idx),)*16
        z=struct.unpack_from('<14400f',raw,off+108)
        assert all(f==(idx+1.)/64 for f in z)
        indices.append(idx)
    assert sorted(indices)==list(range(32))
    print(backend,'depth checks',32*w*h,'size',path.stat().st_size,flush=True)
