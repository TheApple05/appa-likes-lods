// Prefix from grid_interleaved.rs supplies the worker constructor and Windows timer.
use horizon_core::position::ChunkPos;
use std::collections::BTreeMap;

macro_rules! make_region {
    ($source:ident,$worker:expr,$key:expr,$n:expr) => {{
        let worker=&mut $worker;
        worker.forget_structure_starts();
        let mut chunks=BTreeMap::new();
        let mut stats=(0u64,0u64,0u64,0u64,0u64,0u64);
        let (x0,z0)=$key;
        let n=$n;
        for (x,z) in $source::worldgen::decoration_order::vanilla_order((x0+n/2,z0+n/2),n/2)
            .into_iter().filter(|&(x,z)|x>=x0-1&&x<=x0+n&&z>=z0-1&&z<=z0+n) {
            for dx in -1..=1 {for dz in -1..=1{
                let p=(x+dx,z+dz);
                if let std::collections::btree_map::Entry::Vacant(e)=chunks.entry(p) {
                    let last=worker.stage_timings();
                    let (t,c,chunk)=time(|| worker.generate_proto(ChunkPos::new(p.0,p.1)).unwrap());
                    let current=worker.stage_timings();
                    stats.0+=c;
                    stats.1+=t as u64;
                    stats.2+=(current.noise-last.noise).as_nanos() as u64;
                    stats.3+=(current.structures-last.structures).as_nanos() as u64;
                    stats.4+=(current.biomes-last.biomes).as_nanos() as u64;
                    stats.5+=(current.carvers-last.carvers).as_nanos() as u64;
                    e.insert(chunk);
                }
            }}
            let mut region=std::array::from_fn(|i|chunks.remove(&(x+i as i32%3-1,z+i as i32/3-1)).unwrap());
            worker.decorate(&mut region).unwrap();
            for chunk in region {
                let p=chunk.position();
                chunks.insert((p.x,p.z),chunk);
            }
        }
        assert_eq!(chunks.len(),((n+4)*(n+4)) as usize);
        (stats,chunks)
    }}
}

fn compare(a:&before::worldgen::generator::ProtoChunk,b:&after::worldgen::generator::ProtoChunk)->(u64,usize) {
    let k=a.position();
    assert_eq!(k,b.position());
    assert_eq!(a.block_entities,b.block_entities,"block entities {k:?}");
    assert_eq!(a.entities,b.entities,"entities {k:?}");
    assert_eq!(a.saved_root,b.saved_root);
    assert_eq!(a.is_decorated(),b.is_decorated());
    assert_eq!(a.structures(),b.structures(),"structures {k:?}");
    assert!(a.noise_biome_sections().map(|s|s.map(|v|v.0)).eq(b.noise_biome_sections().map(|s|s.map(|v|v.0))),"biomes {k:?}");
    let (ta,tb)=(&a.terrain,&b.terrain);
    assert_eq!(ta.postprocessing(),tb.postprocessing(),"fluid postprocessing {k:?}");
    assert_eq!(ta.fluid_ticks().pack(0),tb.fluid_ticks().pack(0),"fluid ticks {k:?}");
    assert_eq!(ta.block_ticks().pack(0),tb.block_ticks().pack(0),"block ticks {k:?}");
    for (ka,kb) in before::heightmap::HeightmapType::ALL.into_iter().zip(after::heightmap::HeightmapType::ALL) {
        assert_eq!(ta.heightmap(ka).map(|m|m.raw_data()),tb.heightmap(kb).map(|m|m.raw_data()),"heightmap {k:?} {ka:?}");
    }
    assert_eq!((ta.min_y(),ta.height()),(tb.min_y(),tb.height()));
    let(mut sa,mut sb)=([0u32;4096],[0u32;4096]);
    for y in (ta.min_y()..ta.min_y()+ta.height()).step_by(16) {
        assert!(ta.section_states(y,&mut sa)&&tb.section_states(y,&mut sb));
        if let Some(i)=sa.iter().zip(&sb).position(|(a,b)|a!=b){
            panic!("block mismatch {:?} {} {} {} before={} after={}",k,i%16,y+(i/256)as i32,(i%256)/16,sa[i],sb[i]);
        }
    }
    (ta.height() as u64*256,ta.postprocessing().iter().map(Vec::len).sum())
}

fn main(){
    let mut args=env::args().skip(1);
    let res=PathBuf::from(args.next().unwrap());
    let dim=args.next().unwrap();
    let seed=args.next().unwrap().parse::<i64>().unwrap();
    let n=args.next().unwrap().parse::<i32>().unwrap();
    let count=args.next().unwrap().parse::<usize>().unwrap();
    let mut a=worker!(before,res,seed,dim);
    let mut b=worker!(after,res,seed,dim);
    let origin=match dim.as_str() {
        "minecraft:overworld"=>(32,48),
        "minecraft:the_end"=>(-8,-8),
        _=>(-16,-8),
    };
    let mut log=BufWriter::new(std::io::stdout().lock());
    writeln!(log,"x,z,order,chunks,blocks,post,old_cycles,new_cycles,old_ns,new_ns,old_noise,new_noise,old_struct,new_struct,old_biome,new_biome,old_carve,new_carve").unwrap();
    let route=[(0,0),(1,0),(1,1),(0,1),(-1,1),(-1,0),(7,-13),(-109,31),(0,-1),(-9,-21),(200,200),(0,0),(-1000,2021),(1874980/n,-1874980/n),(-81,-67),(6,4)];
    assert!(count<=route.len());
    for (i,(x,z)) in route.into_iter().take(count).enumerate() {
        let key=(origin.0+n*x,origin.1+n*z);
        let first=(i%4==0||i%4==3)^(seed&1!=0);
        let ((s,ca),(t,cb))=if first {
            (make_region!(before,a,key,n),make_region!(after,b,key,n))
        }else{
            let right=make_region!(after,b,key,n);
            (make_region!(before,a,key,n),right)
        };
        let (mut blocks,mut post)=(0u64,0usize);
        for (k,a) in &ca {
            let (c,p)=compare(a,&cb[k]);
            blocks+=c;
            post+=p;
        }
        writeln!(log,"{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",key.0,key.1,u8::from(first),ca.len(),blocks,post,s.0,t.0,s.1,t.1,s.2,t.2,s.3,t.3,s.4,t.4,s.5,t.5).unwrap();
        log.flush().unwrap();
    }
}
