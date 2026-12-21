// Decouple span attributes without changing any numeric value in a legacy summary.
fn vread(b:&mut &[u8])->u32 {
    let mut n=0;
    for shift in (0..35).step_by(7) {
        let (&v,rest)=b.split_first().unwrap(); *b=rest;
        n|=((v&127) as u32)<<shift;
        if v<128 {return n;}
    }
    panic!("bad varint")
}
fn split_summary(body:&[u8], mode:usize)->Vec<u8>{
    if mode==0 || body[8]==0 {return body.to_vec();}
    let mut input=&body[9..];
    let palette=vread(&mut input);
    for _ in 0..palette*3 {vread(&mut input);}
    let mut result=body[..body.len()-input.len()].to_vec();
    let mut fields:[Vec<u8>;4]=Default::default();
    for _ in 0..85 {
        let n=vread(&mut input);
        var(&mut fields[0],n);
        for _ in 0..n {
            let gap=vread(&mut input);let h=vread(&mut input);let mat=vread(&mut input);
            var(&mut fields[1],gap);
            var(&mut fields[if mode==1 {1} else {2}],h);
            var(&mut fields[if mode==1 || mode==3 {0} else {3}],mat);
        }
    }
    assert!(input.is_empty());
    for f in &fields[0..3]{var(&mut result,f.len() as u32)}
    for f in &fields {result.extend_from_slice(f)}
    result
}
fn join_summary(body:&[u8],mode:usize)->Vec<u8>{
    if mode==0||body[8]==0{return body.to_vec();}
    let mut input=&body[9..];
    let palette=vread(&mut input);
    for _ in 0..palette*3{vread(&mut input);}
    let mut out=body[..body.len()-input.len()].to_vec();
    let sizes=[vread(&mut input),vread(&mut input),vread(&mut input)];
    let (mut cols,input)=input.split_at(sizes[0] as usize);
    let (mut gaps,input)=input.split_at(sizes[1] as usize);
    let (mut heights,mut materials)=input.split_at(sizes[2] as usize);
    for _ in 0..85 {
        let n=vread(&mut cols);
        var(&mut out,n);
        for _ in 0..n {
            var(&mut out,vread(&mut gaps));
            var(&mut out,vread(if mode==1 {&mut gaps} else {&mut heights}));
            var(&mut out,vread(if mode==1||mode==3 {&mut cols} else {&mut materials}));
        }
    }
    assert!(cols.is_empty() && gaps.is_empty() && heights.is_empty() && materials.is_empty());
    out
}
fn split_bench(records:&[(i32,i32,u32,&[u8])]) {
    for mode in 0..4 {
        let prepared=records.iter().map(|x| split_summary(x.3,mode)).collect::<Vec<_>>();
        for level in [1,3,6,12,13]{
            let mut sizes=0;
            let mut writes=Vec::new();
            let mut reads=Vec::new();
            for (i,raw) in prepared.iter().enumerate(){
                let start=Instant::now();
                let data=match level {
                    12=>lz4_flex::compress_prepend_size(raw),
                    13=>ruzstd::encoding::compress_to_vec(raw.as_slice(),ruzstd::encoding::CompressionLevel::Fastest),
                    _=>{let mut e=DeflateEncoder::new(Vec::new(),Compression::new(level));e.write_all(raw).unwrap();e.finish().unwrap()}
                };
                writes.push(start.elapsed().as_nanos());
                sizes+=data.len()+16+4;
                let start=Instant::now();
                let dec=match level {
                    12=>lz4_flex::decompress_size_prepended(&data).unwrap(),
                    13=>{let mut d=ruzstd::decoding::StreamingDecoder::new(data.as_slice()).unwrap();let mut out=Vec::new();d.read_to_end(&mut out).unwrap();out},
                    _=>{let mut bytes=Vec::new();DeflateDecoder::new(&data[..]).read_to_end(&mut bytes).unwrap();bytes}
                };
                reads.push(start.elapsed().as_nanos());
                assert_eq!(dec,*raw);
                let original=join_summary(&dec,mode);
                assert!(original==records[i].3);
            }
            writes.sort_unstable();reads.sort_unstable();
            println!("split={mode} level={level} bytes={sizes} encode_ns={} decode_ns={} read99_ns={} exact",writes[writes.len()/2], reads[reads.len()/2],reads[reads.len()*99/100]);
        }
    }
}
