#[test]
fn compare_real_meshes(){
    use std::{fs,path::PathBuf};
    use horizon_core::fast_hash::FxHashSet;
    let root=PathBuf::from(std::env::var("APPA_LAB").unwrap());
    let registry=horizon_world::level::data::load_registry(&root.join("resources/26.3")).unwrap();
    let styles:Vec<_>=(0..65536u32).map(|i|{
        let Some(s)=registry.state(BlockStateId(i)) else{return (0,0,true)};
        let name=s.name.as_str();
        let fluid=match name{"minecraft:water"=>1,"minecraft:lava"=>2,_=>0};
        let layers=if name=="minecraft:snow" {s.properties.get("layers").and_then(|v|v.parse::<u8>().ok()).unwrap_or(8)}else{8};
        (fluid,8-layers,fluid==0 && layers==8 && !name.ends_with("_leaves"))
    }).collect();
    let target=root.join("results/range10-snow/game/saves/LodBench/dimensions/minecraft/overworld/data/horizon_far_terrain");
    let mut paths=fs::read_dir(target).unwrap().map(|e|e.unwrap().path()).filter(|p|p.extension().is_some_and(|e|e=="hlod")).collect::<Vec<_>>();
    paths.sort();
    let mut index=0usize;
    let step=std::env::var("APPA_STRIDE").ok().and_then(|v|v.parse::<usize>().ok()).unwrap_or(101);
    let mut stats=[vec![],vec![],vec![],vec![],vec![]];
    let mut vertices=0u64;
    let mut check=|category:usize,key:TileKey,columns:&[Column],seed:usize|{
        let mut cover=FxHashSet::default();
        if seed%2==0{cover.insert(((key.x<<key.level)-1,key.z<<key.level));}
        if key.level>0 && seed%7==0{cover.insert((key.x<<key.level,key.z<<key.level));}
        let neighbors=if seed%3==0{&columns[0..64]}else{&[]};
        let one=||time(||old::build(key,columns,neighbors,&cover,&styles,category!=1));
        let two=||time(||new::build(key,columns,neighbors,&cover,&styles,category!=1));
        let ((a,ca,left),(b,cb,right))=if seed%4==0 || seed%4==3{(one(),two())}else{let r=two();(one(),r)};
        for (u,v) in [(&left.solid,&right.solid),(&left.translucent,&right.translucent)]{
            let bytes=|s:&Vec<mesher::TerrainVertex>| bytemuck::cast_slice::<_,u8>(s).to_vec();
            assert!(bytes(u)==bytes(v),"vertex mismatch case {category} key {key:?}");
            vertices+=u.len() as u64;
        }
        stats[category].push((a,b,ca,cb));
    };
    for p in paths{
        let data=fs::read(&p).unwrap();
        let mut pos=16;
        while pos<data.len(){
            let id=&data[pos..pos+12];
            let size=u32::from_le_bytes(data[pos+12..pos+16].try_into().unwrap())as usize;
            if index%step==0 {
                let key=TileKey{x:i32::from_le_bytes(id[0..4].try_into().unwrap()),z:i32::from_le_bytes(id[4..8].try_into().unwrap()),level:0};
                let cols=record::unpack(id,&data[pos+16..pos+16+size],256).unwrap();
                check(0,key,&cols,index/step);
                check(1,key,&cols,index/step+1);
            }
            index+=1;
            pos+=16+size;
        }
    }
    for dim in 0..3 {
        for n in 0..100{
            let raw=fs::read(root.join(format!("raw1/{dim}-{n:03}.raw"))).unwrap();
            let cols=fixed::decode(&raw,256).unwrap();
            let level=(n%10)as u8;
            check(if level<2{2}else if level<6{3}else{4},TileKey{x:0,z:-1,level},&cols,n);
        }
    }
    println!("{vertices} vertices matched");
    for (i,s) in stats.iter().enumerate(){
        let mut ratios=s.iter().map(|p|p.3 as f64/p.2.max(1)as f64).collect::<Vec<_>>();
        ratios.sort_by(f64::total_cmp);
        let q=|mut v:Vec<u128>|{v.sort();(v[v.len()/2]/1000,v[v.len()*99/100]/1000)};
        println!("case {i} n={} median,p99 us {:?}->{:?} kcycles {:?}->{:?} paired={:.4}",s.len(),
            q(s.iter().map(|p|p.0).collect()),q(s.iter().map(|p|p.1).collect()),
            q(s.iter().map(|p|u128::from(p.2)).collect()),q(s.iter().map(|p|u128::from(p.3)).collect()),ratios[s.len()/2]);
    }
}
