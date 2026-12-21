"""Compile the LOD sort trial using the checkout's real visible layout and section sorter."""
from pathlib import Path
import os, subprocess, sys
bench=Path(__file__).resolve().parent
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
tag=sys.argv[1]
root=Path("crates/horizon-client-render/src")
resident=(root/'gfx/resident.rs').read_text()
clock=(bench/'grid_interleaved.rs').read_text()
lod=(root/'gfx/lod.rs').read_text()
tile=(root/'lod.rs').read_text()
def item(text, name):
    i=text.index(name)
    return text[i:text.index("\n}",i)+2]
source=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
source+="#[derive(Clone,Copy,Debug,PartialEq,Eq,Hash,PartialOrd,Ord)]\n"+item(tile,"pub struct TileKey")+"\n"
source+="#[derive(Clone,Copy,Debug,PartialEq)]\n"+item(lod,"pub(super) struct Visible").replace("pub(super) ","")+"\n"
if '--final' in sys.argv:
    source+=item(lod,'pub(super) fn sort_visible(').replace('pub(super) fn sort_visible(', 'fn candidate(')+"\n"
    test=lod.index('fn visible_order_is_exact_for_ties')
    source+=lod[test:lod.index('\n    }',test)+6].replace('sort_visible(', 'candidate(')+"\n"
else:
    source+="fn candidate(out:&mut Vec<Visible>,_:&mut Vec<Visible>) { run::<2048,47,12>(out) }\nfn visible_order_is_exact_for_ties_and_extreme_distance_ranges() {}\n"
body=item(resident,'fn sort_visible(out: &mut [Visible])') if 'fn sort_visible(out: &mut [Visible])' in resident and 'let mut ends = [0u32; SORT_BUCKETS]' in resident else item(subprocess.check_output(['git','show','5e0ce8f9c651:crates/horizon-client-render/src/gfx/resident.rs'],text=True),'fn sort_visible(out: &mut [Visible])')
body=body.replace("fn sort_visible(", "fn run<const N:usize,const SHIFT:u32,const MIN:u32>(").replace('SORT_BUCKETS','N').replace("distance_bucket(", "bucket::<N,SHIFT,MIN>(")
trial=(bench/'visible_order.rs').read_text()
if 'pub translucent: bool,' in source:
    trial=trial.replace('old:rand()%3==0','old:rand()%3==0,translucent:variant==2')
source+=body+"\n"+trial
test=lab/(tag+'.rs')
test.write_text(source)
exe=test.with_suffix('.exe')
subprocess.run(['rustc','--edition=2024','-C','opt-level=3','-C','codegen-units=1',test,'-o',exe],check=True)
subprocess.run([exe,lab/'isolated-scheduler'/sys.argv[2]/'tiles.csv'],check=True)
