"""Exercise the actual cache map with real header parsing and an interrupted lookup."""
import subprocess, os, sys
from pathlib import Path
root=Path.cwd()
lab=Path(os.environ['CARGO_TARGET_DIR']).parent
p=root/'crates/horizon-client/src/save/far_regions.rs'
s=p.read_text()
text="""#![allow(dead_code)]
use std::{sync::{Mutex,Arc},path::PathBuf};
use horizon_core::position::ChunkPos;
use horizon_world::region::{RegionHeader, RegionReader, RegionFile, ChunkRecord};
use std::time::{Instant,Duration};
"""
text+=f'#[path=r"{root/"crates/horizon-core/src/fast_hash.rs"}"] mod fast_hash;\n'
text+="mod far_headers { use super::*;\n"+s[s.index('const HEADER_TTL'):s.index("/// The writer at work")]
text+=s[s.index('impl FarRegions {'):s.index('impl SaveDir {')]
text+=s[s.rindex('    #[test]',0,s.index('    fn header_io_is_independent')):].rstrip()[:-1]
text+="""
#[test]
fn eight_readers_share_one_fill() {
    let map=FarRegions::default();
    let entered=std::sync::atomic::AtomicUsize::new(0);
    let before=std::sync::Barrier::new(8);
    std::thread::scope(|scope|{
        for _ in 0..8 {
            scope.spawn(|| {
                before.wait();
                let _=map.header((2, 2),1,||{
                   entered.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
                   std::thread::yield_now();
                   PathBuf::new()
                });
            });
        }
    });
    assert_eq!(entered.load(std::sync::atomic::Ordering::SeqCst),1);
}
#[test]
fn record_reads_survive_overlap_and_clear() {
    let map=FarRegions::default();
    let path=PathBuf::from(std::env::var_os("APPA_REPLAY").unwrap());
    let mut records=RegionFile::open(&path).unwrap();
    let mut wanted=vec![];
    for k in 0..1024 {
        let c=ChunkPos::new(32+(k&31),32+(k>>5));
        if let Some(r)=records.read(c).unwrap() {
            wanted.push((c,r));
        }
    }
    assert!(wanted.len()>512);
    let gate=std::sync::Barrier::new(7);
    std::thread::scope(|s|{
        for tid in 0..6 {
            let gate=&gate;
            let map=&map;
            let path=&path;
            let wanted=&wanted;
            s.spawn(move ||{
                gate.wait();
                for i in 0..wanted.len()*3 {
                    let (pos,original)=&wanted[(tid*127+i)%wanted.len()];
                    let got=map.read(*pos,0,||path.clone()).unwrap();
                    assert_eq!(got.timestamp,original.timestamp);
                    assert_eq!(got.compressed,original.compressed);
                }
            });
        }
        gate.wait();
        for _ in 0..26 {
            map.clear();
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let before=map.header((1,1),0,||path.clone()).unwrap();
    let after=map.header((1,1),2,||path.clone()).unwrap();
    let old_file=RegionReader::open(&before).unwrap();
    assert!(!old_file.matches(&after));
    assert!(map.idle.lock().unwrap().len()<=IDLE_READERS);
    map.clear();
    assert!(map.idle.lock().unwrap().is_empty());
}
"""
f=lab/'header_test.rs'
f.write_text(text+'\n}\n')
deps=lab/'target264/fast/deps'
libs=lab/'bin'/sys.argv[1]
args=['rustc','--edition=2024','--test','-C','opt-level=1','-L','dependency='+str(deps),'-L','dependency='+str(libs),'--extern','horizon_world='+str(libs/'libhorizon_world.rlib'),'--extern','horizon_core='+str(libs/'libhorizon_core.rlib')]
for output in (deps.parent/'build').glob('*/output'):
    for line in output.read_text(errors='replace').splitlines():
        if 'rustc-link-search=' in line:args+=['-L',line.split('rustc-link-search=',1)[1]]
subprocess.run(args+[str(f),'-o',str(f.with_suffix('.exe'))],check=True)
source=lab/'peer-runs/reference1/saves/PerfBench/dimensions/minecraft/overworld/region/r.1.1.mca'
subprocess.run([f.with_suffix('.exe'),'--test-threads=1'],env=dict(os.environ,APPA_REPLAY=str(source)),check=True)
