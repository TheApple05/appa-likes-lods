"""Build just the private geometry kernel and its unit tests against a matching frozen render crate."""
from pathlib import Path
import sys,os,json,subprocess
root=Path.cwd()
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
deps=lab/'target/fast/deps'
fp=deps.parent/'.fingerprint'
render=os.environ.get('HORIZON_RENDER_BASE','7441ad5a21cc63f0')
meta=json.loads((fp/f'horizon-client-render-{render}'/'lib-horizon_client_render.json').read_text())
args=['rustc','--edition=2024','--test','-C','opt-level=3','-C','debug-assertions=off','-L','dependency='+str(deps)]
for dep in ['horizon_client_render','horizon_assets','horizon_core','horizon_world','glam','smallvec','flate2','bytemuck']:
    if dep=='horizon_client_render':suffix=render
    else:
        value=next(d[-1] for d in meta['deps'] if d[1]==dep)
        matches=[p for p in fp.glob(dep.replace('_','-')+'-*/lib-'+dep)
            if int.from_bytes(bytes.fromhex(p.read_text()),'little')==value]
        if len(matches)!=1:raise RuntimeError([dep,matches])
        suffix=matches[0].parent.name.split('-')[-1]
    args+=['--extern',dep+'='+str(deps/f'lib{dep}-{suffix}.rlib')]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:args+=['-L',line.split('rustc-link-search=',1)[1]]
src=(root/'crates/horizon-client-render/src/lod/mesh.rs').read_text()
head="""#![allow(dead_code,unused_imports)]
use horizon_client_render::{chunk,lod,mesher};
use horizon_client_render::lod::{TileKey,Span,Spans,Column,Surface};
use horizon_core::fast_hash;
use horizon_world::registry::BlockStateId;
"""
head+='#[path=r"'+str(lab/'probe_fixed.rs')+'"] mod fixed;\n'
head+='#[path=r"'+str(root/'crates/horizon-client-render/src/lod/packed.rs')+'"] mod packed_probe;\n'
if '--pair' in sys.argv:
    head+='use packed_probe as packed;\n'
    head+='#[path=r"'+str(root/'crates/horizon-client-render/src/lod/record.rs')+'"] mod record;\n'
    clock=Path(__file__).with_name('grid_interleaved.rs').read_text()
    head+='use std::time::Instant;\n'
    head+=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
    head+=clock[clock.index('fn time<T>'):clock.index('fn main()')]
    prev=subprocess.check_output(['git','show',os.environ.get('APPA_MESH_BASE','14387b7b40a5')+':crates/horizon-client-render/src/lod/mesh.rs']).decode()
    for label,code in (('old',prev),('new',src)):
        head+='mod '+label+' {\n'
        head+=code[code.index('#[cfg(test)]'):code.index('const CELLS:')].replace('OPAQUE_LAYER, ','').replace(', as_fluid','').replace('streaming::WorkerContext,','')
        head+=code[code.index('const CELLS:'):code.index('#[derive(Default)]\npub(super) struct Mesher')]
        head+=code[code.index("struct Segment<'a"):code.index('#[cfg(test)]\nmod tests {')]
        head+=Path(__file__).with_name('mesh_entry.rs').read_text()+'\n}\n'
    head+=Path(__file__).with_name('mesh_pair.rs').read_text()
    test=lab/(sys.argv[1]+'.rs')
    test.write_text(head)
    exe=test.with_suffix('.exe')
    subprocess.run(args+[str(test),'-o',str(exe)],check=True)
    subprocess.run([exe,'compare_real_meshes','--nocapture','--test-threads=1'],check=True,env=dict(os.environ,APPA_LAB=str(lab)))
    sys.exit(0)
head+='use packed_probe as packed;\nmod mesh {\n'
head+=src[src.index('#[cfg(test)]'):src.index('const CELLS:')].replace('OPAQUE_LAYER, ','').replace(', as_fluid','').replace('streaming::WorkerContext,','')
head+=src[src.index('const CELLS:'):src.index('#[derive(Default)]\npub(super) struct Mesher')]
head+=src[src.index("struct Segment<'a"):src.index('    #[test]\n    fn far_looks_follow')]
head+=src[src.index('    #[test]\n    fn tiles_without_looks'):].rstrip()[:-1].replace("crate::lod::packed::","crate::packed_probe::").replace("did not pack\", quads.len()","did not pack {:?}\", quads.len(), bytemuck::cast::<_, [[u32; 6]; 4]>(*quad)")
# The prebuilt rlib exposes uv() in units of UV_STEPS and omits cfg(test) packed::corners.
head=head.replace('v.uv.map(|u| f32::from(u) / crate::mesher::TILED_UV_STEPS)', 'v.uv().map(|u| u * crate::mesher::UV_STEPS / crate::mesher::TILED_UV_STEPS)')
head+=Path(__file__).with_name('mesh_case.rs').read_text()+'\n}\n}\n'
terrain=(root/'crates/horizon-client/src/vanillagen/lod.rs').read_text()
if 'fn supported_opening(' in terrain:
    head+='mod preview {\nuse super::*;\nuse horizon_world::worldgen::generator::LodColumn;\n'
    head+=terrain[terrain.index('fn supported_opening('):terrain.index('/// A whole tile inside')]
    head+=terrain[terrain.rindex('    #[test]',0,terrain.index('fn opening_needs_a_matching')):terrain.index('    /// The all-cached path')]
    head+=Path(__file__).with_name('preview_case.rs').read_text()+'\n}\n'
test=lab/(sys.argv[1]+'.rs')
test.write_text(head)
exe=test.with_suffix('.exe')
subprocess.run(args+[str(test),'-o',str(exe)],check=True)
subprocess.run([exe,'--nocapture','--test-threads=1'],check=True,env=dict(os.environ,MESH_RAW=str(lab/'raw1')))
