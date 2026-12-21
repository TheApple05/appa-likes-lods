// Compiled with the real Column definitions, see cache_test.py.
use std::{env, fs, path::Path, io::{Write, Read}, time::Instant};
use flate2::{read::DeflateDecoder,write::DeflateEncoder,Compression};
use horizon_world::worldgen::generator::{GeneratorData, OverworldGenerator};
use std::hint::black_box;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn var(w:&mut Vec<u8>, mut x:u32) {
    while x>=128 { w.push((x as u8)|128); x>>=7; }
    w.push(x as u8);
}
fn signed(w:&mut Vec<u8>, x:i32) {var(w,((x<<1)^(x>>31)) as u32)}
fn compact(cols:&[Column], lanes:bool, implicit:bool)->Vec<u8>{
    let mut ids=fast_hash::FxHashMap::default();
    let mut header=Vec::new();
    let mut intervals=Vec::new();
    let mut materials=Vec::new();
    let mut surface=Vec::new();
    let mut previous=0i32;
    for col in cols {
        let len=col.spans.len();
        let top=col.surface;
        let kind=match top {
            None=>0,
            Some(s)=> {
                let idx=if implicit {col.spans.iter().rev().position(|v| i32::from(v.max)==s.height && v.state==s.state && v.biome==s.biome)} else {None};
                let mut tag=if let Some(i)=idx {2+i as u32} else {
                    signed(&mut surface,s.height.wrapping_sub(previous));
                    var(&mut surface,s.state.0);
                    var(&mut surface,u32::from(s.biome)); 1
                };
                previous=s.height;
                tag*=2;
                if let Some((y,b))=s.water {
                    tag+=1;signed(&mut surface,y.wrapping_sub(s.height));var(&mut surface,b.0);
                }
                tag
            }
        };
        var(&mut header,len as u32);
        var(&mut header,kind);
        let mut end=0i32;
        for span in &col.spans {
            let v=if lanes {&mut intervals} else {&mut header};
            signed(v, i32::from(span.min)-end);
            end=i32::from(span.max);
            var(v,(end-i32::from(span.min)) as u32);
            let key=(span.state.0,span.biome,span.light);
            let next=ids.len() as u32;
            let id=*ids.entry(key).or_insert_with(|| {
                var(&mut materials,key.0);
                var(&mut materials,u32::from(key.1));
                var(&mut materials,u32::from(key.2));
                next
            });
            var(&mut header,id);
        }
    }
    let mut bytes=Vec::new();
    var(&mut bytes,cols.len() as u32);
    var(&mut bytes,ids.len() as u32);
    bytes.extend_from_slice(&materials);
    var(&mut bytes,header.len() as u32);
    var(&mut bytes,intervals.len() as u32);
    bytes.extend_from_slice(&header);
    bytes.extend_from_slice(&intervals);
    bytes.extend_from_slice(&surface);
    bytes
}
fn unpack(mut raw:&[u8])->Vec<Column>{
    fn rd(raw:&mut &[u8])->u32 {
        let mut r=0;
        for shift in (0..35).step_by(7){
            let n=raw[0]; *raw=&raw[1..];
            r|=u32::from(n&127)<<shift;
            if n<128{return r}
        }
        panic!();
    }
    fn sign(raw:&mut &[u8])->i32 { let n=rd(raw); (n>>1) as i32 ^ -((n&1) as i32) }
    let count=rd(&mut raw);
    let pal: Vec<_>=(0..rd(&mut raw)).map(|_|(BlockStateId(rd(&mut raw)),rd(&mut raw) as u16,rd(&mut raw) as u16)).collect();
    let h=rd(&mut raw) as usize;
    let v=rd(&mut raw) as usize;
    let (mut header,raw)=raw.split_at(h);
    let (mut ints,mut surf)=raw.split_at(v);
    let mut prev=0i32;
    let out=(0..count).map(|_|{
        let length=rd(&mut header) as usize;
        let kind=rd(&mut header);
        let mut spans=Spans::with_capacity(length);
        let mut end=0;
        for _ in 0..length {
            let it=if v!=0 { &mut ints }else{ &mut header };
            let min=sign(it)+end;
            end=min+rd(it) as i32;
            let (state,biome,light)=pal[rd(&mut header) as usize];
            spans.push(Span{min:min as i16,max:end as i16,state,biome,light});
        }
        let surface=(kind>0).then(||{
            let tag=kind>>1;
            let (height,state,biome)=if tag>=2 {
                let sp=spans[length-(tag-1) as usize];
                (i32::from(sp.max),sp.state,sp.biome)
            } else { (prev.wrapping_add(sign(&mut surf)),BlockStateId(rd(&mut surf)),rd(&mut surf) as u16) };
            prev=height;
            let water=(kind&1!=0).then(|| (height.wrapping_add(sign(&mut surf)),BlockStateId(rd(&mut surf))));
            Surface{height,state,water,biome}
        });
        Column{surface,spans}
    }).collect();
    assert!(header.is_empty() && ints.is_empty() && surf.is_empty());
    out
}
fn datasets(src:&str, path:&Path)->Result<Vec<Vec<Column>>,Error> {
    if src=="make" {
        fs::create_dir(path)?;
        let resources=Path::new(&env::args().nth(3).unwrap()).to_owned();
        let registry=Box::leak(Box::new(horizon_world::level::data::load_registry(&resources)?));
        let data=GeneratorData::load(&resources.join("worldgen"),registry)?;
        for (dim,dimension) in ["minecraft:overworld","minecraft:the_nether","minecraft:the_end"].iter().enumerate(){
            let g=OverworldGenerator::for_dimension(data.clone(),1234,"minecraft:normal",dimension)?;
            let mut worker=g.worker();
            for n in 0..100 {
                let level=n%10;
                let width=1i32<<level;
                let x=16*width*((n/10)%5-2)+width/2;
                let z=16*width*(n/50-1)+width/2;
                let cols=worker.lod_grid(x,z,width,16,false)?.into_iter().map(|(s,spans)|{
                    let surface=s.map(|s|Surface{height:s.height,state:s.state,water:s.water,biome:s.biome.0 as u16});
                    let biome=surface.map_or(0,|s|s.biome);
                    let spans=spans.into_iter().rev().map(|(min,max,state)|Span{min:min as i16,max:max as i16,state,biome,light:if dim!=1 {240} else {0}}).collect();
                    Column{surface,spans}
                }).collect::<Vec<_>>();
                fs::write(path.join(format!("{dim}-{n:03}.raw")),fixed::encode(&cols).unwrap())?;
            }
        }
    }
    let mut data=vec![];
    let mut paths=fs::read_dir(path)?.map(|e|e.map(|e|e.path())).collect::<Result<Vec<_>,_>>()?;
    paths.sort();
    for f in paths {
        let raw=fs::read(&f)?;
        if f.extension().is_some_and(|ext|ext=="raw") {
            let dim=env::args().nth(3).unwrap_or_default();
            if src=="read" && !f.file_name().unwrap().to_str().unwrap().starts_with(&dim) {continue}
            data.push(fixed::decode(&raw,256).unwrap());
        } else if src=="bake" && f.extension().is_some_and(|ext|ext=="bin") {
            let mut bytes=raw.as_slice();
            while bytes.len()>=19 {
                let n=u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
                let mut body=Vec::new();
                flate2::read::ZlibDecoder::new(&bytes[19..4+n]).take(16<<20).read_to_end(&mut body)?;
                data.push(fixed::decode(&body,256).or_else(||record::decode(&body,256)).unwrap());
                bytes=&bytes[4+n..];
            }
        }
    }
    assert!(!data.is_empty());
    Ok(data)
}

fn main()->Result<(),Error>{
    let args:Vec<String>=env::args().collect();
    if args[1]=="legacy" {
        return legacy(&args[2],Path::new(&args[3]),args.get(4).map(|x|x.parse().unwrap()).unwrap_or(usize::MAX))
    }
    if args[1]=="summary" {
        return replay(Path::new(&args[2]),Path::new(&args[3]),&args[4],args.get(5).map(|s|s.parse().unwrap()).unwrap_or(100000));
    }
    let data=datasets(&args[1],Path::new(&args[2]))?;
    println!("source={} records={}",args[2],data.len());
    if args[1]=="validate" {
        for level in [1,2,3,4,6] {
            for updated in [false,true] {
                let encode=|cols:&[Column]| if updated {
                    record::pack(b"bench",cols,Compression::new(level)).unwrap()
                } else {fixed::pack(b"bench",cols,Compression::new(level)).unwrap()};
                let decode=|b:&[u8]|if updated {
                    record::unpack(b"bench",b,256).unwrap()
                } else {fixed::unpack(b"bench",b,256).unwrap()};
                let records=data.iter().map(|c|encode(c)).collect::<Vec<_>>();
                for (c,b) in data.iter().zip(&records) { assert_eq!(decode(b),*c); }
                let mut times=vec![];
                for _ in 0..7 {
                    let start=Instant::now();
                    for c in &data { black_box(encode(c)); }
                    let encode_ns=start.elapsed().as_nanos()/data.len() as u128;
                    let start=Instant::now();
                    for b in &records { black_box(decode(b)); }
                    times.push((encode_ns,start.elapsed().as_nanos()/data.len() as u128));
                }
                times.sort();
                let enc=times[3].0;
                times.sort_by_key(|x|x.1);
                println!("updated={updated} compression={level} bytes={} encode_ns={enc} decode_ns={} exact",records.iter().map(Vec::len).sum::<usize>(),times[3].1);
            }
        }
        return Ok(());
    }
    for mode in 0..4 {
        for compression in [0u32,1,3,6,20] {
            let encode=|cols:&[Column]| {
                let raw=if mode==0 { fixed::encode(cols).unwrap() } else {compact(cols,mode>=2,mode==3)};
                match compression {
                    0=>raw,
                    20=>lz4_flex::compress_prepend_size(&raw),
                    _=>{let mut c=DeflateEncoder::new(Vec::new(),Compression::new(compression));c.write_all(&raw).unwrap();c.finish().unwrap()}
                }
            };
            let decode=|bytes:&[u8]|{
                let raw=match compression {
                    0=>bytes.to_vec(),
                    20=>lz4_flex::decompress_size_prepended(bytes).unwrap(),
                    _=>{let mut raw=Vec::new();DeflateDecoder::new(bytes).read_to_end(&mut raw).unwrap();raw}
                };
                if mode==0 {fixed::decode(&raw,256).unwrap()}else{unpack(&raw)}
            };
            let encoded=data.iter().map(|cols|encode(cols)).collect::<Vec<_>>();
            for (cols,b) in data.iter().zip(&encoded){assert_eq!(*cols,decode(b))}
            let total:usize=encoded.iter().map(|v|v.len()+4).sum();
            let mut writes=vec![];let mut reads=vec![];
            for _ in 0..5 {
                let start=Instant::now();
                for cols in &data {black_box(encode(cols));}
                writes.push(start.elapsed().as_nanos()/data.len() as u128);
                let start=Instant::now();
                for b in &encoded {black_box(decode(b));}
                reads.push(start.elapsed().as_nanos()/data.len() as u128);
            }
            reads.sort();writes.sort();
            println!("format={mode} compression={compression} bytes={total} median_encode_ns={} median_decode_ns={}",writes[2],reads[2]);
        }
    }
    Ok(())
}
