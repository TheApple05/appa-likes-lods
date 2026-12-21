#[test]
fn observed_cutout_groups()->crate::Result<()>{
    let (context,facts)=test_context()?;
    let state=|name:&str|context.assets.registry.default_state(name).unwrap();
    let kinds=state_kinds(&facts);
    let mut mesher=mesh::Mesher::default();
    for name in ["short_grass","tall_grass","fern","dandelion","oxeye_daisy","sugar_cane","kelp_plant","seagrass","tall_seagrass","wildflowers","pink_petals","firefly_bush"]{
        let plant=state(&format!("minecraft:{name}"));
        let (mut count,mut packs,mut total,mut slots,mut samples)=(0u64,0u64,0u64,0u64,0usize);
        let mut widths=std::collections::BTreeMap::<[i32;3],usize>::new();
        let mut uv=std::collections::BTreeMap::<[u32;4],usize>::new();
        for (n,h) in [-48,-1,0,1,37,86,157,288].into_iter().enumerate(){
            let key=TileKey{x:n as i32*323-713,z:501-n as i32*788,level:0};
            let mut chunk=Chunk::empty(key.x,key.z);
            for i in 0..256 {
                let (x,z)=(i%16,i/16);
                chunk.set(x,h-1,z,state("minecraft:grass_block").0);
                chunk.set(x,h,z,plant.0);
            }
            let columns=summarize(&chunk,&kinds);
            let mesh=mesher.mesh(key,&columns.iter().map(|c|c.spans.as_slice()).collect::<Vec<_>>(),
                &FxHashSet::default(),None,&context,&std::array::from_fn(|_|Vec::new()),&[]);
            let packed=packed::layout(&mesh.solid);
            slots+=if packed.is_empty(){mesh.solid.len()}else{packed.len()} as u64;
            total+=(mesh.solid.len()/4)as u64;
            for q in mesh.solid.as_chunks::<4>().0 {
                let delta=[0,1,2].map(|j|(10000.*(q.iter().map(|v|v.pos[j]).fold(f32::NEG_INFINITY,f32::max)-q.iter().map(|v|v.pos[j]).fold(f32::INFINITY,f32::min))).round()as i32);
                if delta.contains(&0) && !((name=="seagrass" || name=="tall_seagrass") && delta[1]!=0 && (q[0].pos[0].fract()!=0. || q[0].pos[2].fract()!=0.)){continue}
                *widths.entry(delta).or_default()+=1;
                let raw=bytemuck::cast::<_,[[u32;6];4]>(*q);
                *uv.entry(raw.map(|v|v[3])).or_default()+=1;
                if samples<if name.contains("seagrass"){8}else{2} && n==5 {
                    samples+=1;
                    println!("{name} positions {:?} uv {:?}",q.map(|v|v.pos),raw.map(|v|v[3]));
                }
                count+=1;
                if let Some(r)=packed::pack(q){
                    assert_eq!(raw,bytemuck::cast::<_,[[u32;6];4]>(packed::corners(r).unwrap()));
                    packs+=1;
                }
            }
        }
        println!("{name}: {count} cutouts, {packs} packed, {total} quads {} bytes, widths {widths:?} uv {uv:?}",slots*24);
    }
    Ok(())
}
