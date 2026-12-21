pub fn convert_current(raw:&[u8])->Vec<u8>{
    let reduced=decode_summary(1,&raw[9..]).unwrap();
    let mut new=raw[..8].to_vec();
    new.push(3);
    new.extend(SummaryCache::encode_columns(&reduced.0).unwrap());
    assert_eq!(decode_summary(3,&new[9..]).unwrap(),reduced);
    assert!(decode_summary(3,&new[9..new.len()-1]).is_none());
    new
}

pub fn profile(records:&[(i32,i32,u32,&[u8])]) {
    let mut sizes=[0;2];let mut spans=0;
    let mut encodes=[vec![],vec![]];let mut decodes=[vec![],vec![]];
    let mut ec=[vec![],vec![]];let mut dc=[vec![],vec![]];
    let mut kinds=[0;4];let mut smaller=0;
    for (i,&(x,z,stamp,raw)) in records.iter().enumerate(){
        if raw[8]==0 {continue;}
        let reduced=decode_summary(1,&raw[9..]).unwrap();
        spans+=reduced.0.iter().map(|c|c.spans.len()).sum::<usize>();
        assert!(encode_reduced(&reduced,false)==&raw[9..]);
        let mut key=[0;12];
        key[..4].copy_from_slice(&x.to_le_bytes());
        key[4..8].copy_from_slice(&z.to_le_bytes());
        key[8..].copy_from_slice(&stamp.to_le_bytes());
        let mut pair=[0,0];
        for j in 0..2 {
            let k=(i+j)%2;
            let start=Instant::now();
            let c=cycles();
            let mut buf=raw[..8].to_vec();
            buf.push(k as u8+2);
            let inner=if k==0 {encode_reduced(&reduced,true)} else {SummaryCache::encode_columns(&reduced.0).unwrap()};
            buf.extend_from_slice(&inner);
            let bytes=record::pack_raw(&key,&buf,Compression::default()).unwrap();
            ec[k].push((cycles()-c) as u128);
            encodes[k].push(start.elapsed().as_nanos());
            if k==1 {kinds[inner[1] as usize]+=1;}
            pair[k]=bytes.len()+16;
            sizes[k]+=pair[k];
            let start=Instant::now();
            let c=cycles();
            let body=record::unpack_raw(&key,&bytes,8<<20).unwrap();
            let got=decode_summary(body[8],&body[9..]).unwrap();
            dc[k].push((cycles()-c) as u128);
            decodes[k].push(start.elapsed().as_nanos());
            assert_eq!(got,reduced);
            assert_eq!(&body[..8],&raw[..8]);
            assert!(decode_summary(body[8],&body[9..body.len()-1]).is_none());
        }
        if pair[1]<pair[0]{smaller+=1;}
    }
    println!("source={} n={} spans={} smaller={} kinds={:?}",records.len(),encodes[0].len(),spans,smaller,kinds);
    for i in 0..2 {
        let percentiles=|v:&mut Vec<u128>|{v.sort_unstable();[v[v.len()/2],v[v.len()*99/100]]};
        println!("mode={} encode_cycles={:?} decode_cycles={:?}",i,percentiles(&mut ec[i]),percentiles(&mut dc[i]));
        println!("mode={} record_bytes={} encode_ns={:?} decode_ns={:?}",i,sizes[i],percentiles(&mut encodes[i]),percentiles(&mut decodes[i]));
    }
}
