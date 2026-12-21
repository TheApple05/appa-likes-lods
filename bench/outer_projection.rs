// Reuse actual 3D ray hits to evaluate the planner before running the game.
// Input masks from the independent saved chunk set, not Horizon.
#[test]
fn outer_projection() {
    let input=std::fs::read_to_string(std::path::PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").unwrap()).parent().unwrap().join("results/outer-counts.txt")).unwrap();
    let mut f=input.split_whitespace();
    macro_rules! num { () => {f.next().unwrap().parse::<i32>().unwrap()} }
    let saved:FxHashSet<_>=(0..num!()).map(|_|(num!(),num!())).collect();
    while let Some(name)=f.next(){
        let x=num!();let y=num!();let z=num!();
        let yaw=f.next().unwrap().parse::<f32>().unwrap();
        let pixels:Vec<_>=(0..num!()).map(|_|((num!(),num!()),num!())).collect();
        let camera=[x,z];
        let complete=|key:TileKey|{
            let side=1<<key.level;
            (0..side).all(|dz|(0..side).all(|dx|saved.contains(&(key.x*side+dx,key.z*side+dz))))
        };
        let partial=|key:TileKey|{
            let side=1<<key.level;
            (0..side).any(|dz|(0..side).any(|dx|saved.contains(&(key.x*side+dx,key.z*side+dz))))
        };
        for (mode,limit) in [(0,0),(0,3072),(1,3072),(2,512),(2,1536),(2,2048),(2,3072),(3,3072),(4,3072)] {
            let mut p=Plan::with_previous(camera,12,256,&Plan::default(),(y-320).max(0)/32*32,false,None);
            let mut focus=Focus::new(yaw,70.,[2560,1440]).unwrap();
            if mode<2 {focus.pixel=(1440.0/(2.0*35f32.to_radians().tan())).ceil() as i32;}
            p.refine_focus(focus,256);
            let known:FxHashMap<_,_>=p.nodes.iter().copied().filter(|k|k.level>=1&&k.level<=4&&!p.split.contains(k)&&(complete(*k)||(mode>0&&k.level<=mode.max(2)&&partial(*k)))).map(|k|{
                let mut m=[0u64;4];
                for i in 0..256 {
                    let column=((k.x<<k.level)+(((i as i32%16)<<k.level)/16),(k.z<<k.level)+(((i as i32/16)<<k.level)/16));
                    if saved.contains(&column){m[i/64]|=1<<(i%64);}
                }
                assert_ne!(m,[0;4]);
                (k,m)
            }).collect();
            let old=p.nodes.clone();
            let start=std::time::Instant::now();
            p.refine_saved(focus,256,&known,limit);
            let micros=start.elapsed().as_micros();
            if mode==0{assert!(p.nodes.difference(&old).all(|key|complete(*key)));}
            let mut extra=0;
            for &key in p.nodes.difference(&old).filter(|k|!p.split.contains(*k)&&k.level<=2){
                let mut parent=key;
                while !old.contains(&parent){parent=parent.parent();}
                if parent.level>2 && !p.saved_only(key) {
                    for dx in 0..(1<<key.level) {for dz in 0..(1<<key.level) {
                        extra+=usize::from(!saved.contains(&((key.x<<key.level)+dx,(key.z<<key.level)+dz)));
                    }}
                }
            }
            assert_eq!(extra,0);
            let mut next=Plan::with_previous(camera,12,256,&p,(y-320).max(0)/32*32,false,None);
            next.refine_focus(focus,256);
            assert!(next.nodes.difference(&old).all(|key|key.level>2 || complete(*key)), "refinement leaked into decoration");
            let mut h=[0;9];let mut absent=[0;9];
            for &(pos,n) in &pixels{
                let leaf=p.planned_leaf(pos).unwrap();
                h[leaf.level as usize]+=n;
                if !complete(leaf){absent[leaf.level as usize]+=n}
            }
            println!("outer {name} mode={mode} limit={limit} micros={micros} extra={extra} near={} leaves={} plus={} at-block={:.5} levels={:?} partial={:?}",p.by_level[0].len(),p.nodes.len()-p.split.len(),p.nodes.len()-old.len(), h[0] as f32/h.iter().sum::<i32>() as f32,&h[..5],&absent[..5]);
        }
    }
}
