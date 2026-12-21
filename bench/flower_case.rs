fn main() {
    let res=PathBuf::from(env::args().nth(1).unwrap());
    let dim=env::args().nth(2).unwrap();
    let size=env::args().nth(3).unwrap().parse::<i32>().unwrap();
    let registry=Box::leak(Box::new(horizon_world::level::data::load_registry(&res).unwrap()));
    let data=GeneratorData::load(&res.join("worldgen"),registry).unwrap();
    let generator=OverworldGenerator::for_dimension(data,1234,"minecraft:normal",&dim).unwrap();
    let mut worker=generator.worker();
    let map:Vec<_>=(0..=u16::MAX).collect();
    let mut costs=[vec![],vec![]];
    let (mut verified,mut flowers)=(0u64,0u64);
    for origin in [(-56,4),(-49,10),(-42,8),(49,51)] {
        let _=decorated_batch(&mut worker,origin,size,None,None,&AtomicBool::new(false),|chunk|{
            let generate=|i| {
                let collect=if i==0 {old::columns} else {new::columns};
                time(||collect(chunk,&map,&dim))
            };
            let ((_,a,before),(_,b,after))=if verified%4==0 || verified%4==3{
                (generate(0),generate(1))
            }else{let r=generate(1);(generate(0),r)};
            costs[0].push(a);costs[1].push(b);
            for (c,(prev,current)) in before.iter().zip(after.iter()).enumerate() {
                assert_eq!(prev.surface,current.surface);
                assert_eq!(prev.spans.as_slice(),lod::body(current));
                let (cx,cz)=(chunk.position().x,chunk.position().z);
                let actual=prev.surface.filter(|s|s.water.is_none()).is_some_and(|surface|{
                    let state=chunk.terrain.block(cx*16+(c%16)as i32,surface.height,cz*16+(c/16)as i32);
                    registry.state(state).is_some_and(|s|lod::surface_flower(&s.name))
                });
                assert_eq!(current.spans.len(),prev.spans.len()+usize::from(actual));
                if current.spans.len()!=prev.spans.len() {
                    flowers+=1;
                    let plant=current.spans.last().unwrap();
                    let base=prev.surface.unwrap();
                    assert!(base.water.is_none());
                    assert_eq!(base.height,plant.min as i32);
                    let state=chunk.terrain.block(cx*16+(c%16)as i32,base.height,cz*16+(c/16)as i32);
                    assert_eq!(plant.state,state);
                    assert!(lod::surface_flower(&registry.state(state).unwrap().name));
                }else{assert_eq!(prev,current)}
            }
            verified+=1;
        }).unwrap();
    }
    let mut ratios=costs[0].iter().zip(costs[1].iter()).map(|(a,b)|*b as f64 / (*a).max(1)as f64).collect::<Vec<_>>();
    ratios.sort_by(f64::total_cmp);
    for v in &mut costs {v.sort_unstable();}
    println!("{dim}: {} columns, {flowers} real flowers, cycles {}->{} paired {:.4}",verified*256,costs[0][costs[0].len()/2],costs[1][costs[1].len()/2],ratios[ratios.len()/2]);
    if dim=="minecraft:overworld"{assert!(flowers>0)}
}
