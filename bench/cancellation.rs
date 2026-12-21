fn main() {
    far_detail_follows_the_latest_request();
    let res=PathBuf::from(env::args().nth(1).unwrap());
    let dim=env::args().nth(2).unwrap();
    let registry=Box::leak(Box::new(horizon_world::level::data::load_registry(&res).unwrap()));
    let data=GeneratorData::load(&res.join("worldgen"),registry).unwrap();
    let build=||OverworldGenerator::for_dimension(data.clone(),1234,"minecraft:normal",&dim).unwrap();
    let shared=Shared {
        requests:Mutex::default(), halo:Halo::default(),
        wake:Condvar::default(), stop:AtomicBool::new(false)
    };
    let map:Vec<_>=(0..=u16::MAX).collect();
    let mut worker=build().worker();
    let start=(32,48);
    let new=(-160,256);
    let begin=[32*16,48*16];
    let end=[-160*16,256*16];
    let mut emitted=0;
    let stop= {
        let mut r=shared.requests.lock().unwrap();
        r.ask(&[start],begin);
        r.start(start)
    };
    let left=decorated_batch(&mut worker,start,BATCH,None,Some(&shared.halo),&stop,|_|{
        if emitted==0 {shared.requests.lock().unwrap().ask(&[new],end);}
        emitted+=1;
    }).unwrap();
    assert!(stop.load(Ordering::Relaxed));
    assert!(left.is_empty()&&emitted>0&&emitted<64);
    let cancel= {
        let mut r=shared.requests.lock().unwrap();
        r.current.remove(&start);
        assert!(r.chunks.contains(&new));
        r.start(new)
    };
    let mut fresh=Vec::new();
    decorated_batch(&mut worker,new,BATCH,None,Some(&shared.halo),&cancel,|c|{
        fresh.push((c.position(),new::columns(c,&map,&dim)));
    }).unwrap();
    assert_eq!(fresh.len(),64);
    let mut clean=build().worker();
    let mut count=0;
    decorated_batch(&mut clean,new,BATCH,None,None,&AtomicBool::new(false),|c|{
        assert_eq!(fresh[count],(c.position(),new::columns(c,&map,&dim)));
        count+=1;
    }).unwrap();
    assert_eq!(count,64);
    shared.stop();
    let n=worker.stage_timings().chunks;
    assert!(decorated_batch(&mut worker,new,BATCH,None,Some(&shared.halo),&cancel,|_|panic!("work after close")).unwrap().is_empty());
    assert_eq!(worker.stage_timings().chunks,n);
    println!("{dim} cancelled after {emitted}/64 outputs, all {count} new targets exact, shutdown prevented new work");
}
