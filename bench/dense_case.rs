// Two separate worlds with private structure caches, the same terrain halo
// implementation and alternating run order. Full proto chunks stay available
// for the untimed comparison so identical LOD output cannot hide side effects.
fn main() {
    let res=PathBuf::from(env::args().nth(1).unwrap());
    let dim=env::args().nth(2).unwrap();
    let batches=env::args().nth(3).unwrap().parse::<usize>().unwrap();
    let seed=env::args().nth(4).and_then(|n| n.parse().ok()).unwrap_or(1234);
    let registry=Box::leak(Box::new(horizon_world::level::data::load_registry(&res).unwrap()));
    let data=GeneratorData::load(&res.join("worldgen"),registry).unwrap();
    let build=||OverworldGenerator::for_dimension(data.clone(),seed,"minecraft:normal",&dim).unwrap();
    let mut workers=[build().worker(),build().worker()];
    let map:Vec<_>=(0..=u16::MAX).collect();
    let stores=[Halo::default(),Halo::default()];
    let mut count=0u64;
    let mut blocks=0u64;
    let mut starts=0usize;
    let mut totals=[(0u128,0u64,0u64);2];
    let origin=match dim.as_str(){
        "minecraft:overworld" => (32,48),
        "minecraft:the_end" => (-8,-8),
        _ => (-16,-8)
    };
    let route=[(0,0),(1,0),(1,1),(0,1),(-1,1),(-1,0),(-1,-1),(0,-1),(1,-1),(0,0),(200,200),(0,0)];
    let mut sums=[[0u64;4];2];
    for (i,(x,z)) in route.into_iter().take(batches).enumerate(){
        let key=(origin.0+x*BATCH,origin.1+z*BATCH);
        let mut results=vec![];
        let mut passes=vec![];
        for j in if i%4==0 || i%4==3 {[0usize,1]} else {[1,0]} {
            let worker=&mut workers[j];
            let stage=worker.stage_timings();
            let mut output=vec![];
            let baseline=cycles();
            let mark=|n|matches!(n,1|8|32|64);
            let mut stamps=vec![];
            let emit=|chunk:&ProtoChunk|{
                output.push((chunk.position(),new::columns(chunk,&map,&dim)));
                if mark(output.len()){stamps.push(cycles()-baseline);}
            };
            let (ns,c,chunks)=if j==0 {
                time(||reset_batch(worker,key,BATCH,None,Some(&stores[j]),&AtomicBool::new(false),emit).unwrap())
            }else{
                let (ns,c,slots)=time(||decorated_batch(worker,key,BATCH,None,Some(&stores[j]),&AtomicBool::new(false),emit).unwrap());
                let values=slots.into_iter().flatten().map(|chunk| {
                    let p=chunk.position();((p.x,p.z),chunk)
                }).collect();
                (ns,c,values)
            };
            assert_eq!(output.len(),64);
            assert_eq!(chunks.len(),144);
            let next=worker.stage_timings();
            let n=(next.chunks-stage.chunks) as u64;
            totals[j].0+=ns;
            totals[j].1+=c;
            totals[j].2+=n;
            for (k,&count) in stamps.iter().enumerate(){sums[j][k]+=count;}
            passes.push((j,n,(ns/1000000) as u64,c,stamps));
            results.push((output,chunks));
        }

        let (aa,ac)=&results[0];
        let (ba,bc)=&results[1];
        for ((p,a),(q,b)) in aa.iter().zip(ba.iter()) {
            assert_eq!(p,q);
            for (idx,(c,d)) in a.iter().zip(b.iter()).enumerate(){
                assert_eq!(c,d,"{dim} seed {seed} at {p:?} column {idx}");
                count+=1;
            }
        }
        for (k,a) in ac {
            let b=&bc[k];
            assert_eq!(a.structures(),b.structures(),"{k:?} structure references");
            assert_eq!(a.block_entities,b.block_entities,"{k:?} block entities");
            assert_eq!(a.entities,b.entities,"{k:?} entities");
            starts+=a.own_starts().len();
            let min=a.terrain.min_y();
            let max=min+a.terrain.height();
            for y in min..max {
                for z in 0..16 {
                    for x in 0..16 {
                        assert_eq!(a.block(x,y,z),b.block(x,y,z),"{dim} {key:?} {k:?} {x} {y} {z}");
                    }
                }
            }
            blocks+=u64::try_from(max-min).unwrap()*256;
        }

        println!("{dim} {i} {key:?} matched {passes:?}");
    }
    for (k,worker) in workers.iter().enumerate() {
        println!("{dim} {k} phases {:?}",worker.stage_timings());
    }
    println!("{dim} cycles cumulative before={:?} after={:?} ratio={:?}",sums[0],sums[1],std::array::from_fn::<_,4,_>(|i|sums[1][i] as f64/sums[0][i] as f64));
    println!("{dim} verified={count} blocks={blocks} starts={starts} before={:?} after={:?} cycles ratio={:.4} wall ratio={:.4}",totals[0],totals[1],
        totals[1].1 as f64/totals[0].1 as f64,totals[1].0 as f64/totals[0].0 as f64);
}
