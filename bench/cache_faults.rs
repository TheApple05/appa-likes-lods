// Dev-only fault points. The parent uses the real store and a fresh copy of
// an isolated Java region for every child. No user saves are involved.
fn fault_active(point: &str) -> bool {
    std::env::var("APPA_INTERRUPTION").is_ok_and(|s| s == point)
}
fn stop_at(point: &str) {
    if fault_active(point) { std::process::exit(73); }
}
const TEST_KEY: u64 = 0x87654321;
fn fault_store(d:&Path) -> SummaryCache {
    SummaryCache::new(d.join("data/horizon_far_summaries"),TEST_KEY)
}
fn fault_read(store:&SummaryCache,x:i32, revision:u32)->Option<Vec<u8>>{
    store.read(x,0,revision,|b|Some(b.to_vec()))
}
pub fn interrupted_child(d:&Path){
    assert!(d.starts_with(Path::new(r"D:\AppaLOD")) && d.join("region/r.-1.3.mca").is_file());
    let c=fault_store(d);
    assert_eq!(fault_read(&c,0,1).unwrap(),b"previous");
    c.write(0,0,2,b"updated");
    if fault_active("no-space"){
        assert_eq!(fault_read(&c,0,1).unwrap(),b"previous");
        std::process::exit(73);
    }
    let path=c.0.path((0,0));
    c.0.region(0,0,false,|r|r.compact(&path,TEST_KEY)).unwrap();
    panic!("fault point did not fire");
}
pub fn interrupted_parent(root:&Path, source:&Path) {
    use std::process::Command;
    use sha2::{Digest,Sha256};
    assert_eq!(root.parent().unwrap(), Path::new(r"D:\AppaLOD"));
    assert!(source.starts_with(Path::new(r"D:\AppaLOD\peer-runs\reference1")));
    let reference=fs::read(source).unwrap();
    let digest=Sha256::digest(&reference);
    println!("source bytes={} hash={digest:x}",reference.len());
    fs::create_dir(root).unwrap();
    for (point,updated) in [
        ("write-prefix",false),("write-payload",false),("no-space",false),
        ("complete-unindexed",true),("published",true),
        ("scratch-header",true),("scratch-first",true),
        ("before-sync",true),("before-rename",true),("after-rename",true),
        ("read-only",false),("future-format",false),("low-space",false),
    ] {
        let d=root.join(point).join("dimensions/minecraft/overworld");
        fs::create_dir_all(d.join("region")).unwrap();
        let canonical=d.join("region/r.-1.3.mca");
        fs::write(&canonical,&reference).unwrap();
        let c=fault_store(&d);
        c.write(0,0,1,b"previous");
        c.write(1,0,17,b"neighbour");
        let path=c.0.path((0,0));drop(c);
        let original=fs::read(&path).unwrap();
        if point=="read-only" {
            let perm=path.metadata().unwrap().permissions();
            let mut ro=perm.clone();ro.set_readonly(true);fs::set_permissions(&path,ro).unwrap();
            let c=fault_store(&d);
            c.write(0,0,2,b"must not be published");
            assert!(fault_read(&c,0,2).is_none());
            drop(c);
            fs::set_permissions(&path,perm).unwrap();
            assert_eq!(fs::read(&path).unwrap(),original);
        }else if point=="future-format" {
            let mut future=original.clone();
            future[4..8].copy_from_slice(&(FORMAT+1).to_le_bytes());
            fs::write(&path,&future).unwrap();
            let c=fault_store(&d);
            assert!(fault_read(&c,0,1).is_none());
            c.write(0,0,2,b"must not be published");
            drop(c);
            assert_eq!(fs::read(&path).unwrap(),future);
            fs::write(&path,&original).unwrap();
        }else if point=="low-space" {
            let c=fault_store(&d);
            let budget=Budget::open(&d, 4<<20, |_| 65536,65536);
            c.set_budget(&budget);
            for i in 0..256{ c.write(0,0,i+2,b"below floor"); }
            drop(c);
            assert_eq!(fs::read(&path).unwrap(),original);
        }else{
            let s=Command::new(std::env::current_exe().unwrap())
              .arg("fault-child").arg(&d).env("APPA_INTERRUPTION",point).status().unwrap();
            assert_eq!(s.code(),Some(73),"point={point}");
        }
        let c=fault_store(&d);
        assert_eq!(fault_read(&c,1,17).unwrap(),b"neighbour");
        if updated{
            assert_eq!(fault_read(&c,0,2).unwrap(),b"updated");
            assert!(fault_read(&c,0,1).is_none());
        }else{
            assert_eq!(fault_read(&c,0,1).unwrap(),b"previous");
            assert!(fault_read(&c,0,2).is_none());
        }
        c.write(0,0,3,b"recovered");
        drop(c);
        let c=fault_store(&d);
        assert_eq!(fault_read(&c,0,3).unwrap(),b"recovered");
        assert_eq!(fault_read(&c,1,17).unwrap(),b"neighbour");
        drop(c);
        assert_eq!(Sha256::digest(fs::read(&canonical).unwrap()),digest);
        assert!(!path.with_extension("hlod.new").exists());
        println!("case={point} reopened_revision={} neighbour=17 repaired=3 canonical=unchanged",if updated{2}else{1});
    }
}
