"""Replay a captured view through the game's exact grid store with alternate bucket spans."""
import sys,os,subprocess,json,struct,shutil
from pathlib import Path
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
bench=Path(__file__).parent
name=sys.argv[1]
work=lab/'buckets'/name
work.mkdir(parents=True)
src=Path.cwd()/'crates/horizon-client-render/src'
h=(bench/'cache_test.py').read_text()
code=h[:h.index('if bench:\n    summary')]+h[h.index('test.write_text(pre)'):]
code=code.replace('bench=len(sys.argv)>1','bench=False').replace("test=lab/((os.environ.get('APPA_EXE','cache_probe')+'.rs') if bench else 'cache_test.rs')","test=work/'bucket.rs'")
code=code.replace("    if bench and name=='cache'", """    if name=='bake':
        target=work/'bake.rs'
        text=file.read_text()
        if 'i64::from(GRID_BUCKET)' in text:
            text=text.replace('i64::from(GRID_BUCKET)','i64::from(crate::SPAN.load(std::sync::atomic::Ordering::Relaxed))')
        else:
            assert 'i64::from(width)' in text
            text=text.replace('i64::from(width)','i64::from(crate::SPAN.load(std::sync::atomic::Ordering::Relaxed))')
        if os.getenv('APPA_NO_COLD'):
            text=text.replace('ColdIndex::new(reset_needed)','ColdIndex::new(false)')
        for needle,slot in [('fn open(path: &Path, create: bool) -> std::io::Result<Self> {',0),('let mut reader = BufReader::new(&mut file);',1)]:
            assert needle in text
            text=text.replace(needle,needle+' crate::COUNTS['+str(slot)+'].fetch_add(1, std::sync::atomic::Ordering::Relaxed);')
        target.write_text(text)
        file=target
    if bench and name=='cache'""")
code=code.replace('test.write_text(pre)',"test.write_text(pre+(bench_dir/'bucket_runs.rs').read_text())")
code=code.replace('if bench:\n    args.remove','if True:\n    args.remove')
code=code[:code.index('subprocess.run([test.with_suffix(')]
exec(code,dict(sys=sys,work=work,bench_dir=bench))
def inputset(n):
    output=work/(n+'.bin')
    folder=lab/'results'/n
    files=next((folder/'game').glob('**/horizon_lod'))
    blobs={}
    for path in files.glob('*.bin'):
        f=path.read_bytes()
        while f:
            size,=struct.unpack_from('<I',f)
            assert 15<=size<=len(f)-4
            a,x,z,stride,side=struct.unpack_from('<BiiiH',f,4)
            assert a==0 and side==16
            blobs[(x//(16*stride),z//(16*stride),stride.bit_length()-1)]=f[:4+size]
            f=f[4+size:]
    with output.open('wb')as fp, (folder/'events.jsonl').open()as stream:
        for line in stream:
            event=json.loads(line)
            if event['kind']!='status' or not event['lod'].get('trace'):continue
            for t,tag,x,z,l,v in event['lod']['trace'][2]:
                if tag=='generate' and (x,z,l) in blobs:
                    fp.write(blobs.pop((x,z,l)))
        print('untraced',len(blobs),flush=True)
        for blob in blobs.values(): fp.write(blob)
    return output
p=inputset(sys.argv[2] if len(sys.argv)>2 else 'current264-fresh')
subprocess.run([str(work/'bucket.exe'),str(p),str(work),*sys.argv[3:]],check=True)
