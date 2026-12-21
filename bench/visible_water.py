"""Native simulation of the unlit and translucent lookups with real TileKey paths."""
from pathlib import Path
import os,sys,subprocess
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
bench=Path(__file__).parent
root=Path('crates/horizon-client-render/src')
gfx=(root/'gfx/lod.rs').read_text()
cells=(root/'gfx/lod/cells.rs').read_text()
key=(root/'lod.rs').read_text()
clock=(bench/'grid_interleaved.rs').read_text()
def body(s,name,stop='\n}'):
    i=s.index(name)
    return s[i:s.index(stop,i)+len(stop)]
def item(s,name):return body(s,name,'\n    }')
vis=body(gfx,'pub(super) struct Visible').replace('pub(super) ','')
if 'translucent:' not in vis:vis=vis.replace('pub old: bool,','pub old: bool,\n    pub translucent: bool,')
code='#![allow(unused,dead_code)]\n'
code+=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
code+='mod fx {\n'+Path('crates/horizon-core/src/fast_hash.rs').read_text().split('#[cfg(test)]')[0]+'\n}\nuse fx::FxHashMap;\n'
code+='#[derive(Clone,Copy,Debug,PartialEq,Eq,Hash,PartialOrd,Ord)]\n'+body(key,'pub struct TileKey')
code+='\nimpl TileKey {\n'+item(key,'pub fn size(self)')+'\n'+item(key,'pub fn origin(self)')+'\n}\n'
code+='#[derive(Clone,Copy,Debug)]\n'+vis+'\n'
code+=cells[cells.index('const WIDTH:'):cells.index('struct Cell<M>')]
code+='struct Cell<M>{tiles:Members<M>,bounds:[u64;3]}\n'
code+=body(cells,'pub(in crate::gfx) struct Tiles').replace('pub(in crate::gfx) ','').replace(' = SectionGpu','')+'\n'
code+=body(cells,'impl<M> Default for Tiles<M>')+'\n'
code+='impl<M> Tiles<M>{\n'
for m in ['fn get(&','fn get_mut(&']:
    code+=item(cells,m)+'\n'
code+='}\n'+(bench/'visible_water.rs').read_text()
f=lab/(sys.argv[1]+'.rs')
f.write_text(code)
exe=f.with_suffix('.exe')
subprocess.run(['rustc','--edition=2024','-C','opt-level=3','-C','codegen-units=1',f,'-o',exe],check=True)
subprocess.run([exe,lab/'isolated-scheduler/paths50/tiles.csv'],check=True)
