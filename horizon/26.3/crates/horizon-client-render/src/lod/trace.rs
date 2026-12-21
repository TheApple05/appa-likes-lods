//! Opt-in diagnostic stream for the client benchmark. "Listed" is the first
//! frustum-visible draw candidate after upload, before GPU occlusion. Use
//! rendered captures to measure actual terrain coverage.
use super::{FxHashSet, TileKey};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

type Event = (u64, &'static str, i32, i32, u8, u64);

struct Trace {
    start: Instant,
    events: Vec<Event>,
    waiting: FxHashSet<TileKey>,
    dropped: usize,
}

static TRACE: LazyLock<Option<Mutex<Trace>>> = LazyLock::new(|| {
    (std::env::var("HORIZON_LOD_TRACE").as_deref() == Ok("1")).then(|| {
        Mutex::new(Trace {
            start: Instant::now(),
            events: Vec::new(),
            waiting: FxHashSet::default(),
            dropped: 0,
        })
    })
});

impl Trace {
    fn push(&mut self, stage: &'static str, key: TileKey, value: u64) {
        if self.events.len() == 65536 {
            self.dropped += 1;
            return;
        }
        let us = self.start.elapsed().as_micros() as u64;
        self.events
            .push((us, stage, key.x, key.z, key.level, value));
    }
}

#[inline]
pub fn mark(stage: &'static str, key: TileKey, value: u64) {
    if let Some(trace) = TRACE.as_ref() {
        let mut t = trace.lock().unwrap();
        match stage {
            "upload" if t.waiting.len() < 65536 => {
                t.waiting.insert(key);
            }
            "remove" => {
                t.waiting.remove(&key);
            }
            _ => {}
        }
        t.push(stage, key, value);
    }
}

#[inline]
pub fn enabled() -> bool {
    TRACE.is_some()
}

/// The same time domain as the request log and the status reply.
pub(crate) fn clock_us() -> u64 {
    TRACE.as_ref().map_or(0, |trace| {
        trace.lock().unwrap().start.elapsed().as_micros() as u64
    })
}

pub(crate) fn clear_view() {
    if let Some(trace) = TRACE.as_ref() {
        trace.lock().unwrap().waiting.clear();
    }
}

pub(crate) fn listed(keys: impl Iterator<Item = TileKey>) {
    if let Some(trace) = TRACE.as_ref() {
        let mut t = trace.lock().unwrap();
        if !t.waiting.is_empty() {
            for key in keys {
                if t.waiting.remove(&key) {
                    t.push("listed", key, 0);
                }
            }
        }
    }
}

pub fn drain() -> Option<(u64, usize, Vec<Event>)> {
    let mut t = TRACE.as_ref()?.lock().unwrap();
    Some((
        t.start.elapsed().as_micros() as u64,
        std::mem::take(&mut t.dropped),
        std::mem::take(&mut t.events),
    ))
}
