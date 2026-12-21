// For each column visible in a real camera, find when a fallback and a leaf
// would be available. Ranks are equal-cost requests and exclude mesh time.
#[test]
fn projected_order(){
    let text=std::fs::read_to_string(std::path::PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").unwrap()).parent().unwrap().join("results/projected-counts.txt")).unwrap();
    let mut fields=text.split_whitespace();
    let mut stats=[[0.0;7];21];
    let mut n=0.;
    while let Some(name)=fields.next(){
        let camera:[i32;2]=std::array::from_fn(|_|fields.next().unwrap().parse().unwrap());
        let yaw:f32=fields.next().unwrap().parse().unwrap();
        let count:usize=fields.next().unwrap().parse().unwrap();
        let pixels:Vec<[i32;3]>=(0..count).map(|_|std::array::from_fn(|_|fields.next().unwrap().parse().unwrap())).collect();
        let sum:f64=pixels.iter().map(|p|f64::from(p[2])).sum();
        let mut plan=Plan::new(camera,12,256);
        plan.refine_focus(Focus::new(yaw,70.,[2560,1440]).unwrap(),256);
        let view=ZoomAim::new((yaw/15.).round()*15.,70.,2.).unwrap();
        let near:FxHashMap<_,_>=plan.by_level[0].iter().filter(|k|k.reach(camera)<(12*16i64).pow(2)).map(|k|(*k,())).collect();
        let base:Vec<_>=wanted_tiles(&plan,&near,&FxHashSet::default(),camera).collect();
        let exposed=base.iter().filter(|w|w.class==REST && plan.backdrop(w.key()).is_none()).count();
        let cover:FxHashSet<_>=base.iter().filter(|w|w.class==BACKDROP).map(|w|w.key()).collect();
        let overlap=cover.iter().filter(|k|cover.contains(&k.parent())||cover.contains(&k.parent().parent())).count();
        println!("scene={name} n={} exposed={exposed} overlap={overlap}/{}",base.len(),cover.len());
        n+=1.;
        for mode in 0..21{
            let mut slots:[Vec<Wanted>;2]=[vec![],vec![]];
            let mut queue=priority::Requests::default();
            queue.look(Some(view));
            for &w in &base{
                queue.push(w,camera);
                let k=w.key();
                let reach=k.reach(camera) as f64;
                let size=f64::from(k.size());
                let d=reach.sqrt()+size*0.5;
                let mut pri=w;
                let no_parent=w.class==REST && plan.backdrop(k).is_none();
                if no_parent && mode>=4 {pri.class=SEAM}
                if pri.class==BACKDROP{
                    if mode>=15 && k.level >= [1,2,3,4,5,3][mode-15] && cover.contains(&k.parent()) {
                        pri.class=REST;
                    }
                    let score=match mode {
                        1=>d*d/size/size,
                        2|4=>d*d/size,
                        3|5=>d*d,
                        6=>d*d/(size*size.sqrt()),
                        7=>d*d/(size.sqrt()),
                        8=>if k.level<=1 {0.}else{d*d/size/size},
                        9=>d*d/size.max(128.).powi(2),
                        10=>d*d/size.max(256.).powi(2),
                        11=>d*d/size.max(192.).powi(2),
                        12=>d*d/size.max(384.).powi(2),
                        13=>d*d/size.max(512.).powi(2),
                        20=>d*d/(size*size+128f64.powi(2)),
                        _=>d*d/(size*size+256f64.powi(2)),
                    };
                    pri.distance=(1024.*score)as i64;
                }else if pri.class==REST {
                    pri.distance=(1024.*d*d/size)as i64;
                }
                slots[usize::from(view.covers(k,camera))].push(pri);
            }
            for bucket in &mut slots {bucket.sort_unstable_by(|a,b|b.cmp(a))}
            let mut at=FxHashMap::default();
            for i in 1..=base.len(){
                let w=if mode==0 {let w=queue.pop().unwrap();queue.issued();w}else{
                    let slot=usize::from(i%4!=0);
                    slots[slot].pop().or_else(||slots[1-slot].pop()).unwrap()
                };
                assert!(at.insert(w.key(),i).is_none());
            }
            let mut jobs:Vec<(usize,f64)>=Vec::new();
            let mut leaf_jobs=Vec::new();
            let mut mean=0.;
            for [x,z,c] in &pixels{
                let k=plan.planned_leaf((*x,*z)).unwrap();
                let leaf=at.get(&k).copied().unwrap_or(0);
                let mut first=leaf;
                let mut a=k;
                for _ in 0..6{
                    a=a.parent();
                    if let Some(&j)=at.get(&a){first=first.min(j);}
                }
                let weight=f64::from(*c)/sum;
                mean+=weight*first as f64;
                jobs.push((first,weight));leaf_jobs.push((leaf,weight));
            }
            let quantile=|v:&mut Vec<(usize,f64)>,frac:f64|{
                v.sort_unstable_by_key(|e|e.0);
                let mut c=0.;
                for &(j,w) in v.iter(){c+=w;if c+1e-8>=frac{return j as f64}}
                unreachable!()
            };
            let mut horizon:Vec<usize>=base.iter().filter(|w|w.class==BACKDROP && w.level>=5 && view.covers(w.key(),camera)).map(|w|{
                let k=w.key();
                let mut pos=at[&k];
                let mut a=k;
                for _ in 0..4{
                    a=a.parent();
                    if let Some(&j)=at.get(&a){pos=pos.min(j);}
                }
                pos
            }).collect();
            horizon.sort_unstable();
            let h=horizon[horizon.len()*95/100];
            let m=[mean,quantile(&mut jobs,0.5),quantile(&mut jobs,0.95),quantile(&mut jobs,0.99),quantile(&mut jobs,1.),quantile(&mut leaf_jobs,0.95),h as f64];
            for (sum,j) in stats[mode].iter_mut().zip(m){*sum+=j;}
            if name=="summit"{
                println!("summit mode={mode}: {:.0?} target={}",m,at[&TileKey{x:25,z:26,level:1}]);
            }
        }
    }
    for (i,v) in stats.into_iter().enumerate(){
        println!("mean mode={i} first,50,95,99,100,leaf95,outer95: {:.1?}",v.map(|j|j/n))
    }
}
