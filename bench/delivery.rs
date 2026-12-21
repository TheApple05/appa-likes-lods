mod streaming { pub type LodDetail=((i32,i32),std::sync::Arc<[super::Column;256]>); }
use std::{sync::{Arc,atomic::{AtomicBool,Ordering}},time::Instant,path::PathBuf,fs};
use streaming::LodDetail;
type Grid=Arc<[Column;256]>;
struct Producer(Vec<LodDetail>);
impl Producer {
    fn drain_details(&mut self)->Vec<LodDetail>{std::mem::take(&mut self.0)}
}
struct Sampler {
    inner:Producer, stop:Arc<AtomicBool>, details:Vec<LodDetail>,
    generated:Arc<cache::DiskCache>, saved:Grid,
}
impl Sampler {
    fn catch_up(&mut self){}
    fn saved_columns(&mut self,key:(i32,i32))->Option<Grid>{
        ((key.0+key.1*32)%37==0).then(||self.saved.clone())
    }
    // INSERT
}
fn main(){
    let mut args=std::env::args_os().skip(2);
    let source=PathBuf::from(args.next().unwrap());
    let dst=PathBuf::from(args.next().unwrap());
    assert!(!dst.exists());fs::create_dir(&dst).unwrap();
    let mut inputs=Vec::new();
    let mut paths:Vec<_>=fs::read_dir(source).unwrap().flatten().map(|x|x.path()).filter(|p|p.extension().is_some_and(|e|e=="hlod")).collect();
    paths.sort();
    for path in paths{
        let data=fs::read(path).unwrap();
        let mut r=&data[16..];
        while !r.is_empty(){
            let n=u32::from_le_bytes(r[12..16].try_into().unwrap())as usize;
            let key=&r[..12];
            let grid=record::unpack(key,&r[16..16+n],256).unwrap();
            let g:[Column;256]=grid.try_into().unwrap();
            inputs.push(Arc::new(g));
            r=&r[16+n..];
            if inputs.len()==2048{break}
        }
        if inputs.len()==2048{break}
    }
    assert_eq!(inputs.len(),2048);
    let saved=Arc::new(std::array::from_fn(|_|Column::default()));
    let mut workers:[Sampler;2]=std::array::from_fn(|i| Sampler{
        inner:Producer(vec![]),stop:Default::default(),details:vec![],saved:saved.clone(),
        generated:Arc::new(cache::DiskCache::new(dst.join(i.to_string()),123))});
    let mut times:[Vec<[u64;4]>;2]=[vec![],vec![]];
    let mut handled=0;
    for (index,part) in inputs.chunks_exact(64).enumerate(){
        for pass in 0..2{
            let id=(index+pass)%2;
            let w=&mut workers[id];
            let key=|i:usize|(((index*64+i)%32)as i32,((index*64+i)/32)as i32);
            w.inner.0=part.iter().enumerate().map(|(i,g)|(key(i),g.clone())).collect();
            w.details.push(((-1,-1),saved.clone()));
            let mut got=0;
            let mut delay=[0u64;4];
            let begin=Instant::now();
            let mut visit=|(k,columns):LodDetail|{
                if got==0{
                    assert_eq!(k,(-1,-1));
                    delay[0]=begin.elapsed().as_micros()as u64;
                }else{
                    assert_eq!(k,key(got-1));
                    let expected=if (k.0+k.1*32)%37==0{&saved}else{&part[got-1]};
                    assert!(Arc::ptr_eq(expected,&columns));
                    for z in (0..16).step_by(4){for x in (0..16).step_by(4){
                        std::hint::black_box(Column::reduced(&columns,x,z,4));
                    }}
                    if got==16{delay[1]=begin.elapsed().as_micros()as u64;}
                    if got==64{delay[2]=begin.elapsed().as_micros()as u64;}
                }
                got+=1;
                true
            };
            assert!(if id==0 {w.previous().into_iter().all(&mut visit)}else{w.visit_details(&mut visit)});
            delay[3]=begin.elapsed().as_micros()as u64;
            assert_eq!(got,65);
            times[id].push(delay);
            handled+=got;
        }
    }
    drop(workers);
    for i in 0..2{
        let cache=cache::DiskCache::new(dst.join(i.to_string()),123);
        let mut stored=0;
        for (j,want) in inputs.iter().enumerate(){
            let got=cache.get((j%32)as i32,(j/32)as i32);
            if j%37==0{assert!(got.is_none())}else{assert!(want.as_ref()==got.unwrap().as_ref());stored+=1;}
        }
        print!("variant={i} wrote={stored} ");
        for (k,name) in ["ready","first16","all","finished"].into_iter().enumerate(){
            let mut v:Vec<_>=times[i].iter().map(|r|r[k]).collect();v.sort_unstable();
            print!("{name}_us_p50/p95={}/{} ",v[v.len()/2],v[v.len()*95/100]);
        }
        println!();
    }
    println!("deliveries {handled}");
}
