fn main() {
    fn require_worker_safe<T:Send+Sync>() {}
    require_worker_safe::<Halo>();
    let res=PathBuf::from(env::args().nth(1).unwrap());
    let dim=env::args().nth(2).unwrap();
    let batches=env::args().nth(3).unwrap().parse::<usize>().unwrap();
    let seed=env::args().nth(4).and_then(|n| n.parse().ok()).unwrap_or(1234);
    let registry=Box::leak(Box::new(horizon_world::level::data::load_registry(&res).unwrap()));
    let data=GeneratorData::load(&res.join("worldgen"),registry).unwrap();
    let build=||OverworldGenerator::for_dimension(data.clone(),seed,"minecraft:normal",&dim).unwrap();
    let mut workers=[build().worker(),build().worker()];
    let map:Vec<_>=(0..=u16::MAX).collect();
    let store=Halo::default();
    let mut count=0;
    let mut totals=[(0u128,0u64,0u64);2];
    let origin=match dim.as_str(){
        "minecraft:overworld" => (32,48),
        "minecraft:the_end" => (-8,-8),
        _ => (-16,-8)
    };
    for (i,(x,z)) in [(0,0),(1,0),(1,1),(0,1),(-1,1),(-1,0),(-1,-1),(0,-1),(1,-1),(0,0)].into_iter().take(batches).enumerate(){
        let key=(origin.0+x*BATCH,origin.1+z*BATCH);
        let mut results=Vec::new();
        let mut passes=vec![];
        for j in if i%4==0||i%4==3 {[0usize,1]}else{[1,0]} {
            let worker=&mut workers[j];
            let stage=worker.stage_timings();
            let mut output=vec![];
            let (ns,c,chunks)=time(||decorated_batch(worker,key,BATCH,None,(j==1).then_some(&store),&AtomicBool::new(false),|chunk|{
                let p=chunk.position();
                output.push((p,new::columns(chunk,&map,&dim)));
            }).unwrap());
            assert_eq!(output.len(),64);
            assert_eq!(chunks.len(),144);
            drop(chunks);
            let next=worker.stage_timings();
            let n=(next.chunks-stage.chunks) as u64;
            totals[j].0+=ns;
            totals[j].1+=c;
            totals[j].2+=n;
            passes.push((j,n,(ns/1000000) as u64,c));
            results.push(output);
        }
        for ((p,a),(q,b)) in results[0].iter().zip(results[1].iter()) {
            assert_eq!(p,q);
            for (idx,(c,d)) in a.iter().zip(b.iter()).enumerate(){
                assert_eq!(c,d,"{dim} seed {seed} at {p:?} column {idx}");
                count+=1;
            }
        }
        let (live,bytes)=store.summary();
        assert!(live<=512 && bytes<=32<<20);
        println!("{dim} {i} {key:?} matched {passes:?} retained={live} bytes={bytes}");
    }
    let stats=workers[0].stage_timings();
    println!("{dim} phases {stats:?}");
    println!("{dim} verified={count} before={:?} after={:?} cycles ratio={:.4} wall ratio={:.4}",totals[0],totals[1],
        totals[1].1 as f64/totals[0].1 as f64,totals[1].0 as f64/totals[0].0 as f64);
}
