fn main() {
    for active in [false,true] {
        let s=Arc::new(Shared::default());
        let sample_wakes=Arc::new(AtomicUsize::new(0));
        let mut pool=Vec::new();
        for _ in 0..6{
            let s=s.clone();
            let wakes=sample_wakes.clone();
            pool.push(thread::spawn(move|| {
                while take_sample_job(&s,Duration::from_secs(25),||{wakes.fetch_add(1,Ordering::Relaxed);true}).is_some(){}
            }));
        }
        let (start_tx,start_rx)=mpsc::sync_channel(1);
        let (tx,rx)=mpsc::channel();
        let r=s.clone();
        let sender=thread::spawn(move||{
            for (batch,delay) in [1,3,7,27,2,20,4,3,40,93,0,1,0,41,2,6,21,37,3,84].into_iter().enumerate() {
                start_rx.recv().unwrap();
                if delay>0 {thread::sleep(Duration::from_millis(delay));}
                let n=[1usize,16,64,768][batch%4];
                for i in 0..n {
                    tx.send((batch,i,Instant::now())).unwrap();
                    if active {detail_arrived(&r);}
                }
            }
        });
        let poll=Duration::from_millis(100);
        let mut timings=Vec::new();
        let mut first=Vec::new();
        let mut idle=0;
        for batch in 0..20 {
            let n=[1usize,16,64,768][batch%4];
            start_tx.send(()).unwrap();
            let mut done=0;
            while done<n {
                s.detail_ready.swap(false,Ordering::Acquire);
                while let Ok((group,id,ready))=rx.try_recv(){
                    assert_eq!((group,id),(batch,done));
                    let dt=ready.elapsed().as_micros();
                    if id==0 {first.push(dt);}
                    timings.push(dt);
                    done+=1;
                }
                if done<n {
                    let mut released=||{idle+=1;true};
                    let got=if active{take_worker_job(&s,true,poll,&mut released)}else{poll_old(&s,true,poll,&mut released)};
                    assert!(matches!(got,Ok(None)));
                }
            }
        }
        sender.join().unwrap();
        let spurious=sample_wakes.load(Ordering::Relaxed);
        let stop=Instant::now();
        let guard=s.jobs.lock().unwrap();
        s.stop.store(true,Ordering::Release);
        drop(guard);
        s.sample_wake.notify_all();
        for t in pool {t.join().unwrap();}
        let shutdown=stop.elapsed().as_micros();
        timings.sort_unstable();first.sort_unstable();
        let m=timings.len();
        println!("signalled={active} records={m} first_p50_us={} p50_us={} p95_us={} p99_us={} max_us={} waits={idle} idle_sample_returns={spurious} shutdown_us={shutdown}",
            first[first.len()/2],timings[m/2],timings[m*95/100],timings[m*99/100],timings[m-1]);
        assert_eq!(m,4245);
        if active {
            let q=Shared::default();
            q.jobs.lock().unwrap().push_back(Job::Sample(1));
            assert_eq!(take_sample_job(&q,Duration::ZERO,||false),Some(1));
        }
    }
}
