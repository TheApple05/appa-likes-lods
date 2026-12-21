"""Exercise the production poll and post code with a controlled reply queue.
The full game is needed to verify the surrounding world and frame lifetime.
"""
from pathlib import Path
import os,sys,subprocess
src=Path('crates/horizon-client/src/game/world/integrated.rs').read_text()
case=Path(os.environ['CARGO_TARGET_DIR']).parent/(sys.argv[1]+'.rs')
pre='''
#![allow(dead_code)]
use std::{sync::{Arc, mpsc::{Receiver,sync_channel}},time::{Instant,Duration}};
mod horizon_client {
  pub mod streaming {
    pub trait LodSource: Send+Sync {fn sampler(self:std::sync::Arc<Self>)->Box<dyn LodSampler>;}
    pub trait LodSampler {}
  }
}
#[derive(Clone,Copy,PartialEq,Eq)]
enum Dim {Overworld,End,Nether}
'''
pre+=src[src.index('type FarSource ='):src.index("/// The window's handle on its server thread.")].replace('pub(super) ','')
pre+='''
struct Game{dim:Dim,source:FarSource}
impl Game{
  fn lod_source_in(&mut self, d:Dim)->Option<FarSource>{(self.dim==d).then(||self.source.clone())}
}
type Task=Box<dyn FnOnce(&mut Game)+Send>;
struct Integrated {q: std::sync::mpsc::Sender<Task>, halted:bool}
impl Integrated {
    fn stopped(&self)->bool{self.halted}
    fn post(&self, task:impl FnOnce(&mut Game)+Send+'static)->bool{self.q.send(Box::new(task)).is_ok()}
'''
i=src.index('    pub(super) fn poll_lod_source')
pre+=src[i:src.index('\n    }',i)+6].replace('pub(super) ','')+'\n}\n'
i=src.index('    fn late_lod_answers_survive_')
pre+='#[test]\n'+src[i:src.index('\n    }',i)+6]+'\n'
pre+='''
struct Src;
impl horizon_client::streaming::LodSource for Src{
 fn sampler(self:Arc<Self>)->Box<dyn horizon_client::streaming::LodSampler>{unreachable!()}
}
#[test]
fn many_impatient_frames_send_one_request_and_stale_responses_are_dropped(){
 let (q,rx)=std::sync::mpsc::channel::<Task>();
 let mut s=Integrated{q,halted:false};
 let mut g=Game{dim:Dim::End,source:Arc::new(Src)};
 let mut slot=None;
 for _ in 0..100000{assert!(s.poll_lod_source(Dim::End,&mut slot).is_none());}
 let pending=rx.try_recv().unwrap();
 assert!(rx.try_recv().is_err());
 pending(&mut g);
 assert_eq!(Arc::strong_count(&g.source),2);
 assert!(s.poll_lod_source(Dim::Nether,&mut slot).is_none());
 assert_eq!(Arc::strong_count(&g.source),1);
 g.dim=Dim::Nether;
 rx.try_recv().unwrap()(&mut g);
 let received=s.poll_lod_source(Dim::Nether,&mut slot).unwrap();
 assert!(Arc::ptr_eq(&received,&g.source));
 drop(received);
 assert!(s.poll_lod_source(Dim::Nether,&mut slot).is_none());
 s.halted=true;
 assert!(s.poll_lod_source(Dim::Nether,&mut slot).is_none());
 assert!(slot.is_none());
 rx.try_recv().unwrap()(&mut g);
 assert_eq!(Arc::strong_count(&g.source),1);
}
'''
case.write_text(pre)
exe=case.with_suffix('.exe')
subprocess.run(['rustc','--edition=2024','--test','-Dwarnings',case,'-o',exe],check=True)
subprocess.run([exe,'--test-threads=1'],check=True)
