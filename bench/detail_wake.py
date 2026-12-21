"""Replay idle and busy-cycle arrivals with the two versions of the actual condvar logic."""
import os,subprocess,sys
from pathlib import Path
p=Path("crates/horizon-client-render/src/lod.rs")
a=subprocess.check_output(["git","show","11434af7821b:"+p.as_posix()]).decode()
b=p.read_text()
def fn(source, name):
    k=source.index('fn '+name+'(')
    return source[k:source.index('\n}',k)+2]
program="""
use std::{sync::{atomic::{AtomicBool,AtomicUsize,Ordering},Mutex,Condvar,Arc,mpsc},collections::VecDeque,thread,time::{Duration,Instant}};
type TileKey=i32;
enum Job{ Sample(TileKey) }
#[derive(Default)]
struct Shared {
  jobs: Mutex<VecDeque<Job>>,stop:AtomicBool,detail_ready:AtomicBool,
  wake:Condvar,sample_wake:Condvar
}
"""
program+=fn(a,'take_worker_job').replace('fn take_worker_job','fn poll_old')+'\n'
program+=fn(b,'take_worker_job')+'\n'+fn(b,'detail_arrived')+'\n'+fn(b,'take_sample_job')+'\n'
program+=Path(__file__).with_suffix('.rs').read_text()
f=Path(os.environ['CARGO_TARGET_DIR']).parent/(sys.argv[1]+'.rs')
f.write_text(program)
exe=f.with_suffix('.exe')
subprocess.run(['rustc','--edition=2024','-C','opt-level=2',f,'-o',exe],check=True)
subprocess.run([exe],check=True,timeout=60)
