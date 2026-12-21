use std::{fs,path::PathBuf,collections::VecDeque,sync::{Arc,Condvar,Mutex,atomic::{AtomicBool,Ordering}},thread,time::{Instant,Duration}};
use crate::fast_hash::{FxHashMap,FxHashSet};
mod lod{ pub use crate::Spans; }
type LodDetail=((i32,i32),Arc<[Column;256]>);
#[derive(Default)]struct Halo;
struct Builder{shared:Arc<Shared>}

fn check(tiles:&[Arc<[Column;256]>],n:usize,workers:usize,sparse:bool){
    let guard=Arc::new(Shared::default());
    let mut reader=Sampler{builder:Some(Builder{shared:guard.clone()}),cache:Default::default(),order:Default::default(),cache_bytes:0,details:vec![]};
    let (tell,recv)=std::sync::mpsc::channel();
    assert!(guard.ready.set(Box::new(move || {tell.send(()).unwrap();})).is_ok());
    let mut max_bytes=0;
    let mut max_cache=0;
    let mut max_count=0;
    let mut total=0;
    let mut groups=0;
    let mut seen=vec![false;n];
    let start=Instant::now();
    thread::scope(|scope|{
        for w in 0..workers{
            let guard=guard.clone();
            scope.spawn(move||{
                let cancel=AtomicBool::new(false);
                for i in (w..n).step_by(workers){
                    let key=(i as i32,w as i32);
                    guard.complete((key,tiles[i%tiles.len()].clone()),&cancel);
                }
            });
        }
        // Hold the reader until the queue demonstrably applies pressure.
        let wait=Instant::now();
        loop{
            let q=guard.requests.lock().unwrap();
            if q.waiting||q.results.len()==n {break}
            drop(q);
            assert!(wait.elapsed()<Duration::from_secs(60));
            thread::yield_now();
        }
        let mut count=0;
        while count<n{
            recv.recv_timeout(Duration::from_secs(30)).unwrap();
            let items=reader.drain_details();
            if items.is_empty(){continue}
            let mut bytes=0;
            for ((i,w),cols) in &items{
                let i=*i as usize;
                assert_eq!(i%workers,*w as usize);
                assert!(!seen[i]);
                seen[i]=true;
                assert!(Arc::ptr_eq(cols,&tiles[i%tiles.len()]));
                bytes+=std::mem::size_of_val(cols.as_ref())+cols.iter().map(|c|c.spans.heap_bytes()).sum::<usize>();
            }
            assert!(bytes<=READY_BYTES || items.len()==1);
            assert_eq!(reader.order.len(),reader.cache.len());
            assert_eq!(reader.order.iter().map(|t|t.1).sum::<usize>(),reader.cache_bytes);
            assert!(reader.cache.len()<=CACHE&&reader.cache_bytes<=CACHE_BYTES);
            max_bytes=max_bytes.max(bytes);
            max_count=max_count.max(items.len());
            max_cache=max_cache.max(reader.cache_bytes);
            total+=bytes;
            count+=items.len();
            groups+=1;
        }
    });
    assert!(seen.iter().all(|ok|*ok));
    assert_eq!(guard.requests.lock().unwrap().finished.len(),reader.cache.len());
    assert!(reader.drain_details().is_empty());
    println!("delivered={n} workers={workers} wide={sparse} groups={groups} unbounded_payload={total} peak_batch={max_bytes} peak_slots={max_count} max_retained={max_cache} elapsed_ms={:.3}",start.elapsed().as_secs_f64()*1e3);
}
fn main(){
    let source=PathBuf::from(std::env::args_os().nth(2).unwrap());
    // READ
    far_detail_follows_the_latest_request();
    for _ in 0..15{far_detail_delivers_one_large_chunk_and_shutdown_releases_producers();}
    for n in [1,6,12] {check(&inputs,8192,n,false);}
    let tall=Arc::new(std::array::from_fn(|_| Column{spans:Spans::with_capacity(256),..Default::default()}));
    check(&[tall],1024,12,true);
    let huge=Arc::new(std::array::from_fn(|_| Column{spans:Spans::with_capacity(4096),..Default::default()}));
    check(&[huge],128,6,true);
    println!("shutdown and capacity cases passed");
}
