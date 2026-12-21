"""Exercise a copied snapshot of the scheduler against its actual frozen renderer dependencies.
No GPU, application or actual save. Full cargo tests remain the integration check.
"""
from pathlib import Path
import subprocess,os,sys,re,json,shutil
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
root=Path.cwd()
src=root/'crates/horizon-client-render/src'
deps=lab/os.environ.get('APPA_FROZEN_TARGET','target264')/'fast/deps'
fp=deps.parent/'.fingerprint'
suffix=os.environ.get('HORIZON_RENDER_BASE','a53e2ec9bdf3da90')
meta=json.loads((fp/f'horizon-client-render-{suffix}'/'lib-horizon_client_render.json').read_text())
args=['rustc','--edition=2024','--test','-C','opt-level=1','-C','debug-assertions=on','-L','dependency='+str(deps)]
for dep in ['horizon_client_render','horizon_assets','horizon_core','horizon_world','horizon_system','horizon_threads','glam','smallvec','flate2','bytemuck','sha2','log','lz4_flex']:
    if dep!='horizon_client_render':
        value=next(d[-1] for d in meta['deps'] if d[1]==dep)
        matches=[p for p in fp.glob((dep.replace('_','-') if dep.startswith('horizon_') else dep)+'-*/lib-'+dep)
            if int.from_bytes(bytes.fromhex(p.read_text()),'little')==value]
        assert len(matches)==1,(dep,matches)
        suffix=matches[0].parent.name.split('-')[-1]
    args+=['--extern',dep+'='+str(deps/f'lib{dep}-{suffix}.rlib')]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:args+=['-L',line.split('rustc-link-search=',1)[1]]
target=lab/'isolated-scheduler'/sys.argv[1]
target.mkdir(parents=True,exist_ok=True)
main=target/'test.rs'
head="""#![allow(dead_code,unused_imports)]
use horizon_client_render::*;
pub mod mesher {
    pub use horizon_client_render::mesher::*;
    use horizon_assets::model::Direction as D;
"""
light=(src/'mesher/lighting.rs').read_text()
mesh=(src/'mesher.rs').read_text()
start=light.index('pub(super) fn gray(')
head+='\nmod lighting {\n'+light[start:light.index('\n}',start)+2]+'\n}\n'
start=mesh.index('    pub(crate) fn new(tint: u32, shade:')
head+=mesh[start:mesh.index('\n    }',start)+6].replace('fn new(', 'fn quad_look(').replace('-> Self {','-> QuadLook {').replace('Self([rgb', 'QuadLook([rgb')+'\n'
head+=light[light.index('pub(super) fn cardinal('):light.index('\n}',light.index('pub(super) fn cardinal('))+2].replace('fn cardinal(', 'fn cardinal_shade(')
head+="""
}
mod chunk {
    pub use horizon_client_render::chunk::*;
    use std::sync::Arc;
"""
chunk=(src/'chunk.rs').read_text()
start=chunk.index('pub(crate) fn biome_in_sections(')
head+=chunk[start:chunk.index('\n}',start)+2]
head+="""
}
mod streaming {
    use std::sync::Arc;
    pub use horizon_client_render::streaming::{WorkerContext,in_view_distance};
"""
stream=(src/'streaming.rs').read_text()
head+=stream[stream.index('pub type LodDetail'):stream.index('struct GeneratorSampler')]
head+='}\nmod lod;\n'
if '--server' in sys.argv:
    head+='mod server_terrain;\n'
    shutil.copyfile(src/'server_terrain.rs',target/'server_terrain.rs')
main.write_text(head)
s=(src/'lod.rs').read_text()
t=s[:s.index('#[cfg(test)]\nmod tests {')]
if '--group' in sys.argv:
    old=subprocess.check_output(['git','show','622d40cffedd:crates/horizon-client-render/src/lod.rs']).decode()
    i=old.index('    fn apply_detail(&mut self,')
    t+='impl Lod {\n'+old[i:old.index('    #[cfg(test)]',i)].replace('fn apply_detail(', 'fn apply_previous(')+'}\n'
    t=t.replace('struct ReducedColumns {','#[derive(Clone)]\nstruct ReducedColumns {')
    clock=Path(__file__).with_name('grid_interleaved.rs').read_text()
    t+='mod replay {\nuse super::*; use std::time::Instant;\n'
    t+=clock[clock.index('#[cfg(windows)]'):clock.index('macro_rules! worker')]
    t+=clock[clock.index('fn time<T>'):clock.index('fn main()')]
    t+=Path(__file__).with_name('group_apply.rs').read_text()+'\n}\n'
    args[args.index('opt-level=1')]='opt-level=3'
    args[args.index('debug-assertions=on')]='debug-assertions=off'
t+='#[cfg(test)]\nmod tests {\n use super::*;\n'
t+=s[s.index('    fn queued(lod:'):s.index('    /// A tile refreshed while its sample',s.index('    fn queued(lod:'))]
wanted=('first_coverage_leaves','projected_block_detail','opening_needs','retiring_detail_requests','trimming_a_busy','large_mesh_bursts','partial_detail_dirties',
        'newly_active_coarse','request_detail_defers','a_result_newer','finish_detail_recognizes','dispatch_meshes_shares',
        'a_zoomed_view_asks','a_slight_zoom','the_cone_turns','the_plan_is_finer','far_plan_is_bounded',
        'world_wide_plans','the_first_load_meshes','far_meshing_holds','queued_samples_follow','marking_a_tile_dirties',
        'detail_progress_counts','incremental_selection_matches','refreshes','a_summary_past','kept_chunks_resample',
        'changing_far_detail','tile_columns_preserve','observed_fine_columns','detail_survives','a_return_takes',
        'a_distant_floating_span','reduced_material_votes','grouped_detail','applying_detail_records',
        'a_chunk_is_reduced_only','only_detail_a_later_refresh','a_later_refresh','missing_detail_requests')
wanted+=('a_surface_flower','first_quiet_frames','saved_views_','visible_decoration_','hanging_strands_','decoration_between_')
if '--plants' in sys.argv:
    t+=Path(__file__).with_name('plant_pack.rs').read_text()
if '--tile-paths' in sys.argv:
    t+=Path(__file__).with_name('tile_paths.rs').read_text()
if '--models' in sys.argv:
    for fn in ('test_context','real_flowers_draw'):
        begin=s.index('    fn '+fn)
        if fn.startswith('real_'):t+='    #[test]\n'
        t+=s[begin:s.index('\n    }',begin)+6]+'\n'
for m in re.finditer('    #\\[test\\]\\n    fn (\\w+)\\(',s):
    if m.group(1).startswith(wanted):
        t+=s[m.start():s.index('\n    }',m.start())+6]+'\n'
t+='}\n'
(target/'lod.rs').write_text(t)
shutil.copytree(src/'lod',target/'lod',dirs_exist_ok=True)
p=target/'lod/mesh.rs'
p.write_text(p.read_text().split('#[cfg(test)]\nmod tests {')[0].replace('crate::mesher::QuadLook::new(', 'crate::mesher::quad_look(').rstrip()+'\n')
exe=target/'test.exe'
if '--check' in sys.argv:
    args+=['--emit=metadata']
    exe=exe.with_suffix('.rmeta')
subprocess.run(args+[str(main),'-o',str(exe)],check=True,env=dict(os.environ,CARGO_PKG_VERSION='0.1.0',CARGO_MANIFEST_DIR=str(src.parent)))
if '--check' not in sys.argv:
    more=['replay::compare_batches','--nocapture'] if '--group' in sys.argv else []
    if '--plants' in sys.argv:more=['observed_cutout_groups','--nocapture']
    if '--tile-paths' in sys.argv:more=['export_tile_paths','--nocapture']
    if '--server' in sys.argv:more=['server_terrain::','--nocapture']
    subprocess.run([str(exe),'--test-threads=1',*more],check=True)
