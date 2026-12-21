"""Replay the real pending-batch logic outside the graphics process. No synthetic GPU timings."""
from pathlib import Path
import subprocess,os
root=Path.cwd()
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
s=(root/'crates/horizon-client-render/src/gfx/lod.rs').read_text()
src=lab/'batches.rs'
rust="""#![allow(dead_code)]
mod batches {
use std::collections::VecDeque;
use horizon_client_render::{lod::TileKey, mesher::SectionMesh};
use horizon_core::fast_hash::{FxHashMap,FxHashSet};
"""
rust+=s[s.index('#[derive(Default)]\npub(super) struct Pending'):s.index("/// Tracks resident")]
rust+=s[s.rindex('    #[test]',0,s.index('    fn later_jobs_cannot')):s.rindex('    #[test]',0,s.index('    fn large_tile_bounds'))]
rust+="""
#[test]
fn continuous_source_still_yields_frames() {
    let key=|x:i32| TileKey{x,z:0,level:0};
    let mut pending=Pending::default();
    let mut waiting=Vec::new();
    let mut published=Vec::new();
    for frame in 0..50 {
        // A backlog, then one new independent region each frame. With
        // unbounded joining the queue never empties during this stream.
        let count=if frame==0 {6} else {1};
        let jobs=(0..count).map(|k|(key(frame*6+k),SectionMesh::default())).collect();
        pending.queue(!waiting.is_empty()).add(jobs,vec![],None);
        let first=pending.order.pop_front().unwrap();
        assert!(pending.meshes.remove(&first).is_some());
        waiting.push(first);
        if pending.meshes.is_empty() {
            published.push((frame,waiting.len()));
            waiting.clear();
            pending=pending.following.take().map(|q|*q).unwrap_or_default();
        }
    }
    assert_eq!(published[0], (5,6));
    assert!(published.len()>=8);
    assert!(published.windows(2).all(|pair| pair[1].0-pair[0].0 <= 6));
    assert_eq!(published.iter().map(|(_,count)|count).sum::<usize>()+pending.queued()+waiting.len(),55);
}
}
"""
src.write_text(rust)
deps=lab/'target264/fast/deps'
args=['rustc','--edition=2024','--test','-L','dependency='+str(deps),
      '--extern','horizon_core='+str(deps/'libhorizon_core-144398cd6addb4b5.rlib'),
      '--extern','horizon_client_render='+str(deps/'libhorizon_client_render-a53e2ec9bdf3da90.rlib')]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:args+=['-L',line.split('rustc-link-search=',1)[1]]
subprocess.run(args+[str(src),'-o',str(src.with_suffix('.exe'))],check=True)
subprocess.run([src.with_suffix('.exe'),'--test-threads=1'],check=True)
