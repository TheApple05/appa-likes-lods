// Capture allocation on the actual handle. Counters refer to this process,
// including headers and updates, not the amount written to the drive by NTFS.
#[cfg(windows)]
fn allocated(file:&fs::File)->std::io::Result<u64>{
    use std::os::windows::io::AsRawHandle;
    #[link(name="kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(handle:*mut std::ffi::c_void,class:u32,out:*mut u64,size:u32)->i32;
    }
    let mut info=[0u64;3];
    // FileStandardInfo provides allocation and file lengths in its first two words.
    if unsafe { GetFileInformationByHandleEx(file.as_raw_handle(),1,info.as_mut_ptr(),24) }==0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(info[0])
}
#[cfg(unix)]
fn allocated(file:&fs::File)->std::io::Result<u64>{
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.blocks()*512)
}
#[cfg(windows)]
fn transfer()->[u64;2]{
    #[link(name="kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess()->*mut std::ffi::c_void;
        fn GetProcessIoCounters(process:*mut std::ffi::c_void,info:*mut u64)->i32;
    }
    let mut io=[0u64;6];
    // IO_COUNTERS has three operation then three transfer counts, all u64.
    unsafe {assert_ne!(GetProcessIoCounters(GetCurrentProcess(),io.as_mut_ptr()),0);}
    [io[1],io[4]]
}
#[cfg(not(windows))]
fn transfer()->[u64;2]{[0;2]}
// Reopen the actual compact store and compare each recovered payload to the old NBT columns.
fn replay(src: &Path, dest: &Path, mode: &str, count: usize) -> Result<(),Error> {
    let input=fs::read(src)?;
    let mut buf=input.as_slice();
    let mut records=Vec::new();
    while !buf.is_empty(){
        let word=|i| u32::from_le_bytes(buf[i..i+4].try_into().unwrap());
        let (x,z,stamp,n)=(word(0) as i32,word(4) as i32,word(8),word(12) as usize);
        records.push((x,z,stamp,&buf[16..16+n]));
        buf=&buf[16+n..];
    }
    if mode=="split" {
        split_bench(&records);
        return Ok(());
    }
    let converted=records.iter().map(|row| saved_summary::convert(row.3)).collect::<Vec<_>>();
    for (r,bytes) in records.iter_mut().zip(&converted){r.3=bytes;}
    if mode=="codec" {
        for level in [1,3,6,9] {
            let mut bytes=0usize;
            let mut read=Vec::new();
            let mut write=Vec::new();
            for &(x,z,stamp,body) in &records{
                let mut key=[0;12];
                key[..4].copy_from_slice(&x.to_le_bytes());
                key[4..8].copy_from_slice(&z.to_le_bytes());
                key[8..].copy_from_slice(&stamp.to_le_bytes());
                let now=Instant::now();
                let encoded=record::pack_raw(&key,body,Compression::new(level)).unwrap();
                write.push(now.elapsed().as_nanos());
                bytes+=encoded.len()+16;
                let now=Instant::now();
                let raw=record::unpack_raw(&key,&encoded,8<<20).unwrap();
                read.push(now.elapsed().as_nanos());
                assert_eq!(raw,body);
            }
            write.sort_unstable();read.sort_unstable();
            println!("level={level} payload_including_records={bytes} median_encode_ns={} median_decode_ns={} decode_p99_ns={}",write[write.len()/2],read[read.len()/2],read[read.len()*99/100]);
        }
        return Ok(());
    }
    let size=if mode=="exact" {records.len()}else{count};
    let input=(0..size).map(|i|{
        let (x,z,stamp,body)=records[i%records.len()];
        let j=i as i32;
        match mode {
            "exact"=>(x,z,stamp,body),
            "dense"=>(j%256-128,j/256-128,stamp,body),
            "route"=>(j/5-10000,j%5-2,stamp,body),
            _=>panic!("choose exact, dense or route")
        }
    }).collect::<Vec<_>>();
    let existing=env::var_os("APPA_EXISTING").is_some();
    if existing {
        assert!(matches!(mode,"dense"|"route") && size==100000);
        assert!(dest.starts_with(Path::new(r"D:\AppaLOD")) && dest.is_dir());
    } else {
        fs::create_dir(dest)?;
    }
    let open=||cache::SummaryCache::new(dest.to_owned(),0xb0000012);
    let usage=||->std::io::Result<(usize,u64,u64)>{
        let mut alloc=0;
        let mut n=0;
        let mut bytes=0;
        for entry in fs::read_dir(dest)? {
            let entry=entry?;n+=1;
            let file=fs::File::open(entry.path())?;
            bytes+=file.metadata()?.len();
            alloc+=allocated(&file)?;
        }
        Ok((n, bytes,alloc))
    };
    let origin=transfer();
    let written=|| {let at=transfer();[at[0]-origin[0],at[1]-origin[1]]};
    let now=Instant::now();
    if !existing {
        let store=open();
        for &(x,z,rev,body) in &input {
            store.write(x,z,rev,body);
        }
    }
    println!("mode={mode} n={size} ms={} initial={:?} req_bytes={:?}",now.elapsed().as_millis(),usage()?,written());
    let mut order=(0..size).collect::<Vec<_>>();
    let mut rng=1234u64;
    for i in (1..size).rev(){
        rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;
        order.swap(i,(rng as usize)%(i+1));
    }
    // Keep nearby accesses together for the route. Also do an adversarial
    // shuffle over all files in the second pass when requested explicitly.
    for pass in 0..2 {
        if existing && pass==0 {continue;}
        let mut times=Vec::with_capacity(size);
        let store=open();
        let now=Instant::now();
        for i in 0..size {
            let k=if pass==0 || (mode=="route" && env::var_os("APPA_SHUFFLE").is_none()) {i} else {order[i]};
            let (x,z,rev,body)=input[k];
            let updated=pass==1 && k%17==0;
            let want=if updated {input[(k+1)%size].3} else {body};
            let start=Instant::now();
            let same=store.read(x,z,rev+u32::from(updated),|a|Some(a==want));
            times.push(start.elapsed().as_nanos());
            assert_eq!(same,Some(true),"record {k} at x={x} z={z}");
            if updated {assert!(store.read(x,z,rev,|_|Some(())).is_none());}
        }
        let elapsed=now.elapsed().as_millis();
        times.sort_unstable();
        println!("pass={pass} verified={size} ms={elapsed} median_ns={} p99_ns={} longest_ns={}",times[size/2],times[size*99/100],times[size-1]);
        if pass==0 {
            for k in (0..size).step_by(17) {
                let (x,z,rev,_)=input[k];
                store.write(x,z,rev+1,input[(k+1)%size].3);
            }
            println!("updated={} after={:?} req_bytes={:?}",size.div_ceil(17),usage()?,written());
        }
    }
    Ok(())
}
