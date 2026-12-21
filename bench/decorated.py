"""Compare the real decorated chunk reducer against its previous version, in process."""
import sys,subprocess,json,os
from pathlib import Path
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
root=Path.cwd()
tag=sys.argv[1]
libtag=sys.argv[2]
out=lab/'bin'/libtag
source=lab/(tag+'.rs')
c=root/'crates/horizon-client-render/src'
game=Path('crates/horizon-client/src/vanillagen/lod.rs')
s=game.read_text()
base=subprocess.check_output(['git','show',os.getenv('APPA_COLUMN_BASE','a55a953baa6a')+':'+game.as_posix()]).decode()
lod=(c/'lod.rs').read_text()
chunks=(c/'chunk.rs').read_text()
pre="""#![allow(dead_code,unused_imports)]
use std::{sync::{Arc,atomic::{AtomicBool,Ordering}},time::Instant,env,path::PathBuf};
use horizon_core::{position::ChunkPos,fast_hash::FxHashMap};
use horizon_world::{heightmap::HeightmapState,registry::BlockStateId,
    worldgen::{decoration_order::vanilla_order,
    generator::{GeneratorData,OverworldGenerator,GenBlockStates,GeneratorWorker,GeneratorError,ProtoChunk}}};
mod chunk {
"""
pre+=chunks[chunks.index('pub const MIN_Y:'):chunks.index('/// A level')]+chunks[chunks.index('/// The span of block Y'):chunks.index('    /// \x60DimensionType.MIN_Y')]
pre+=chunks[chunks.index('    pub fn min_y(self)'):chunks.index('\n    }',chunks.index('    pub fn min_y(self)'))+6]
pre+='\n}\n}\nmod lod {use super::*;\n'
pre+=lod[lod.index('/// Top solid face and optional fluid face'):lod.index('/// One end of a column span')]
pre+=lod[lod.rindex('#[derive(',0,lod.index('pub struct Column {')):lod.index('impl Column {')]
plant='surface_plant' if 'pub fn surface_plant(' in lod else 'surface_flower'
if '    pub fn add_'+plant+'(' in lod:
    start=lod.index('    pub fn add_'+plant+'(')
    pre+='impl Column {\n'+lod[start:lod.index('\n    }',start)+6]+'\n}\n'
    start=lod.index('pub fn '+plant+'(')
    pre+=lod[start:lod.index('\n}',start)+2]+'\n'
    if plant=='surface_plant' and 'add_surface_flower(' in base:
        oldlod=subprocess.check_output(['git','show',os.environ['APPA_COLUMN_BASE']+':crates/horizon-client-render/src/lod.rs']).decode()
        start=oldlod.index('pub fn surface_flower(')
        pre+=oldlod[start:oldlod.index('\n}',start)+2]+'\n'
        start=oldlod.index('    pub fn add_surface_flower(')
        pre+='impl Column {\n'+oldlod[start:oldlod.index('\n    }',start)+6]+'\n}\n'
    if 'pub fn water_plant(' in lod:
        start=lod.index('pub fn water_plant(')
        pre+=lod[start:lod.index('\n}',start)+2]+'\n'
    pre+='pub fn body(c:&Column)->&[Span]{body_spans(&c.spans,c.surface)}\n'
start=lod.index('    pub fn push(&mut self, span:',lod.index('impl Column {'))
pre+='impl Column {\n'+lod[start:lod.index('\n    }',start)+6]+'\n}\n'
start=lod.index('pub fn visible_non_solid(')
pre+=lod[start:lod.index('\n}',start)+2]+'\n}\nuse lod::{Column,Surface,Span};\n'
if 'halo: Option<&Halo>' in s:
    pre+='use std::{sync::Mutex,collections::VecDeque};\n'
    pre+=s[s.index('const BATCH:'):s.index('fn batch_origin(')]
    pre+='mod halo {\n'+game.with_suffix('').joinpath('halo.rs').read_text()
    pre+='impl Halo {pub fn summary(&self)->(usize,usize){let r=self.0.lock().unwrap();(r.terrain.len(),r.bytes)}}}\nuse halo::Halo;\n'
start=s.index('fn decorated_batch(')
pre+=s[start:s.index('#[cfg(test)]',start)]
if '--starts' in sys.argv or '--lazy' in sys.argv:
    previous='975f7a7341eb' if '--admit' in sys.argv else 'cfb14f468007' if '--lazy' in sys.argv else '622d40cffedd'
    old=subprocess.check_output(['git','show',previous+':'+game.as_posix()]).decode()
    start=old.index('fn decorated_batch(')
    pre+=old[start:old.index('#[cfg(test)]',start)].replace('fn decorated_batch(', 'fn reset_batch(',1)
for label,text in [('old',base),('new',s)]:
    pre+='mod '+label+'{use super::*;\n'+text[text.index('fn columns('):text.index('/// One sample cannot distinguish')].replace("fn columns(","pub fn columns(",1)+'\n}\n'
clock=Path(__file__).with_name('grid_interleaved.rs').read_text()
pre+=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
pre+=clock[clock.index('fn time<T>'):clock.index('fn main()')]
if '--stop' in sys.argv:
    pre+='use horizon_core::fast_hash::FxHashSet; use std::sync::Condvar;\n'
    pre+=s[s.index('const REQUESTS:'):s.index('/// Chunks a side')]
    pre+=s[s.index('fn batch_origin('):s.index('struct Builder {')]
    pre+=s[s.index('    fn far_detail_follows_the_latest_request'):s.index('    #[test]',s.index('    fn far_detail_follows_the_latest_request'))]
    pre+=Path(__file__).with_name("cancellation.rs").read_text()
elif '--lazy' in sys.argv:
    trial=Path(__file__).with_name("lazy_case.rs").read_text()
    if '--admit' in sys.argv:
        trial=trial[:trial.index('    let origin=match')]+"""
    let route=std::fs::read_to_string(env::var_os("APPA_BATCH_ROUTE").unwrap()).unwrap();
    let groups:Vec<Vec<(i32,i32)>>=route.lines().map(|s|{
        let mut vals=s.split_whitespace().map(|v|v.parse::<i32>().unwrap());
        std::iter::from_fn(||Some((vals.next()?,vals.next().unwrap()))).collect()
    }).collect();
    let mut sums=[[0u64;4];2];
    for (i,&key) in groups.iter().flat_map(|g|g.iter().take(5)).take(batches).enumerate(){
        let subset=stores[1].for_batch(key,groups[i/5].iter().copied());
"""+trial[trial.index("        let mut results=vec![];"):]
        trial=trial.replace('decorated_batch(worker,key,BATCH,None,Some(&stores[j])','decorated_batch(worker,key,BATCH,None,Some(&subset)')
        trial=trial.replace('println!("{dim} {i} {key:?} matched {passes:?}");','println!("{dim} {i} {key:?} matched {passes:?} retained {:?} {:?}",stores[0].summary(),stores[1].summary());')
    pre+=trial
elif '--starts' in sys.argv:
    pre+=Path(__file__).with_name("start_case.rs").read_text()
elif '--halo' in sys.argv:
    pre+=Path(__file__).with_name("halo_case.rs").read_text()
elif '--flowers' in sys.argv:
    pre+=Path(__file__).with_name("flower_case.rs").read_text()
elif '--plants' in sys.argv:
    pre+=Path(__file__).with_name("plant_case.rs").read_text()
else:
    case=Path(__file__).with_name("decorated_case.rs").read_text()
    pre+=case.replace('origin,size,None,','origin,size,None,None,') if 'halo: Option<&Halo>' in s else case
source.write_text(pre)
g=json.loads((out/'source.json').read_text())
deps=lab/'target264/fast/deps'
link=g['linker']
link[link.index('--crate-name=lod_grid_bench')]='--crate-name=decorated'
small=max(deps.glob('libsmallvec-*.rlib'),key=lambda x:x.stat().st_size)
exe=source.with_suffix('.exe')
link=link[:-3]+['--extern',next(s for s in g['compiler'] if s.startswith('horizon_core=')),'--extern','smallvec='+str(small),
               '-o',str(exe),str(source)]
subprocess.run(link,check=True,env=dict(os.environ,RUSTC_BOOTSTRAP='1'))
for dim in ('overworld','the_nether','the_end'):
    subprocess.run([exe,lab/'resources/26.4.1','minecraft:'+dim,sys.argv[3] if len(sys.argv)>3 else "4",os.getenv("LOD_BENCH_SEED","1234")],
                   check=True,env=dict(os.environ,RUST_MIN_STACK='12582912'))
