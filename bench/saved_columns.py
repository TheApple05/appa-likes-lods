"""Measure saved far columns in matched pairs, including palette, light and spans."""
import os,subprocess,sys,json
from pathlib import Path
lab=Path(os.environ.get('APPA_LAB',r'D:\AppaLOD'))
root=Path.cwd()
src='crates/horizon-client/src/save.rs'
detail=(root/'crates/horizon-client-render/src/lod.rs').read_text()
visible=detail[detail.index('pub fn visible_non_solid('):]
visible=visible[:visible.index('\n}')+2]
plant='surface_plant' if 'pub fn surface_plant(' in detail else 'surface_flower'
if 'pub fn water_plant(' in detail:
    for member in ('water_plant',plant,'hanging_plant'):
        if 'pub fn '+member+'(' not in detail:continue
        i=detail.index('pub fn '+member+'(')
        visible+='\n'+detail[i:detail.index('\n}',i)+2]
def source(text,name):
    start=text.index('type LodSurfaces = Arc<')
    end=text.index('\nimpl SaveDir {',start)
    return f'\nmod {name} {{use super::*;\n'+text[start:end].replace('fn decode_lod_surfaces(', 'pub fn decode_lod_surfaces(')+'\n}\n'
tag=sys.argv[1]
assert tag.isalnum()
base=sys.argv[2] if len(sys.argv)>2 else 'b2bcdeb59c45'
pre="""use std::{sync::Arc,collections::BTreeMap,time::Instant,env,fs,path::PathBuf};
use horizon_core::{position::ChunkPos,nbt::{NamedTag,Tag,Limits}};
use horizon_world::{chunk::BlockState,region::{RegionFile,position_from_path}};
use horizon_world::worldgen::terrain::TerrainBlockStates;
use horizon_world::heightmap::HeightmapState;
use horizon_client_render::{biome::Biomes,chunk::ColumnLayout,assets,resource_source::ResourceRoot};
use horizon_client_core::nbt_value::number;
mod lod {
    pub use horizon_client_render::lod::{Column,Span,Spans,Surface};
"""+visible+'\n}\n'
if 'pub fn add_'+plant+'(' in detail:
    i=detail.index('pub fn add_'+plant+'(')
    column=detail[detail.rindex('#[derive(',0,detail.index('pub struct Column {')):detail.index('impl Column {')]
    column+='impl Column {\n'+detail[i:detail.index('\n    }',i)+6]+'\n}\n'
    fields=detail[detail.index('/// Top solid face and optional fluid face'):detail.index('/// One end of a column span')]
    pre=pre.replace('use horizon_client_render::lod::{Column,Span,Spans,Surface};',
        'use horizon_world::registry::BlockStateId;\n'+fields+column)
if base.startswith('snapshot-') and base[9:].isalnum():
    previous=(lab/('saved'+base[9:]+'.rs')).read_text().split('mod new {use super::*;')[1].split('\n}\nfn main(')[0]
    pre+='\nmod old {use super::*;\n'+previous.rstrip()+'\n}\n'
else:
    pre+=source(subprocess.check_output(['git','show',base+':'+src]).decode(),'old')
pre+=source((root/src).read_text(),'new')
if '--unit' in sys.argv:
    tests=(root/'crates/horizon-client/src/save/tests.rs').read_text()
    body=tests[tests.index('#[test]\nfn far_light_inherits_only_sky'):tests.index('#[test]\nfn saved_far_surface_rejects_invalid_packed_palettes')]
    pre=pre.rstrip().removesuffix('}')+'\n'+body+'\n}\n'
if '--frozen' in sys.argv:
    nbt=(root/'crates/horizon-client-core/src/nbt_value.rs').read_text()
    k=nbt.index('pub fn number(')
    pre=pre.replace('use horizon_client_core::nbt_value::number;',nbt[k:nbt.index('\n}',k)+2])
pre+=Path(__file__).with_name('saved_columns.rs').read_text()
if '--hanging' in sys.argv:
    check=Path(__file__).with_name('saved_hanging.rs').read_text()
    pre=pre.replace('    let mut count=0;', '    let mut strands=0usize;\n    let mut count=0;')
    pre=pre.replace('assert_eq!(c,d,"mismatch in chunk group ending {count} at column {k}");',check)
    pre=pre.replace('    assert!(count>n/4);','    println!("hanging blocks {strands}");\n    assert!(strands>0 && count>n/4);')
if '--overlays' in sys.argv:
    check=Path(__file__).with_name('saved_overlays.rs').read_text().replace('surface_flower',plant)
    pre=pre.replace('    let mut count=0;', '    let (mut flower,mut wet)=(0usize,0usize);\n    let mut count=0;')
    pre=pre.replace('assert_eq!(c,d,"mismatch in chunk group ending {count} at column {k}");',check)
    pre=pre.replace('    assert!(count>n/4);','    println!("flower columns {flower}, underwater model blocks {wet}");\n    assert!(flower>0 && wet>0 && count>n/4);')
deps=lab/'target264/fast/deps'
f=lab/('saved'+tag+'.rs')
f.write_text(pre)
graph=json.loads((lab/'bin/p4/source.json').read_text())
link=graph['linker']
link[link.index('--crate-name=lod_grid_bench')]='--crate-name=saved_bench'
link[link.index('--extern')+1]='horizon_world='+str(deps/'libhorizon_world-3a778246d32e067c.rlib')
link=link[:-3]+['--extern','horizon_core='+str(deps/'libhorizon_core-144398cd6addb4b5.rlib'),
    '--extern','horizon_client_render='+str(deps/'libhorizon_client_render-a53e2ec9bdf3da90.rlib'),
    '--extern','horizon_client_core='+str(deps/'libhorizon_client_core-d833db8cec14c0b9.rlib')]
exe=f.with_suffix('.exe')
if '--frozen' in sys.argv:
    link=link[:-2]
    link=[a.replace(r'\target264\fast\deps',r'\target\fast\deps').replace('3a778246d32e067c','bcd858e9586679c1').replace('144398cd6addb4b5','d5758adf9057faf2').replace('a53e2ec9bdf3da90','7441ad5a21cc63f0')for a in link]
    link+=['--extern','smallvec='+str(lab/'target/fast/deps/libsmallvec-a1cc57f8217593c0.rlib')]
else:
    link+=['--extern','smallvec='+str(deps/'libsmallvec-5f10470c9d1f4d6a.rlib')]
subprocess.run(link+(['--test'] if '--unit' in sys.argv else [])+['-o',str(exe),str(f)],check=True,env=dict(os.environ,RUSTC_BOOTSTRAP='1'))
if '--unit' in sys.argv:
    subprocess.run([str(exe),'--test-threads=1'],check=True)
elif '--check' not in sys.argv:
    subprocess.run([str(exe),str(lab),os.getenv("APPA_COLUMNS","512")],check=True)
