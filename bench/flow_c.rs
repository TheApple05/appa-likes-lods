//! Application-level delay control for optional far terrain sharing the game's socket.
//! A limit below the negotiated maximum never expands that maximum or the rate bucket.
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Window {
    slots: usize,
    base: Option<Duration>,
    start: Option<Instant>,
    sample: Option<Instant>,
    least: Option<Duration>,
    total: Duration,
    count: u32,
}

impl Window {
    pub fn limit(&self, offered: usize) -> usize {
        if self.slots == 0 {offered} else {self.slots.min(offered)}
    }

    pub fn received(&mut self, sent: Instant, now: Instant, offered: usize, active: usize) {
        let limit = self.limit(offered);
        if limit==0 || active<limit || self.start.is_some_and(|t|sent<t) {
            return;
        }
        let elapsed = now.saturating_duration_since(sent);
        let base = self.base.map_or(elapsed,|old|old.min(elapsed));
        self.base = Some(base);
        let least = self.least.map_or(elapsed,|old|old.min(elapsed));
        self.least = Some(least);
        self.total += elapsed;
        self.count += 1;
        let first = *self.sample.get_or_insert(now);
        if self.count < 4 || now.saturating_duration_since(first)<(base/2).max(Duration::from_millis(40)) {
            return;
        }
        let mean = self.total / self.count;
        // A sustained delay costs normal packets a tick. Use the fastest
        // exchange in the interval to discount one-off rendering stalls.
        let next = if least>base+Duration::from_millis(11) {
            let ratio = (base.as_secs_f64()+0.004)/least.as_secs_f64();
            ((limit as f64*ratio).ceil()as usize).min(limit-1).max(limit.div_ceil(2)).max(2)
        }else if least<=base+Duration::from_millis(4) || mean<=base+Duration::from_millis(9) {
            if least<=base+Duration::from_millis(2){limit+2}else{limit+1}
        }else{limit};
        self.slots=next.min(offered);
        self.count=0;
        self.total=Duration::ZERO;
        self.sample=None;
        self.least=None;
        self.start=Some(now);
    }
}
