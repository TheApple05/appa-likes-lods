"""Compile the plan and work ordering from the current render crate. No game, clock or GPU."""
import subprocess,os,sys
from pathlib import Path
lab=Path(os.environ["CARGO_TARGET_DIR"]).parent
src=Path.cwd()/'crates/horizon-client-render/src'
s=(src/'lod.rs').read_text()
test=lab/'priority_test.rs'
txt="""#![allow(dead_code)]
use std::sync::Arc;
use fast_hash::{FxHashMap,FxHashSet};
const CELLS: usize = 16;
"""
txt+=f'#[path=r"{Path.cwd()/"crates/horizon-core/src/fast_hash.rs"}"] mod fast_hash;\n'
txt+=s[s.index('const MAX_ZOOM_BOOST'):s.index('/// The coarsest tile level whose chunks')]
txt+=s[s.rindex('#[derive(',0,s.index('pub struct TileKey {')):s.index('const REST: u8 = 2;')+len('const REST: u8 = 2;')]
txt+=s[s.rindex('#[derive(',0,s.index('struct Wanted {')):s.index('struct Shared {',s.index('struct Wanted {'))]
txt+=f'#[path=r"{src/"lod/priority.rs"}"] mod priority;\n'
txt+=Path(__file__).with_name('priority_case.rs').read_text()
if 'fn first_coverage_leaves' in s:
    start=s.index('    fn first_coverage_leaves')
    txt+='\n#[test]\n'+s[start:s.index('\n    }',start)+6]+'\n'
if '--project' in sys.argv:
    test=lab/'order_projection.rs'
    txt+=Path(__file__).with_name('order_projection.rs').read_text()
if '--outer' in sys.argv:
    test=lab/'outer_projection.rs'
    txt+=Path(__file__).with_name('outer_projection.rs').read_text()
if '--decor' in sys.argv:
    test=lab/'decor_projection.rs'
    txt+=Path(__file__).with_name('decor_order.rs').read_text()
if 'fn projected_block_detail_refines' in s:
    start=s.index('    fn projected_block_detail_refines')
    txt+='\n#[test]\n'+s[start:s.index('\n    }',start)+6]+'\n'
if '--missing' in sys.argv:
    test=lab/'missing_mask_probe.rs'
    clock=Path(__file__).with_name('grid_interleaved.rs').read_text()
    txt+='\nuse std::time::Instant;\n'
    txt+=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
    txt+=clock[clock.index('fn time<T>'):clock.index('fn main()')]
    txt+=s[s.index('fn request_missing('):s.index('/// The columns of a tile\'s `detail_masks` entry')]
    txt+='\nconst DETAIL_LEVEL:u8=2;\nconst DETAIL_REQUEST:usize=512;\n'
    start=s.index('    fn missing_detail_requests_')
    txt+='\n#[test]\n'+s[start:s.index('\n    }',start)+6]+'\n'
    txt+=Path(__file__).with_name('missing_case.rs').read_text()
    txt+='impl Queue {\n'
    old=subprocess.check_output(['git','show','69de560a7ba2:crates/horizon-client-render/src/lod.rs']).decode()
    for method,code in [('old',old),('new',s)]:
        start=code.index('        let mut chunks = FxHashSet::default();',code.index('    fn request_detail(&mut self, camera:'))
        end=code.index('        let mut chunks: Vec<_>',start)
        txt+='fn '+method+'(&mut self, keys:Vec<(bool,i32,TileKey)>) -> FxHashSet<(i32,i32)> {\n'+code[start:end]+'chunks\n}\n'
    txt+='}\n'
if 'const DETAIL_LEVEL:' not in txt:
    txt+='\nconst DETAIL_LEVEL:u8=2;\n'
test.write_text(txt)
exe=test.with_suffix('.exe')
subprocess.run(['rustc','--edition=2024','--test',str(test),'-C','opt-level=2','-o',str(exe)],check=True)
subprocess.run([exe,'--nocapture','--test-threads=1'],check=True)
