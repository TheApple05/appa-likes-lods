use fast_hash::FxHashMap;
use std::{path::Path,env,fs,time::Instant};
use flate2::Compression;

fn var(b:&mut Vec<u8>,mut x:u32){
    while x>127 {b.push(x as u8 | 128);x>>=7;}
    b.push(x as u8);
}
fn zig(n:i32)->u32{((n<<1)^(n>>31)) as u32}
fn rle(lane:&[u8])->Vec<u8>{
    let mut out=Vec::new();
    let mut i=0;
    while i<lane.len(){
        let start=i;i+=1;
        while i<lane.len()&&lane[i]==lane[start]{i+=1;}
        out.push(lane[start]);var(&mut out,(i-start-1)as u32);
    }
    out
}
fn stream(cols:&[Column],mode:usize)->Vec<u8>{
    if mode==0{return before::encode(cols).unwrap()}
    let mut shape=Vec::with_capacity(512);
    let mut gaps=Vec::new();
    let mut spans=Vec::new();
    let mut mat=Vec::new();
    let mut light=Vec::new();
    let mut biome=Vec::new();
    let mut pal=Vec::new();
    let mut surface=Vec::new();
    let mut dict=FxHashMap::default();
    let mut previous=0;
    let opt=mode.saturating_sub(100);
    let variant=if mode>=100{10}else{mode%16};
    for j in 0..cols.len(){
        let i=match if mode>=100{0}else{mode/16}{
            0=>j,
            1=>if j/16%2==1 {j^15}else{j},
            2=>(j/64)*64+(j%64)/16*4+(j%16)/4*16+j%4,
            3=>j%16*16+j/16,
            _=>unreachable!(),
        };
        let c=&cols[i];
        let tag=if let Some(s)=c.surface{
            let code=if let Some(n)=c.spans.iter().rev().position(|v|i32::from(v.max)==s.height && v.state==s.state&&v.biome==s.biome){
                n as u32+2
            }else{
                var(&mut surface,zig(s.height.wrapping_sub(previous)));
                var(&mut surface,s.state.0);var(&mut surface,u32::from(s.biome));1
            };
            previous=s.height;
            if let Some((h,w))=s.water {var(&mut surface,zig(h.wrapping_sub(s.height)));var(&mut surface,w.0);}
            (code<<1)|u32::from(s.water.is_some())
        }else{0};
        var(&mut shape,c.spans.len() as u32);
        var(&mut shape,tag);
        let mut end=0;
        for s in &c.spans{
            let gap=zig(i32::from(s.min)-end);
            let height=(i32::from(s.max)-i32::from(s.min)) as u32;
            end=i32::from(s.max);
            if matches!(variant,1|2|3|4|11) {
                var(&mut spans,gap);var(&mut spans,height);
            }else if matches!(variant,5|6|7|10|13|14){
                if opt&8!=0 {
                    var(&mut spans,if gap==0 {height}else{0});
                    if gap!=0{var(&mut spans,gap);var(&mut spans,height);}
                }else{
                    var(&mut spans,((height-1)<<1)|u32::from(gap!=0));
                    if gap!=0{var(&mut spans,gap);}
                }
            }else{
                var(&mut gaps,gap);var(&mut spans,height);
            }
            let split_l=matches!(variant,3|4|7|9|10|11|12|13|14|15);
            let split_b=if mode>=100 {opt&1==1}else{matches!(variant,2|4|6|7|9|10|11|12|13|14|15)};
            let key=(s.state.0,if split_b {0}else{s.biome},if split_l{0}else{s.light});
            let n=dict.len() as u32;
            let id=*dict.entry(key).or_insert_with(||{
                var(&mut pal,key.0);
                if !split_b{var(&mut pal,u32::from(key.1));}
                if !split_l{var(&mut pal,u32::from(key.2));}
                n
            });
            if opt&16!=0 {
                if id<255{mat.push(id as u8)}else{mat.push(255); var(&mut mat,id-255);}
            }else{var(&mut mat,id);}
            if split_b {var(&mut biome,u32::from(s.biome));}
            if split_l {
                if variant>=10&&variant!=13{
                    if (s.light & 0x0f0f)==0 {light.push(((s.light>>8)as u8)|(s.light as u8>>4));}
                    else{light.push(255);var(&mut light,u32::from(s.light))}
                }else{
                    var(&mut light,u32::from(s.light));
                }
            }
        }
    }
    let mut result=vec![128,2,2];
    if opt&2!=0{light=rle(&light);}
    if opt&4!=0{biome=rle(&biome);}
    var(&mut result,dict.len() as u32);
    for data in [pal,shape,gaps,spans,mat,biome,light,surface]{var(&mut result,data.len() as u32);result.extend_from_slice(&data);}
    result
}

fn main(){
    let args:Vec<String>=env::args().collect();
    let stride:usize=args[2].parse().unwrap();
    let compare=args[3]=="verify";
    let mut export = env::var_os("APPA_RECORD_OUTPUT").map(|file| {
        std::io::BufWriter::new(fs::OpenOptions::new().write(true).create_new(true).open(file).unwrap())
    });
    let identical=env::var_os("APPA_SAME_BYTES").is_some();
    let modes:Vec<usize>=if compare{vec![0,1]}else{args[3].split(',').map(|v|v.parse().unwrap()).collect()};
    let levels:Vec<u32>=args.get(4).map_or(vec![6],|s|s.split(',').map(|v|v.parse().unwrap()).collect());
    let files=fs::read_dir(Path::new(&args[1])).unwrap();
    let mut paths:Vec<_>=files.filter_map(|f|{let p=f.unwrap().path();(p.extension()?=="hlod").then_some(p)}).collect();
    paths.sort();
    let mut n=0;
    let mut sampled=0;
    let mut raw=0;
    let mut spans=0;
    let mut gaps=0;
    let mut steps=0;
    let mut bytes=0;
    let mut keys=FxHashMap::default();
    let mut tests=Vec::new();
    for mode in modes{
        for &level in &levels{tests.push((mode,level,0usize,0usize,Vec::new(),Vec::new(),Vec::new(),Vec::new()));}
    }
    let mut before=0;
    for p in paths{
        let file=fs::read(p).unwrap();
        assert_eq!(&file[..8],b"HLOD\x04\0\0\0");
        let mut i=16;
        while i<file.len(){
            n+=1;
            let key=&file[i..i+12];
            let len=u32::from_le_bytes(file[i+12..i+16].try_into().unwrap())as usize;
            let record=&file[i+16..i+16+len];
            keys.insert(<[u8;12]>::try_from(key).unwrap(),len+16);
            i+=16+len;
            bytes+=16+len;
            if (n-1)%stride!=0{continue;}
            sampled+=1;
            before+=len+16;
            let payload=before::unpack_raw(key,record,16<<20).unwrap();
            raw+=payload.len();
            let cols=before::decode(&payload,256).unwrap();
            if let Some(w)=&mut export {
                use std::io::Write;
                let bytes=after::encode(&cols).unwrap();
                assert_eq!(after::decode(&bytes,256).unwrap(),cols);
                w.write_all(&(bytes.len()as u32).to_le_bytes()).unwrap();
                w.write_all(&bytes).unwrap();
                continue;
            }
            for col in &cols{
                spans+=col.spans.len();
                for (k,s) in col.spans.iter().enumerate(){
                    gaps+=usize::from(k==0||col.spans[k-1].max!=s.min);
                    steps+=usize::from(s.light&0x0f0f==0);
                }
            }
            if compare{assert_eq!(after::unpack(key,record,256).unwrap(),cols);}
            let l=tests.len();
            let mut first=None;
            for q in 0..l {
                let (mode,level,size,expanded,enc,dec,ecyc,dcyc)=&mut tests[(q+sampled)%l];
                let start=Instant::now();
                let c=cycles();
                let uncompressed=if compare&&*mode==1{after::encode(&cols).unwrap()}else{stream(&cols,*mode)};
                let data=if compare&&*mode==1{after::pack_raw(key,&uncompressed,Compression::new(*level))}else{before::pack_raw(key,&uncompressed,Compression::new(*level))}.unwrap();
                ecyc.push(cycles()-c);
                enc.push(start.elapsed().as_nanos()as u64);
                if identical {
                    if let Some(v)=first.as_ref(){assert_eq!(v,&data,"chunk {n} changed bytes");}
                    else {first=Some(data.clone());}
                }
                *size+=data.len()+16;
                *expanded+=uncompressed.len();
                if compare{
                    let (ns,c,v)=time(||if *mode==0{before::unpack(key,&data,256)}else{after::unpack(key,&data,256)}.unwrap());
                    dec.push(ns as u64);
                    dcyc.push(c);
                    assert_eq!(v,cols);
                }
            }
        }
    }
    println!("chunks={n} bytes={bytes} live={} live_bytes={} selected={sampled} original={before} inflated={raw} spans={spans} nonzero_gaps={gaps} nibble_lights={steps}",keys.len(),keys.values().sum::<usize>());
    if let Some(w) = &mut export {
        use std::io::Write;
        w.flush().unwrap();
        return;
    }
    if identical {println!("byte-identical {sampled}");}
    for (m,l,sz,raw,mut enc,mut dec,mut ecyc,mut dcyc) in tests{
        enc.sort_unstable();dec.sort_unstable();
        ecyc.sort_unstable();dcyc.sort_unstable();
        let us=|arr:&Vec<u64>,pct:usize|arr.get(arr.len()*pct/100).copied().unwrap_or(0)/1000;
        println!("mode={m} level={l} bytes={sz} rel={:.4} inflated={raw} enc_us={}/{} dec_us={}/{} enc_kcycles={}/{} dec_kcycles={}/{} {}",sz as f64/before as f64,
            us(&enc,50),us(&enc,99),us(&dec,50),us(&dec,99),us(&ecyc,50),us(&ecyc,99),us(&dcyc,50),us(&dcyc,99),if compare{"exact"}else{"screening"});
    }
}
