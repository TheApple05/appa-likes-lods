use std::{fs,sync::atomic::{AtomicUsize,AtomicI32,Ordering::Relaxed},time::Instant,path::PathBuf};
static SPAN: AtomicI32=AtomicI32::new(8);
static COUNTS: [AtomicUsize;2]=[const{AtomicUsize::new(0)};2];
type Item=(i32,i32,i32,Vec<Column>);
fn input(b:&[u8])->Vec<Item>{
    let mut a=b;
    let mut rows=Vec::new();
    while !a.is_empty(){
        let int=|i| i32::from_le_bytes(a[i..i+4].try_into().unwrap());
        let size=int(0)as usize;
        let cols=record::unpack(&a[4..19],&a[19..4+size],256).unwrap();
        rows.push((int(5),int(9),int(13),cols));
        a=&a[4+size..];
    }
    rows
}
fn main(){
    let args=std::env::args().collect::<Vec<_>>();
    let data=input(&fs::read(&args[1]).unwrap());
    let dir=PathBuf::from(&args[2]);
    let threads=std::env::var("BUCKET_WORKERS").unwrap_or_else(|_|"6".into()).parse::<usize>().unwrap();
    println!("{} grids, {threads} readers",data.len());
    let mut spans=args[3..].iter().map(|n|n.parse::<i32>().unwrap()).collect::<Vec<_>>();
    if spans.is_empty(){spans=vec![8,16,32,64,64,32,16,8];}
    for (iter,width) in spans.into_iter().enumerate(){
        SPAN.store(width,Relaxed);
        let root=dir.join(format!("{iter:02}-{width}"));
        fs::create_dir(&root).unwrap();
        for phase in ["create","reload","warm"]{
            let now=Instant::now();
            let lod=bake::LodBake::open_for(&root,"horizon-lod-bake 7\nbucket replay\n".into(),512<<20).unwrap();
            let budget=budget::Budget::open(&root,2u64<<30,|_|u64::MAX,0);
            lod.set_budget(&budget);
            let init=now.elapsed().as_micros();
            let t=Instant::now();
            let cursor=AtomicUsize::new(0);
            let mut durations=std::thread::scope(|s|{
                let parts=(0..threads).map(|_|s.spawn(||{
                    let mut times=Vec::new();
                    loop{
                        let index=cursor.fetch_add(1,Relaxed);
                        let Some((x,z,stride,want))=data.get(index)else{break;};
                        let start=Instant::now();
                        let result=lod.grid(false,[*x,*z],*stride,16);
                        if phase=="create" {
                            assert!(result.is_none());
                            lod.put_grid(false,[*x,*z],*stride,16,want);
                        }else{
                            assert_eq!(result.as_ref(),Some(want));
                        }
                        times.push(start.elapsed().as_micros());
                    }
                    times
                })).collect::<Vec<_>>();
                parts.into_iter().flat_map(|p|p.join().unwrap()).collect::<Vec<_>>()
            });
            let work=t.elapsed().as_micros();
            drop(lod);
            let end=now.elapsed().as_micros();
            let mut totals=[0u64;3];
            for entry in fs::read_dir(root.join("horizon_lod")).unwrap().flatten(){
                if !entry.file_name().to_string_lossy().ends_with(".bin"){continue}
                let len=entry.metadata().unwrap().len();
                totals[0]+=1; totals[1]+=len;totals[2]+=len.div_ceil(4096)*4096;
            }
            durations.sort_unstable();
            let q=|p:usize| durations[(durations.len()*p).div_ceil(100)-1];
            println!("{width} {phase} init_us={init} work_us={work} end_us={end} p50={} p99={} max={} opens={} success={} files={} bytes={} rounded={}",q(50),q(99),q(100),COUNTS[0].swap(0,Relaxed),COUNTS[1].swap(0,Relaxed),totals[0],totals[1],totals[2]);
        }
    }
}
