// Whole-batch simulation on the current full plan, using true raster pixel
// counts solely to score scheduling policies, never to choose a batch.
#[test]
fn decor_order() {
    use std::collections::BTreeMap;
    let input=std::fs::read_to_string(std::path::PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").unwrap()).parent().unwrap().join("results/projected-counts.txt")).unwrap();
    let mut f=input.split_whitespace();
    macro_rules! num { () => {f.next().unwrap().parse::<i32>().unwrap()} }
    let mut results=vec![[0.;8];30];
    let mut count=0.;
    while let Some(name)=f.next() {
        let camera=[num!(),num!()];
        let yaw=f.next().unwrap().parse::<f32>().unwrap();
        let pixels:Vec<_>=(0..num!()).map(|_|((num!(),num!()),num!())).collect();
        let view=ZoomAim::new((yaw/15.).round()*15.,70.,2.).unwrap();
        let mut p=Plan::new(camera,12,256);
        p.refine_focus(Focus::new(yaw,70.,[2560,1440]).unwrap(),256);
        let mut req=priority::Requests::default();
        req.look(Some(view));
        let batch=|(x,z):(i32,i32)|(x.div_euclid(8),z.div_euclid(8));
        let mut order=vec![];
        let mut cone=vec![];
        let mut panorama=vec![];
        let mut seam=vec![];
        let mut keys:Vec<_>=p.nodes.iter().filter(|key|key.level<=2&&!p.split.contains(key)).map(|&k|(req.detail_cost(k,camera),k)).collect();
        keys.sort_unstable();
        for (prio,k) in keys {
            let width=1<<k.level;
            for dz in 0..width {for dx in 0..width {
                let x=k.x*width+dx;
                let z=k.z*width+dz;
                let d=[x*16+8-camera[0],z*16+8-camera[1]];
                let distance=d[0]*d[0]+d[1]*d[1];
                let key=TileKey{x,z,level:0};
                let b=batch((x,z));
                let gap=|v:i32| (v.abs()-1).max(0).pow(2);
                if gap(x-camera[0].div_euclid(16))+gap(z-camera[1].div_euclid(16))<144 {continue;}
                order.push((prio,b,distance,i64::from(distance)*if view.covers(key,camera){1}else{4},(x,z)));
                if distance<(32*16i32).pow(2){
                    panorama.push((b,1));
                    if distance<(17*16i32).pow(2){seam.push((b,1));}
                }
                if view.covers(key,camera){cone.push((b,1));}
            }}
        }
        let actual:Vec<_>=pixels.into_iter().map(|(k,n)|(batch(k),n)).collect();
        count+=1.;
        for mode in 0..results.len(){
            let mut at=FxHashMap::default();
            let mut seq=0;
            let mut windows=String::new();
            let mut cursor=0;
            loop{
                while cursor<order.len() && at.contains_key(&order[cursor].1){cursor+=1;}
                if cursor==order.len(){break}
                let mut wanted:Vec<_>=order[cursor..].iter().filter(|o|!at.contains_key(&o.1)).take(512).copied().collect();
                if mode==0 {wanted.sort_unstable_by_key(|o|(o.2,o.4))}
                else if mode<9 && mode!=1 {wanted.sort_unstable_by_key(|o|(o.3,o.4))}
                else if mode>=21{
                    wanted.sort_unstable_by_key(|o|{
                        let d=i64::from(o.2);
                        let weight=if o.3==d{4}else{9+(mode-21) as i64};
                        (d*weight,o.4)
                    });
                }
                else if mode>=9 {
                    wanted.sort_unstable_by_key(|o|{
                        let d=i64::from(o.2);
                        let behind=o.3>d;
                        let penalty=if !behind{0}else{match (mode-9)/3 {
                            0=>d,
                            1=>3*(d-(16*16i64).pow(2)).max(0),
                            2=>2*(d-(15*16i64).pow(2)).max(0),
                            _=>(d-(17*16i64).pow(2)).max(0)
                        }};
                        (d+penalty,o.4)
                    })
                }
                let mut weight=BTreeMap::new();
                for (i,&(_,b,_,_,_)) in wanted.iter().enumerate(){
                    let n=i as i64;
                    let item=weight.entry(b).or_insert((n,0i64,0i64));
                    item.1+=1;
                    item.2+=(512-n).pow(if mode==8{2}else{1});
                }
                let mut list:Vec<_>=weight.into_iter().map(|(b,(n,num,w))|{
                    let value=match mode{0..=2|21..=29=>n,3=>n-num,4=>n-num*2,5=>n-num*4,6=>n-num*8,7..=8=>-w,_=>n-num*(mode as i64%3)};
                    (value,n,b)
                }).collect();
                list.sort_unstable();
                if mode==24 && std::env::var_os("APPA_DUMP_BATCHES").is_some() {
                    for &(_,_,(x,z)) in &list{ windows+=&format!("{} {} ",x*8,z*8); }
                    windows.push('\n');
                }
                for (_,_,b) in list.into_iter().take(5){
                    seq+=1;
                    assert!(at.insert(b,seq).is_none());
                }
            }
            let stats=|items:&Vec<((i32,i32),i32)>|{
                let mut ranked:Vec<_>=items.iter().map(|(b,n)|(at.get(b).copied().unwrap_or(0),f64::from(*n))).collect();
                ranked.sort_unstable_by_key(|r|r.0);
                let total:f64=ranked.iter().map(|r|r.1).sum();
                let mean:f64=ranked.iter().map(|r|f64::from(r.0)*r.1).sum::<f64>()/total;
                let quant=|p|{let mut cum=0.;for &(i,n) in &ranked {cum+=n;if cum>=total*p{return f64::from(i)}}unreachable!()};
                [mean,quant(0.5),quant(0.95),quant(1.)]
            };
            let m=stats(&actual);let az=stats(&panorama);
            if mode==24 && let Some(dir)=std::env::var_os("APPA_DUMP_BATCHES"){
                let mut list:Vec<_>=at.iter().map(|(&(x,z),&n)|(n,x*8,z*8)).collect();
                list.sort_unstable();
                let path=std::path::PathBuf::from(dir).join(format!("{name}-{count}.txt"));
                std::fs::write(path.with_extension("pending"),&windows).unwrap();
                std::fs::write(path,list.iter().map(|(_,x,z)|format!("{x} {z}\n")).collect::<String>()).unwrap();
            }
            let values=[m[0],m[1],m[2],m[3],stats(&seam)[2],az[0],az[2],stats(&cone)[0]];
            for (x,y) in results[mode].iter_mut().zip(values){*x+=y;}
            if name=="summit"{println!("summit mode={mode} {values:.2?} batches={seq}")}
        }
    }
    for (i,r) in results.iter().enumerate(){
        println!("mean mode={i} pixel mean median p95 worst seam95 panorama avg+95 cone avg {:.2?}",r.map(|x|x/count))
    }
}
