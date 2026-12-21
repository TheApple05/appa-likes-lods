fn main() {
    let lab = PathBuf::from(env::args_os().nth(1).unwrap());
    let n = env::args().nth(2).unwrap().parse::<usize>().unwrap();
    let res = lab.join("resources/26.4.1");
    let assets = assets::Assets::load(&res).expect("assets");
    let biomes = Biomes::load(&ResourceRoot::directory(res)).expect("biomes");
    let layout = ColumnLayout::new(-64,384).unwrap();
    // The benchmark corpus is a 26.3 snapshot. Both decoders consume
    // identical stored sections and exactly the same 26.4.1 registry.
    let src=lab.join("peer-runs/reference1/saves/PerfBench/dimensions/minecraft/overworld/region");
    let mut paths: Vec<_>=fs::read_dir(src).unwrap().flatten().map(|e|e.path())
        .filter(|p|p.extension().is_some_and(|e|e=="mca")).collect();
    paths.sort();
    let mut candidates=vec![];
    for (i,file) in paths.iter().enumerate() {
        let header=horizon_world::region::RegionHeader::read(file).unwrap();
        let r=position_from_path(file).unwrap();
        for k in 0..1024 {
            let p=ChunkPos::new((r.x<<5)+(k&31),(r.z<<5)+(k>>5));
            if header.timestamp(p).is_some() {
                candidates.push((i,p));
            }
        }
    }
    let mut files:Vec<_>=paths.iter().map(|p|RegionFile::open(p).unwrap()).collect();
    let step=(candidates.len()/n).max(1);
    let mut count=0;
    let mut spans=0;
    let mut clocks=vec![vec![];2];
    let start=Instant::now();
    for part in candidates.iter().step_by(step).take(n).copied().collect::<Vec<_>>().chunks(48) {
        let mut batch=vec![];
        for &(i,p) in part {
            let tag=files[i].read(p).unwrap().unwrap().nbt(Limits::default()).unwrap();
            if let Some(Tag::String(status))=tag.tag.get("Status")
                && status.to_string_lossy().ends_with("full") {batch.push(tag);}
        }
        if batch.is_empty() {continue}
        count+=batch.len();
        for j in [0,1,1,0] {
            let run=|k:usize| {
                let decode=if k==0 {old::decode_lod_surfaces} else {new::decode_lod_surfaces};
                let mut got=vec![];
                let mut times=vec![];
                for tag in &batch {
                    let t=Instant::now();
                    let grid=decode(tag,&assets,&biomes,layout,true).unwrap();
                    times.push(t.elapsed().as_nanos() as u64);
                    got.push(grid);
                }
                (times,got)
            };
            let (ta,a)=run(j);
            let (tb,b)=run(1-j);
            for (x,y) in a.iter().zip(&b) {
                for (k,(c,d)) in x.iter().zip(y.iter()).enumerate() {
                    assert_eq!(c,d,"mismatch in chunk group ending {count} at column {k}");
                    spans+=c.spans.len();
                }
            }
            clocks[j].extend(ta);
            clocks[1-j].extend(tb);
        }
    }
    println!("available {} selected {n} full {count} verified {} columns {spans} spans wall {:.3}s",candidates.len(),count*4*256,start.elapsed().as_secs_f64());
    assert!(count>n/4);
    for (label,times) in ["before","after"].into_iter().zip(&mut clocks) {
        times.sort_unstable();
        let q=|k:usize| times[k*(times.len()-1)/100] as f64/1e3;
        println!("{label} n={} total_ms={:.2} p50us={:.3} p90us={:.3} p99us={:.3}",times.len(),times.iter().sum::<u64>() as f64/1e6,q(50),q(90),q(99));
    }
}
