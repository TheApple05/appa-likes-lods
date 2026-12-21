/// Check live game records from a completed old build without touching the world.
fn legacy(v:&str, root:&Path, count:usize)->Result<(),Error>{
    let bake=v=="grid";
    let dir=root.join(if bake {"horizon_lod"}else{"data/horizon_far_terrain"});
    let ext=if bake {"bin"}else{"hlod"};
    let mut files=fs::read_dir(&dir)?.map(|e| e.map(|e|e.path())).collect::<Result<Vec<_>,_>>()?;
    files.sort();
    let mut n=0usize;
    let mut before=0usize;
    let mut after=[0usize;3];
    let mut encode:[Vec<u128>;3]=Default::default();
    let mut decode:[Vec<u128>;3]=Default::default();
    let mut old=Vec::new();
    let mut hash=0xcbf29ce484222325u64;
    let mut totals=[0usize;3];
    for file in files {
        if !file.extension().is_some_and(|e|e==ext){continue;}
        let bytes=fs::read(&file)?;
        let mut b=bytes.as_slice();
        if !bake {
            assert_eq!(&b[..8],b"HLOD\x01\0\0\0");
            b=&b[16..];
            before+=16;
            for total in &mut after{*total+=16;}
        }
        let integer=|bytes:&[u8]| u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        while !b.is_empty(){
            let mut key=[0u8;15];
            let id=if bake{
                key.copy_from_slice(&b[4..19]);&key[..]
            } else {
                key[..8].copy_from_slice(&b[..8]); &key[..12]
            };
            let (prefix,size)=if bake {(19,integer(b)+4)}else{(12,integer(&b[8..])+12)};
            assert!(size<=b.len()&&prefix<size);
            let packed=&b[prefix..size];
            before+=size;
            let now=Instant::now();
            let mut raw=Vec::new();
            if bake {
                flate2::read::ZlibDecoder::new(packed).take(16<<20).read_to_end(&mut raw)?;
            }else{
                raw.extend_from_slice(&256u32.to_le_bytes());
                DeflateDecoder::new(packed).take(16<<20).read_to_end(&mut raw)?;
            }
            let source=fixed::decode(&raw,256).unwrap();
            old.push(now.elapsed().as_nanos());
            assert_eq!(fixed::encode(&source).unwrap(),raw);
            for byte in raw {hash=(hash^byte as u64).wrapping_mul(0x100000001b3);}
            for (i,level) in [1,3,6].into_iter().enumerate(){
                let now=Instant::now();
                let coded=record::pack(id,&source,Compression::new(level)).unwrap();
                encode[i].push(now.elapsed().as_nanos());
                after[i]+=coded.len()+if bake {19}else{16};
                let now=Instant::now();
                let cols=record::unpack(id,&coded,256).unwrap();
                decode[i].push(now.elapsed().as_nanos());
                assert!(source==cols);
                totals[i]+=1;
            }
            n+=1;
            b=&b[size..];
            if n>=count{break;}
        }
        if n>=count{break;}
    }
    old.sort_unstable();
    assert!(n>0 && totals==[n;3]);
    println!("source={v} records={n} original={before} decode_ns={} hash={hash:016x}",old[n/2]);
    for (i,level) in [1,3,6].into_iter().enumerate(){
        encode[i].sort_unstable(); decode[i].sort_unstable();
        println!("level={level} bytes={} encode_ns={} decode_ns={} decode_p99_ns={} exact",after[i],encode[i][n/2],decode[i][n/2],decode[i][n*99/100]);
    }
    Ok(())
}
