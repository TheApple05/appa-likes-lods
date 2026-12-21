//! Adjacent equal-work pairs. Report preemption separately from per-thread cycles.
use std::{env,path::PathBuf,time::Instant,io::{Write,BufWriter}};
#[cfg(windows)]
fn cycles() -> u64 {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn QueryThreadCycleTime(thread:*mut c_void, count:*mut u64) -> i32;
    }
    let mut count = 0u64;
    // A non-owning pseudo-handle for the calling thread and a writable u64.
    unsafe {assert_ne!(QueryThreadCycleTime(GetCurrentThread(), &mut count), 0);}
    count
}
#[cfg(not(windows))]
fn cycles()->u64 {0}

macro_rules! worker {
    ($source:ident,$path:expr,$seed:expr,$dim:expr) => {{
        use $source::worldgen::generator::{GeneratorData, OverworldGenerator};
        let registry=Box::leak(Box::new($source::level::data::load_registry(&$path).unwrap()));
        let data=GeneratorData::load(&$path.join("worldgen"), registry).unwrap();
        let generator=OverworldGenerator::for_dimension(data,$seed,"minecraft:normal",&$dim).unwrap();
        generator.worker()
    }}
}
fn time<T>(f:impl FnOnce()->T)->(u128,u64,T) {
    let t=Instant::now();
    let c=cycles();
    let r=f();
    (t.elapsed().as_nanos(),cycles()-c,r)
}

fn main() {
    let mut args=env::args().skip(1);
    let resources=PathBuf::from(args.next().unwrap());
    let dimension=args.next().unwrap();
    let seed=args.next().unwrap().parse::<i64>().unwrap();
    let levels=args.next().unwrap().split(',').map(|s|s.parse::<u8>().unwrap()).collect::<Vec<_>>();
    let n=args.next().unwrap().parse::<i32>().unwrap();
    let reduced=args.next().unwrap()=="reduced";
    let mut a=worker!(before,resources,seed,dimension);
    let mut b=worker!(after,resources,seed,dimension);
    let mut log=BufWriter::new(std::io::stdout().lock());
    writeln!(log,"level,pair,order,a_ns,b_ns,a_cycles,b_cycles").unwrap();
    for level in levels {
        let width=1i32<<level;
        let block=16*width;
        let mut left=0;
        let mut right=0;
        for i in -4..n {
            let j=i.rem_euclid(49);
            let x=(j%7-3)*block+width/2;
            let z=(j/7-3)*block+width/2;
            let ab=matches!((i+(level as i32)).rem_euclid(4),0|3);
            let mut run_a=||time(||a.lod_grid(x,z,width,16,reduced).unwrap());
            let mut run_b=||time(||b.lod_grid(x,z,width,16,reduced).unwrap());
            let (aa,bb)=if ab {(run_a(),run_b())}else{let y=run_b();(run_a(),y)};
            if format!("{:?}",&aa.2)!=format!("{:?}",&bb.2){
                panic!("different output {dimension} seed {seed} level {level} at {x} {z}");
            }
            if i>=0 {
                writeln!(log,"{level},{i},{},{},{},{},{}",if ab{"ab"}else{"ba"},aa.0,bb.0,aa.1,bb.1).unwrap();
                left+=aa.1;
                right+=bb.1;
            }
        }
        log.flush().unwrap();
        eprintln!("{seed} {dimension} {level} matched {n} cycles b/a {:.4}",right as f64 / left as f64);
    }
}
