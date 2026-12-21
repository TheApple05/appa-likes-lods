"""Benchmark actual generated-detail chunks. Build a single optimized test around the checked codec."""
import json,sys,subprocess,os
from pathlib import Path
root=Path.cwd()
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
src=root/'crates/horizon-client-render/src'
deps=lab/'target/fast/deps'
fp=deps.parent/'.fingerprint'
render=os.environ.get('HORIZON_RENDER_BASE','7441ad5a21cc63f0')
meta=json.loads((fp/f'horizon-client-render-{render}'/'lib-horizon_client_render.json').read_text())
tag=sys.argv[1]
args=['rustc','--edition=2024','-C','opt-level=3','-L','dependency='+str(deps)]
for dep in ['horizon_core','horizon_world','flate2','smallvec']:
    value=next(d[-1] for d in meta['deps'] if d[1]==dep)
    matches=[p for p in fp.glob(dep.replace('_','-')+'-*/lib-'+dep)
        if int.from_bytes(bytes.fromhex(p.read_text()),'little')==value]
    if len(matches)!=1:raise RuntimeError([dep,matches])
    suffix=matches[0].parent.name.split('-')[-1]
    args+=['--extern',dep+'='+str(deps/f'lib{dep}-{suffix}.rlib')]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:args+=['-L',line.split('rustc-link-search=',1)[1]]
lod=(src/'lod.rs').read_text()
ch=(src/'chunk.rs').read_text()
pre='#![allow(dead_code, unused_imports)]\nuse horizon_world::registry::BlockStateId;\nuse horizon_core::fast_hash;\nmod chunk{\n'
pre+=ch[ch.index('pub const MIN_Y:'):ch.index('    pub const NETHER:')]+'}\n}\n'
pre+=lod[lod.index('/// Top solid face and optional fluid face'):lod.index('/// One end of a column span')]
if 'pub fn hanging_plant(' in lod:
    i=lod.index('pub fn hanging_plant(')
    pre+=lod[i:lod.index('\n}',i)+2]+'\n'
pre+=lod[lod.rindex('#[derive(',0,lod.index('pub struct Column {')):lod.index('impl Column {')]
for name,source in [('before',subprocess.check_output(['git','show',os.getenv('APPA_CODEC_BASE','b353220440c8')+':crates/horizon-client-render/src/lod/record.rs']).decode()),('after',(src/'lod/record.rs').read_text())]:
    pre+='mod '+name+' {\n'+source.replace('\nfn encode(','\npub fn encode(').replace('\nfn decode(','\npub fn decode(')+'\n}\n'
clock=Path(__file__).with_name('grid_interleaved.rs').read_text()
pre+=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
pre+=clock[clock.index('fn time<T>'):clock.index('fn main()')]
if sys.argv[3]=='reduce':
    prev=subprocess.check_output(['git','show',os.getenv('APPA_REDUCE_BASE','cbb560367175')+':crates/horizon-client-render/src/lod.rs']).decode()
    for name,body in [('old',prev),('new',lod)]:
        pre+='mod '+name+' {\nuse super::*;use crate::chunk::MIN_Y;\n'
        pre+=body[body.index('/// One end of a column span'):body.index('/// Compact flat storage for a grid')]
        adapter=Path(__file__).with_name('reduce_adapter.rs').read_text()
        if 'pub struct HangingStates(' in body:
            adapter=adapter.replace('    let mut offsets=Vec::new();','''    static CLASS: std::sync::OnceLock<HangingStates>=std::sync::OnceLock::new();
    let hanging=CLASS.get_or_init(||HangingStates(vec![false;65536].into()));
    let mut offsets=Vec::new();''')
            adapter=adapter.replace('reduce_spans_into(|u,v|cols[u+v*16].spans.as_slice()', 'reduce_spans_into(hanging,|u,v|body_spans(&cols[u+v*16].spans,cols[u+v*16].surface,hanging)')
        if 'fn body_spans(' in body:
            pre+=body[body.index('fn body_spans('):body.index('impl Column {')]
            adapter=adapter.replace('cols[u+v*16].spans.as_slice()', 'body_spans(&cols[u+v*16].spans,cols[u+v*16].surface)')
        if 'rooted_votes: &mut' not in body:
            adapter=adapter.replace('    let mut rooted=Vec::new();','').replace('&mut rooted,','')
        if 'sorted: &mut Vec<ReduceEvent>' not in body:
            adapter=adapter.replace('    let mut sorted=Vec::new();','').replace('&mut sorted,','')
        pre+=adapter+'\n}\n'
    pre+=Path(__file__).with_name('reduce_check.rs').read_text()
else:
    pre+=Path(__file__).with_name('detail_codec.rs').read_text()
test=lab/(tag+'.rs')
test.write_text(pre)
exe=test.with_suffix('.exe')
if '--unit' in sys.argv:
    subprocess.run(args+['--test',str(test),'-o',str(exe)],check=True)
    subprocess.run([exe,'after::tests','--test-threads=1'],check=True)
    sys.exit()
subprocess.run(args+[str(test),'-o',str(exe)],check=True)
p=lab/'results/range10-snow/game/saves/LodBench/dimensions/minecraft/overworld/data/horizon_far_terrain'
subprocess.run([exe,p,*sys.argv[2:]],check=True)
