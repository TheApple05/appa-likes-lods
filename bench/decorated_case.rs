fn main() {
    let res=PathBuf::from(env::args().nth(1).unwrap());
    let dim=env::args().nth(2).unwrap();
    let size=env::args().nth(3).unwrap().parse::<i32>().unwrap();
    let registry=Box::leak(Box::new(horizon_world::level::data::load_registry(&res).unwrap()));
    let data=GeneratorData::load(&res.join("worldgen"),registry).unwrap();
    let generator=OverworldGenerator::for_dimension(data,1234,"minecraft:normal",&dim).unwrap();
    let mut worker=generator.worker();
    let map:Vec<_>=(0..=u16::MAX).collect();
    let start=Instant::now();
    let mut times=vec![Vec::new();2];
    let mut costs=vec![Vec::new();2];
    let (mut checked,mut spans,mut nonempty)=(0,0,0);
    let origin=match dim.as_str() {
        "minecraft:overworld" => (49,51),
        "minecraft:the_end" => (-11, 2),
        _ => (-7, -3),
    };
    let chunks=decorated_batch(&mut worker,origin,size,None,&AtomicBool::new(false),|chunk|{
        for j in [0usize,1,1,0] {
            let run=|i:usize| {
                let collect=if i==0 {old::columns} else {new::columns};
                time(||collect(chunk,&map,&dim))
            };
            let (ta,ca,left)=run(j);
            let (tb,cb,right)=run(1-j);
            times[j].push(ta);times[1-j].push(tb);
            costs[j].push(ca);costs[1-j].push(cb);
            for (c,(a,b)) in left.iter().zip(right.iter()).enumerate() {
                assert_eq!(a,b,"mismatch at {:?} index {c}",chunk.position());
                checked+=1;
                spans+=a.spans.len();
                nonempty+=usize::from(a.surface.is_some());
            }
        }
    }).unwrap();
    assert_eq!(checked,(size*size*256*4) as usize);
    println!("{dim} generated={} targets={} checked={checked} surfaces={nonempty} spans={spans} wall={:.3}s",chunks.len(),size*size,start.elapsed().as_secs_f64());
    for (j,label) in ["before","after"].into_iter().enumerate() {
        times[j].sort_unstable();costs[j].sort_unstable();
        let mid=times[j].len()/2;
        let tail=(times[j].len()-1)*95/100;
        println!("{label} median={:.3}us p95={:.3}us median_cycles={} cycles={}",
            times[j][mid] as f64/1000.,times[j][tail] as f64/1000.,costs[j][mid],costs[j].iter().sum::<u64>());
    }
}
