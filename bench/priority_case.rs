// Identical final tile set, deterministic unit-work model of scheduler order.
// The camera cone and tile counts are not pixel or timing measurements.
#[test]
fn schedule_replay() {
    for radius in [64,128,256,512,1023,1024,1025,4096,65536,1<<22] {
        let mut table = vec![];
        let mut max_nodes=0;
        for (camera,yaw) in [([560,860],-90.0),([-1129,730],29.0),([29_999_860,-29_999_680],171.0)] {
            let plan=Plan::new(camera,12,radius);
            max_nodes=max_nodes.max(plan.nodes.len());
            let view=ZoomAim::new(yaw,70.,2.).unwrap();
            let near:FxHashMap<_,_>=plan.by_level[0].iter().filter(|k|k.reach(camera)<(12*16i64).pow(2)).map(|k|(*k,())).collect();
            let mut base:Vec<_>=wanted_tiles(&plan,&near,&FxHashSet::default(),camera).collect();
            base.sort();
            let mut queue=priority::Requests::default();
            queue.look(Some(view));
            for w in &base {queue.push(*w,camera)}
            let mut new=Vec::new();
            while let Some(w)=queue.pop(){new.push(w);queue.issued()}
            assert_eq!(base.len(),new.len());
            let measure=|order:&[Wanted]|{
                let at:FxHashMap<_,_>=order.iter().enumerate().map(|(i,w)|(w.key(),i+1)).collect();
                assert_eq!(at.len(),order.len());
                let mut visible=Vec::new();
                let mut resolved=Vec::new();
                for w in &base {
                    let k=w.key();
                    assert!(at.contains_key(&k));
                    if w.class==BACKDROP || !view.covers(k,camera) {continue}
                    let mut first=at[&k];
                    if let Some(v)=plan.backdrop(k).and_then(|key|at.get(&key)) {first=first.min(*v)}
                    visible.push(first);
                    resolved.push(at[&k]);
                }
                visible.sort();resolved.sort();
                [visible[visible.len()*95/100],resolved[resolved.len()*95/100],at.len()]
            };
            table.push((measure(&base),measure(&new)));
        }
        let mean=|n:usize,after:bool|table.iter().map(|(a,b)|if after{b[n]}else{a[n]}).sum::<usize>()/table.len();
        println!("radius={radius} max_nodes={max_nodes} mean_jobs={} backdrop95={} -> {} leaf95={} -> {}",mean(2,false),mean(0,false),mean(0,true),mean(1,false),mean(1,true));
    }
}
