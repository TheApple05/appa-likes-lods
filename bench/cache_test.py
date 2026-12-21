"""Fast focused Rust tests during the full game build. Uses real source modules and prebuilt matching libs."""
from pathlib import Path
import subprocess,os,tomllib,sys
root=Path.cwd()
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
src=root/'crates/horizon-client-render/src'
deps=lab/'target/fast/deps'
bench=len(sys.argv)>1
test=lab/((os.environ.get('APPA_EXE','cache_probe')+'.rs') if bench else 'cache_test.rs')
lod=(src/'lod.rs').read_text()
ch=(src/'chunk.rs').read_text()
pre='#![allow(dead_code, unused_imports)]\nuse horizon_world::registry::BlockStateId;\nuse horizon_core::fast_hash;\nmod chunk{\n'
pre+=ch[ch.index('pub const MIN_Y:'):ch.index('    pub const NETHER:')]+'}\n}\n'
pre+=lod[lod.index('/// Top solid face and optional fluid face'):lod.index('/// One end of a column span')]
if 'pub fn hanging_plant(' in lod:
    i=lod.index('pub fn hanging_plant(')
    pre+=lod[i:lod.index('\n}',i)+2]+'\n'
pre+=lod[lod.rindex('#[derive(',0,lod.index('pub struct Column {')):lod.index('impl Column {')]
pre+='use crate::chunk::MIN_Y;\n'
pre+=lod[lod.index('/// One end of a column span'):lod.index('/// Compact flat storage for a grid')]
pre+=lod[lod.index('impl Column {'):lod.index('    /// `kinds`:', lod.index('    pub fn from_surface('))]+'}\n'
for name in ['record','budget','bake','cache']:
    file=src/'lod'/(name+'.rs')
    if bench and name=='cache' and os.getenv('APPA_CACHE_REV'):
        file=lab/(test.stem+'_cache.rs')
        file.write_bytes(subprocess.check_output(['git','show',os.environ['APPA_CACHE_REV']+':crates/horizon-client-render/src/lod/cache.rs']))
    if bench and name=='cache' and os.getenv('APPA_PROFILE_OPEN'):
        probe=lab/(test.stem+'_limits.rs')
        body=file.read_text()
        if os.getenv('APPA_HOT_EXPERIMENT'):
            body=body.replace('fn make_room(&mut self)', 'fn make_room(&mut self, reuse: bool)')
            body=body.replace('shard.make_room();','shard.make_room(closed.is_some());')
            body=body.replace('self.open.len() < PER_SHARD', 'self.open.len() < if reuse {8} else {4}')
            body=body.replace('self.closed.truncate(CLOSED_PER_SHARD);','self.closed.truncate(16 - self.open.len() - 1);')
        if os.getenv('APPA_OPEN')!='adaptive':
            assert body.count('self.open.len() < PER_SHARD')==1
            body=body.replace('self.open.len() < PER_SHARD','self.open.len() < limit()')
        if os.getenv('APPA_BIG_REGIONS'):
            assert body.count('(x >> 5, z >> 5)')==3
            body=body.replace('(x >> 5, z >> 5)','(x >> 6, z >> 6)')
        body=body.replace('            region = Region::open(','''            crate::OPENS.fetch_add(1,Ordering::Relaxed);
            if closed.is_some() {crate::HITS.fetch_add(1,Ordering::Relaxed);}
            region = Region::open(''')
        body+="""
fn limit()->usize{
    static N:OnceLock<usize>=OnceLock::new();
    *N.get_or_init(||std::env::var("APPA_OPEN").unwrap().parse::<usize>().unwrap().clamp(1,32))
}
"""
        probe.write_text(body)
        file=probe
        pre+="""
static OPENS:std::sync::atomic::AtomicUsize=std::sync::atomic::AtomicUsize::new(0);
static HITS:std::sync::atomic::AtomicUsize=std::sync::atomic::AtomicUsize::new(0);
"""
    if bench and name=='cache' and os.getenv('APPA_FAULTS'):
        import fault_points
        faulted=lab/(test.stem+'_interrupted.rs')
        faulted.write_text(fault_points.instrument(file.read_text()))
        file=faulted
    if bench and name=='record':
        # Expose the exact shipped record layout for standalone codec tests.
        fixed=lab/(test.stem+'_fixed.rs')
        baseline=subprocess.check_output(['git','show','f4fc450d3d80:crates/horizon-client-render/src/lod/record.rs']).decode()
        fixed.write_text(baseline.replace('\nfn encode(', '\npub fn encode(').replace('\nfn decode(', '\npub fn decode('))
        pre+=f'#[path=r"{fixed}"] mod fixed;\n'
        f=lab/(test.stem+'_record.rs')
        source=file.read_text()
        if os.getenv('APPA_RECORD_TRIAL'):
            from band_variant import trial
            start=source.index('fn decode_bands')
            end=source.index('pub(super) fn decode(',start)
            source=source[:start]+trial(source[start:end],os.environ['APPA_RECORD_TRIAL'])+source[end:]
        f.write_text(source.replace('\nfn encode(', '\npub fn encode(').replace('\nfn decode(', '\npub fn decode('))
        file=f
    pre+=f'#[path=r"{file}"] mod {name};\n'
if bench and sys.argv[1]=='backpressure':
    s=(root/'crates/horizon-client/src/vanillagen/lod.rs').read_text()
    pre+=s[s.index('const CACHE:'):s.index('struct Builder {')]
    pre+=s[s.index('    fn far_detail_delivers'):s.index('    /// The far decoration threads build')]
    pre+=s[s.index('    fn far_detail_follows'):s.index('    #[test]',s.index('    fn far_detail_follows'))]
    i=s.index('    fn drain_details(')
    method=s[i:s.index('\n    }',i)+6]
    cols=s[s.index('    cache: FxHashMap<'):s.index('    /// Reduced far detail:',s.index('    cache: FxHashMap<'))]
    pre+='struct Sampler { builder:Option<Builder>,\n'+cols+'}\nimpl Sampler{\n'+method+'\n}\n'
    read=Path(__file__).with_name('delivery.rs').read_text()
    read=read[read.index('    let mut inputs=Vec::new();'):read.index('    let saved=Arc::new(')]
    pre+=Path(__file__).with_name('backpressure.rs').read_text().replace('// READ',read)
elif bench and sys.argv[1]=='delivery':
    source='crates/horizon-client/src/save/far_lod.rs'
    before=subprocess.check_output(['git','show','11434af7821b:'+source]).decode()
    after=(root/source).read_text()
    def get(s,name):
        start=s.index('    fn '+name+'(',s.index('impl<G: ChunkGenerator> crate::streaming::LodSampler for SavedLodSampler'))
        return s[start:s.index('\n    }',start)+6]
    original=get(before,'drain_details').replace('fn drain_details(', 'fn previous(')
    funcs=original+'\n'+get(after,'visit_details')
    pre+=Path(__file__).with_name('delivery.rs').read_text().replace('// INSERT',funcs)
elif bench:
    summary=(root/'crates/horizon-client/src/save/far_summaries.rs').read_text()
    defs=summary[summary.index('const WIDTHS:'):summary.index('impl Reduced {')]
    codec=summary[summary.index('fn varint('):summary.index('#[cfg(test)]\nmod tests',summary.index('fn varint('))]
    extra=''
    if 'fn decode_summary(' in codec:
        codec=codec.replace('#[cfg(test)]','')
        clock=Path(__file__).with_name('grid_interleaved.rs').read_text()
        extra=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
        extra+=Path(__file__).with_name('reduced_case.rs').read_text()
    pre+='mod saved_summary {\nuse super::*;\nuse crate::cache::SummaryCache;\n'+defs+codec+extra+'''
    pub fn convert(raw:&[u8])->Vec<u8>{
        if raw[8]==0 {return raw.to_vec();}
        assert_eq!(raw[8],1);
        // PROFILE_REPLACE
        let reduced=decode_reduced(&raw[9..],false).unwrap();
        assert!(encode_reduced(&reduced,false)==&raw[9..]);
        let mut new=raw[..8].to_vec();
        new.push(2);
        new.extend_from_slice(&encode_reduced(&reduced,true));
        assert!(decode_reduced(&new[9..],true).unwrap()==reduced);
        assert!(decode_reduced(&new[9..new.len()-1],true).is_none());
        new
    }
}
'''
    if extra:
        pre=pre.replace('// PROFILE_REPLACE','if env::var_os("APPA_BANDS").is_some(){return convert_current(raw);}')
    core=Path(__file__).with_name('codec_probe.rs').read_text()
    if os.getenv('APPA_FAULTS'):
        core=core.replace('    if args[1]=="legacy" {','''    if args[1]=="fault-child" {cache::interrupted_child(Path::new(&args[2]));return Ok(());}
    if args[1]=="fault-parent" {cache::interrupted_parent(Path::new(&args[2]),Path::new(&args[3]));return Ok(());}
    if args[1]=="legacy" {''')
    pre+=core
    case=Path(__file__).with_name('summary_case.rs').read_text()
    if extra:
        case=case.replace('    if mode=="split" {','    if mode=="profile" {saved_summary::profile(&records);return Ok(());}\n    if mode=="split" {')
    if os.getenv('APPA_PROFILE_OPEN'):
        case=case.replace('let start=Instant::now();\n            let same=', 'let seen=OPENS.load(std::sync::atomic::Ordering::Relaxed);let start=Instant::now();\n            let same=')
        case=case.replace('        let mut times=Vec::with_capacity(size);','''        let (mut open_read,mut pending)=(Vec::new(),Vec::new());
        let mut times=Vec::with_capacity(size);''')
        case=case.replace('            times.push(start.elapsed().as_nanos());','''            let duration=start.elapsed().as_nanos();
            times.push(duration);
            if OPENS.load(std::sync::atomic::Ordering::Relaxed)==seen{pending.push(duration);}else{open_read.push(duration);}''')
        case=case.replace('        if pass==0 {','''        for (t,mut v) in [("reopen",open_read),("ready",pending)] {
            if v.is_empty(){continue;}
            v.sort_unstable();
            println!("path={} n={} p50_ns={} p99_ns={} max_ns={} sum_ns={} opened={} index_hits={}",t,v.len(),v[v.len()/2],v[v.len()*99/100],v[v.len()-1],v.iter().sum::<u128>(),OPENS.load(std::sync::atomic::Ordering::Relaxed),HITS.load(std::sync::atomic::Ordering::Relaxed));
        }
        if pass==0 {''')
    pre+=case
    pre+=Path(__file__).with_name('split_summary.rs').read_text()
    pre+=Path(__file__).with_name('generated_case.rs').read_text()
test.write_text(pre)
args=['rustc','--test','--edition=2024','-L','dependency='+str(deps),'-C','opt-level=1','-o',str(test.with_suffix('.exe')),str(test)]
if bench:
    args.remove('--test')
    args[args.index('opt-level=1')]='opt-level=3'
for name in ['horizon_core','horizon_world','flate2','smallvec','log','sha2','lz4_flex','xxhash_rust','ruzstd']:
    lib=max(deps.glob(f'lib{name}-*.rlib'),key=lambda x:x.stat().st_size)
    if name=='horizon_world' and (deps/'libhorizon_world-bcd858e9586679c1.rlib').exists():
        lib=deps/'libhorizon_world-bcd858e9586679c1.rlib'
    args+=['--extern',name+'='+str(lib)]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:
            args+=['-L',line.split('rustc-link-search=',1)[1]]
version=tomllib.loads((src.parent/'Cargo.toml').read_text())['package']['version']
subprocess.run(args,check=True,env=dict(os.environ,CARGO_PKG_VERSION=version))
subprocess.run([test.with_suffix('.exe'),*(sys.argv[1:] if bench else ['--test-threads=1'])],check=True)
