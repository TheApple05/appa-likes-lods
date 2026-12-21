for i in 0..16384 {
        let ox=((i%32)as i32-16)as f32;
        let oz=(((i/32)%32)as i32-16)as f32;
        let oy=((i*137%384)as i32-64)as f32;
        let d=((i/113)%16)as f32/30.-0.25;
        let e=-((i/117)%16)as f32/75.;
        let h=(i%32+1)as f32;
        let q=std::array::from_fn(|j|{
            let r=j>=2;
            let b=j==1||j==2;
            let x=if r^(i&1!=0){0.95}else{0.05};
            let z=if r^(i&2!=0){0.95}else{0.05};
            let uv=[if r{1.}else{0.},if b{h}else{0.}];
            let light=if b{((i&15)as u16)<<4}else{240};
            TerrainVertex::tiled([(ox+x)+d,(oy+if b{0.}else{h})+e,(oz+z)-d],uv,0x8102,0x9acc3322,light)
        });
        if let Some(record)=pack(&q){
            records.push(record);
            expected.extend(bytemuck::cast::<_,[[u32;6];4]>(q));
        }
    }
    let models=records.iter().filter(|r|r[5]&3==3).count();
    assert!(models>8000);
    println!("crosses packed {models} of 16384 cases");
    for i in 0..4096 {
        let ox=(i%16) as f32;
        let oz=((i/16)%16) as f32;
        let oy=((i*131%384) as i32-64) as f32;
        let h=(i/8%32+1) as f32;
        let quad=std::array::from_fn(|j|{
            let right=j>=2;
            let foot=matches!(j,1|2);
            let u=if right^(i&1!=0){1.}else{0.};
            let p=if i&2==0{0.25}else{0.75};
            let [x,z]=if i&4==0{[p,u]}else{[u,p]};
            TerrainVertex::tiled([ox+x,oy+if foot{0.}else{h},oz+z],[if right{1.}else{0.},if foot{h}else{0.}],
                0x72,0x8a33_7744,if foot{((i&15)as u16)<<4}else{240})
        });
        let packed=pack(&quad).unwrap();
        records.push(packed);
        expected.extend(bytemuck::cast::<_,[[u32;6];4]>(quad));
    }
