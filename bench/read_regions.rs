//! Replay Horizon's actual saved-region path using an immutable copy of a game.
use horizon_core::position::ChunkPos;
use horizon_world::region::{ChunkRecord, RegionFile, RegionHeader, position_from_path};
use std::collections::VecDeque;
use std::{env, fs, time::Instant};
fn main() {
    let root = env::args_os().nth(1).unwrap();
    let mut paths: Vec<_> = fs::read_dir(root).unwrap().flatten().map(|f|f.path())
        .filter(|file|file.extension().is_some_and(|s|s=="mca")).collect();
    paths.sort();
    let headers: Vec<_> = paths.iter().map(|p|RegionHeader::read(p).unwrap()).collect();
    let mut copies = Vec::new();
    for (i,path) in paths.iter().enumerate() {
        let min = position_from_path(path).unwrap();
        let mut src = RegionFile::open(path).unwrap();
        for k in 0..1024 {
            let at = ChunkPos::new(min.x*32+(k&31), min.z*32+(k>>5));
            if let Some(record) = src.read(at).unwrap() {
                copies.push((i,at,record));
            }
        }
    }
    assert!(copies.len()>5000);
    println!("{} files, {} nonempty chunks, {} payload bytes",paths.len(),copies.len(),copies.iter().map(|e|e.2.compressed.len()).sum::<usize>());
    for mode in ["tile","interleaved"] {
        if mode=="tile" {
            copies.sort_by_key(|(_,c,_)|(c.z>>3,c.x>>3,c.z,c.x));
        } else {
            let mut x = 473456u32;
            for i in (1..copies.len()).rev() {
                x ^= x<<13;
                x ^= x>>17;
                x ^= x<<5;
                copies.swap(i, x as usize % (i+1));
            }
        }
        for cap in [0usize,16,32,32,16,0,32,0,0,32] {
            let mut times = Vec::with_capacity(copies.len());
            let start=Instant::now();
            let mut hot: VecDeque<(usize,RegionFile)> = VecDeque::new();
            let mut opens=0usize;
            for (index,pos,original) in &copies {
                let t=Instant::now();
                let got: ChunkRecord = if cap==0 {
                    opens+=1;
                    headers[*index].read_chunk(*pos).unwrap().unwrap()
                } else {
                    let mut entry=if let Some(i)=hot.iter().position(|(k,_)| k==index) {
                        hot.remove(i).unwrap()
                    } else {
                        opens+=1;
                        if hot.len()>=cap {hot.pop_back();}
                        (*index, RegionFile::open(&paths[*index]).unwrap())
                    };
                    let result=entry.1.read(*pos).unwrap().unwrap();
                    hot.push_front(entry);
                    result
                };
                times.push(t.elapsed().as_nanos() as u64);
                assert_eq!(got.timestamp,original.timestamp);
                assert_eq!(got.compression,original.compression);
                assert_eq!(got.compressed,original.compressed);
            }
            let sec=start.elapsed().as_secs_f64();
            times.sort_unstable();
            let p=|n:usize|times[(times.len()-1)*n/100] as f64/1000.0;
            println!("{mode} cap={cap} opens={opens} total_s={sec:.4} read_ms={:.3} p50us={:.1} p99us={:.1} maxus={:.1}",times.iter().sum::<u64>() as f64/1.0e6,p(50),p(99),p(100));
        }
    }
}
