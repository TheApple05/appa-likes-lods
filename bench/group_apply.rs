fn scheduler(tile:TileKey, n:usize, inputs:&[ReducedColumns]) -> Lod {
    let mut lod=Lod::scheduler_for_test();
    let mut at=tile;
    while at.level<=4 {
        Arc::make_mut(&mut lod.plan.nodes).insert(at);
        if at.level>tile.level {Arc::make_mut(&mut lod.plan.split).insert(at);}
        lod.ready.insert(at,TileColumns::empty());
        lod.active.insert(at);
        lod.shown_version.insert(at,11);
        lod.sync_sample(at);
        at=at.parent();
    }
    for (x,z) in [(1,0),(-1,0),(0,-1),(0,1)] {
        let key=TileKey{x:tile.x+x,z:tile.z+z,level:tile.level};
        Arc::make_mut(&mut lod.plan.nodes).insert(key);
        lod.active.insert(key);
        lod.ready.insert(key,TileColumns::empty());
        lod.sync_sample(key);
    }
    let span=1i32<<tile.level;
    for (i,item) in inputs[..n].iter().enumerate(){
        let chunk=(tile.x*span+i as i32%span,tile.z*span+i as i32/span);
        lod.detail_backlog.push_back(Summary::Detail(chunk,item.clone(),0));
    }
    lod
}

fn run(lod:&mut Lod,group:bool) -> (u128,u64,usize){
    time(||{
        if group && lod.detail_backlog.len()>1 {
            assert!(lod.apply_detail_group());
            assert!(lod.detail_backlog.is_empty());
        }else{
            while let Some(summary)=lod.detail_backlog.pop_front(){
                let Summary::Detail(key,data,_)=summary else {unreachable!()};
                if group {lod.apply_detail(key,&data)}else{lod.apply_previous(key,&data)};
            }
        }
        std::hint::black_box(lod.dirty.len())
    })
}

#[test]
fn compare_batches(){
    let root=std::path::PathBuf::from(std::env::var("CARGO_TARGET_DIR").unwrap());
    let store=root.parent().unwrap().join("results/range10-snow/game/saves/LodBench/dimensions/minecraft/overworld/data/horizon_far_terrain");
    let mut paths=std::fs::read_dir(store).unwrap().map(|e|e.unwrap().path()).filter(|p|p.extension().is_some_and(|e|e=="hlod")).collect::<Vec<_>>();
    paths.sort();
    let mut selected=vec![];
    let mut index=0usize;
    let modes=[(0,1),(1,1),(1,2),(1,4),(2,1),(2,4),(2,8),(2,16)];
    let mut samples:Vec<Vec<_>>=modes.iter().map(|_|vec![]).collect();
    let mut pair=0;
    for path in paths{
        let file=std::fs::read(path).unwrap();
        let mut pos=16;
        while pos<file.len() {
            let len=u32::from_le_bytes(file[pos+12..pos+16].try_into().unwrap())as usize;
            index+=1;
            if index%19==0{
                let cols=record::unpack(&file[pos..pos+12],&file[pos+16..pos+16+len],256).unwrap();
                selected.push(ReducedColumns::new(Arc::new(cols.try_into().unwrap())).warm(15));
            }
            pos+=16+len;
            if selected.len()!=16{continue}
            for (id,&(level,count)) in modes.iter().enumerate(){
                let tile=TileKey{x:pair%17-8,z:pair%13-6,level};
                let mut a=scheduler(tile,count,&selected);
                let mut b=scheduler(tile,count,&selected);
                let ((x,cx,da),(y,cy,db))=if (pair+id as i32)%4<2{
                    (run(&mut a,false),run(&mut b,true))
                }else{
                    let v=run(&mut b,true);(run(&mut a,false),v)
                };
                assert_eq!(da,db);
                assert_eq!(a.ready,b.ready);
                assert_eq!(a.detail_masks,b.detail_masks);
                assert!(a.dirty.keys().all(|k|b.dirty.contains_key(k)));
                samples[id].push((x,y,cx as u128,cy as u128));
            }
            selected.clear();
            pair+=1;
        }
    }
    assert!(pair>64);
    for (i,rows) in samples.iter().enumerate(){
        let quant=|v:Vec<u128>|{let mut a=v;a.sort_unstable();(a[a.len()/2],a[a.len()*99/100])};
        let a=quant(rows.iter().map(|r|r.0).collect());let b=quant(rows.iter().map(|r|r.1).collect());
        let c=quant(rows.iter().map(|r|r.2).collect());let d=quant(rows.iter().map(|r|r.3).collect());
        let ratio=quant(rows.iter().map(|r|r.3*1000/r.2.max(1)).collect());
        println!("level {} count {} pairs {} ns {a:?} -> {b:?} cycles {c:?} -> {d:?} paired={:.3}",modes[i].0,modes[i].1,rows.len(),ratio.0 as f64/1000.);
    }
}
