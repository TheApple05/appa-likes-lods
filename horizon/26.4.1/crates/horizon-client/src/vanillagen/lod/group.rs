//! Overlapping feature jobs share their unlit input chunks. Only one job
//! owns a given chunk at a time. Recording the last writer of each of a
//! job's nine chunks is sufficient to preserve the serial order even when
//! several unrelated features finish in the opposite order.
use super::*;
use std::{cmp::Reverse, collections::BinaryHeap};

type Key = (i32, i32);
const LIMIT: usize = 12;
// At most two more 3x3 neighbourhoods across the pool.
const AHEAD: usize = 18;

fn around((x, z): Key) -> [Key; 9] {
    std::array::from_fn(|i| (x + i as i32 % 3 - 1, z + i as i32 / 3 - 1))
}

struct Feature {
    center: Key,
    before: u8,
    prepared: u8,
    after: smallvec::SmallVec<[usize; 4]>,
}

struct Jobs {
    features: Vec<Feature>,
    ready: BinaryHeap<Reverse<usize>>,
    last: FxHashMap<Key, usize>,
    targets: FxHashSet<Key>,
    terrain: FxHashMap<Key, ProtoChunk>,
    // The first writer is the only job that can need this unlit input.
    first: VecDeque<(Key, usize)>,
    ahead: usize,
    busy: usize,
}

impl Jobs {
    /// Union, then remove jobs that cannot influence a requested column.
    /// Do this once outside the request mutex, regardless of thread count.
    fn plan(origins: &[Key], view: &FeatureView, include: &dyn Fn(Key) -> bool) -> Self {
        let mut targets = FxHashSet::default();
        let mut writers = FxHashSet::default();
        for &origin in origins {
            for x in origin.0..origin.0 + BATCH {
                for z in origin.1..origin.1 + BATCH {
                    if include((x, z)) {
                        targets.insert((x, z));
                    }
                }
            }
            writers.extend(feature_centers(Area::square(origin, BATCH), Some(view)));
        }
        let order = view.order.get().expect("at least one origin");
        let mut sorted: Vec<_> = writers.into_iter().collect();
        sorted.sort_by_cached_key(|&(x, z)| (order.rank(x, z).unwrap_or(u64::MAX), x, z));
        let mut needed = targets.clone();
        sorted.reverse();
        sorted.retain(|&center| {
            let keys = around(center);
            if !keys.iter().any(|k| needed.contains(k)) {
                return false;
            }
            needed.extend(keys);
            true
        });
        Self::new(sorted.into_iter().rev(), targets)
    }

    fn new(centers: impl Iterator<Item = Key>, targets: FxHashSet<Key>) -> Self {
        let mut last = FxHashMap::<Key, usize>::default();
        let mut features = Vec::<Feature>::with_capacity(centers.size_hint().0);
        let mut ready = BinaryHeap::new();
        let mut first = VecDeque::new();
        for (i, center) in centers.enumerate() {
            let mut before = 0;
            for key in around(center) {
                if let Some(parent) = last.insert(key, i) {
                    let after = &mut features[parent].after;
                    if after.last() != Some(&i) {
                        after.push(i);
                        before += 1;
                    }
                } else {
                    first.push_back((key, i));
                }
            }
            if before == 0 {
                ready.push(Reverse(i));
            }
            features.push(Feature {
                center,
                before,
                prepared: 0,
                after: Default::default(),
            });
        }
        Self {
            features,
            ready,
            last,
            targets,
            terrain: Default::default(),
            first,
            ahead: 0,
            busy: 0,
        }
    }

    // While all ready writers are busy, a worker can prepare untouched
    // terrain for a later writer. The extra dependency is installed under
    // the same mutex as the ready queue. No ready or running feature may
    // acquire a dependency. Bound the extra live inputs across the pool.
    fn prepare(&mut self) -> Option<(Key, usize)> {
        if self.ahead >= AHEAD {
            return None;
        }
        while let Some((key, index)) = self.first.pop_front() {
            let f = &mut self.features[index];
            if f.before != 0 {
                f.before += 1;
                f.prepared += 1;
                self.ahead += 1;
                self.busy += 1;
                return Some((key, index));
            }
        }
        None
    }
    fn release(&mut self, index: usize) {
        let n = &mut self.features[index].before;
        *n -= 1;
        if *n == 0 {
            self.ready.push(Reverse(index));
        }
    }

    fn finish(&mut self, index: usize) {
        // Consumers become ready only after all nine writes are visible.
        self.busy -= 1;
        for k in 0..self.features[index].after.len() {
            let child = self.features[index].after[k];
            self.release(child);
        }
    }
}

pub(super) struct Group {
    pub(super) origins: Vec<Key>,
    view: Arc<FeatureView>,
    footprint: DetailFootprint,
    pub(super) cancel: Arc<AtomicBool>,
    // Owned by the leader, which stays until every generator call has
    // returned. Never share one-shot structure flags with another region,
    // a previous preview, or gameplay.
    generator: OverworldGenerator,
    halo: Halo,
    jobs: OnceLock<Mutex<Jobs>>,
    wake: Condvar,
}

impl Requests {
    pub(super) fn cooperate(
        &mut self,
        generator: &OverworldGenerator,
        threads: usize,
        cache: &Halo,
    ) -> Option<Arc<Group>> {
        if let Some(group) = &self.group {
            return Some(group.clone());
        }
        if threads < 3 || self.chunks.len() < 3 {
            return None;
        }
        let footprint = self.footprint.clone()?;
        let first = batch_origin(self.chunks[0]);
        self.view_for(first)?;
        let mut origins = vec![first];
        for i in 1..self.chunks.len().min(24) {
            let candidate = batch_origin(self.chunks[i]);
            let close = |k: Key| k.0.abs_diff(candidate.0).max(k.1.abs_diff(candidate.1));
            if close(first) > 3 * BATCH as u32
                || !origins.iter().any(|&k| close(k) <= BATCH as u32)
                || self.view_for(candidate).is_none()
            {
                continue;
            }
            origins.push(candidate);
            if origins.len() >= (threads * 2).min(LIMIT) {
                break;
            }
        }
        if origins.len() < 3 {
            return None;
        }
        let view = self.view.clone()?;
        let cancel = self.start(first);
        self.chunks.retain(|&k| !origins.contains(&batch_origin(k)));
        for &key in &origins[1..] {
            self.current.insert(key, cancel.clone());
        }
        let group = Arc::new(Group {
            halo: cache.for_group(&origins, &self.chunks),
            origins,
            view,
            footprint,
            cancel,
            generator: generator.clone(),
            jobs: OnceLock::new(),
            wake: Condvar::new(),
        });
        self.group = Some(group.clone());
        Some(group)
    }

    pub(super) fn retire(&mut self, group: &Arc<Group>) {
        if self
            .group
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, group))
        {
            self.group = None;
            for origin in &group.origins {
                self.current.remove(origin);
            }
        }
    }
}

// A dropped job must wake its colleagues, including on generation errors
// or a plugin panic. No generator call or delivery holds the queue lock.
struct Running<'a> {
    group: &'a Group,
    jobs: &'a Mutex<Jobs>,
    active: bool,
}
impl Drop for Running<'_> {
    fn drop(&mut self) {
        if self.active {
            self.group.cancel.store(true, Ordering::Release);
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.busy -= 1;
            self.group.wake.notify_all();
        }
    }
}
impl Group {
    pub(super) fn run(&self, mut emit: impl FnMut(&ProtoChunk)) -> Result<(), GeneratorError> {
        let jobs = self.jobs.get_or_init(|| {
            self.generator.forget_structure_starts();
            Mutex::new(Jobs::plan(&self.origins, &self.view, &*self.footprint))
        });
        let mut worker = self.generator.worker();
        'work: loop {
            let mut queue = jobs.lock().unwrap();
            let index = loop {
                if !self.cancel.load(Ordering::Acquire)
                    && let Some(Reverse(index)) = queue.ready.pop()
                {
                    break index;
                }
                if queue.busy == 0 {
                    return Ok(());
                }
                if !self.cancel.load(Ordering::Acquire)
                    && let Some((key, writer)) = queue.prepare()
                {
                    drop(queue);
                    let mut running = Running {
                        group: self,
                        jobs,
                        active: true,
                    };
                    let input = self.halo.terrain(&mut worker, key)?;
                    let mut queue = jobs.lock().unwrap();
                    running.active = false;
                    queue.busy -= 1;
                    let old = queue.terrain.insert(key, input);
                    debug_assert!(old.is_none());
                    queue.release(writer);
                    drop(queue);
                    self.wake.notify_all();
                    continue 'work;
                }
                queue = self.wake.wait(queue).unwrap();
            };
            let prepared = queue.features[index].prepared;
            queue.ahead -= usize::from(prepared);
            let keys = around(queue.features[index].center);
            let mut inputs = keys.map(|key| queue.terrain.remove(&key));
            let last = keys.map(|key| queue.last[&key] == index);
            let send =
                std::array::from_fn::<_, 9, _>(|i| last[i] && queue.targets.contains(&keys[i]));
            queue.busy += 1;
            drop(queue);
            let mut running = Running {
                group: self,
                jobs,
                active: true,
            };
            for (input, (x, z)) in inputs.iter_mut().zip(keys) {
                if self.cancel.load(Ordering::Acquire) {
                    break;
                }
                if input.is_none() {
                    *input = Some(self.halo.terrain(&mut worker, (x, z))?);
                }
            }
            if self.cancel.load(Ordering::Acquire) {
                // Release this job first, then stay until no other worker
                // is using the shared generator.
                drop(running);
                continue;
            }
            let mut region = inputs.map(Option::unwrap);
            worker.decorate(&mut region)?;
            for (chunk, output) in region.iter().zip(send) {
                if output {
                    emit(chunk);
                }
            }
            let mut queue = jobs.lock().unwrap();
            running.active = false;
            for (i, chunk) in region.into_iter().enumerate() {
                if !last[i] {
                    let previous = queue.terrain.insert(keys[i], chunk);
                    debug_assert!(previous.is_none());
                }
            }
            queue.finish(index);
            drop(queue);
            self.wake.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_preparation_waits_for_every_input_and_never_delays_a_ready_writer() {
        let mut jobs = Jobs::new((0..40).map(|x| (x, -7)), FxHashSet::default());
        assert_eq!(jobs.ready.pop(), Some(Reverse(0)));
        jobs.busy += 1;
        let mut assigned = Vec::new();
        let mut seen = FxHashSet::default();
        while let Some((k, i)) = jobs.prepare() {
            assert!(i > 0);
            assert!(seen.insert(k));
            assert!(around((i as i32, -7)).contains(&k));
            assert!(!(0..i).any(|x| around((x as i32, -7)).contains(&k)));
            assigned.push(i);
        }
        assert_eq!(assigned.len(), AHEAD);
        jobs.finish(0);
        assert!(jobs.ready.is_empty());
        // Return the inputs out of order, holding one needed by the next writer.
        while assigned.len() > 1 {
            jobs.busy -= 1;
            jobs.release(assigned.pop().unwrap());
            assert!(jobs.ready.is_empty());
        }
        jobs.busy -= 1;
        jobs.release(assigned.pop().unwrap());
        assert_eq!(jobs.ready.pop(), Some(Reverse(1)));
        assert_eq!(jobs.busy, 0);
    }

    /// Adversarial completion order. Whenever possible start every ready
    /// job before releasing any of its inputs, then finish the last first.
    #[test]
    fn shared_writers_agree_with_serial_order_even_on_signed_edges() {
        for center in [(-9, 11), (8, -1), (0, 0)] {
            let serial = vanilla_order(center, 9);
            let mut jobs = Jobs::new(serial.iter().copied(), FxHashSet::default());
            let mut running = Vec::new();
            let mut reserved = FxHashSet::default();
            let mut started = FxHashSet::default();
            let mut counts = FxHashMap::<Key, Vec<usize>>::default();
            let mut longest = 0;
            loop {
                while let Some(Reverse(index)) = jobs.ready.pop() {
                    jobs.busy += 1;
                    assert!(started.insert(index));
                    for key in around(serial[index]) {
                        assert!(reserved.insert(key), "concurrent write to {key:?}");
                    }
                    running.push(index);
                }
                longest = longest.max(running.len());
                let Some(index) = running.pop() else { break };
                for key in around(serial[index]) {
                    assert!(reserved.remove(&key));
                    counts.entry(key).or_default().push(index);
                }
                jobs.finish(index);
            }
            assert!(longest > 1);
            assert_eq!(jobs.busy, 0);
            assert!(reserved.is_empty());
            assert_eq!(started.len(), serial.len());
            for (key, writers) in counts {
                let expected: Vec<_> = serial
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| key.0.abs_diff(p.0).max(key.1.abs_diff(p.1)) <= 1)
                    .map(|(i, _)| i)
                    .collect();
                assert_eq!(writers, expected);
                assert_eq!(jobs.last[&key], *expected.last().unwrap());
            }
        }
    }
}

#[cfg(test)]
pub(super) fn compare(terrain: &VanillaTerrain) -> crate::Result<()> {
    let generator = OverworldGenerator::for_dimension(
        terrain.generator.data().clone(),
        terrain.seed,
        &terrain.preset,
        &terrain.dimension,
    )?;
    let mut r = Requests::default();
    let origins = [(48, 48), (56, 48), (48, 56), (56, 56)];
    r.ask(&origins, [560, 860]);
    r.footprint = Some(Arc::new(|_| true));
    let cache = Halo::default();
    assert!(r.cooperate(&generator, 1, &cache).is_none());
    let group = r.cooperate(&generator, 3, &cache).unwrap();
    assert_eq!(group.origins, origins);
    assert!(Arc::ptr_eq(
        &group,
        &r.cooperate(&generator, 3, &cache).unwrap()
    ));
    let mut expected = FxHashMap::default();
    let halo = Halo::default().for_batch(origins[0], Some(group.view.clone()), std::iter::empty());
    let mut serial = generator.worker();
    decorate_area(
        &mut serial,
        Area::square(origins[0], 2 * BATCH),
        None,
        Some(&halo),
        &group.cancel,
        |c| {
            let p = c.position();
            expected.insert(
                (p.x, p.z),
                columns(c, &terrain.biome_map, &terrain.dimension),
            );
        },
    )?;
    let results = Mutex::new(FxHashMap::default());
    thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                group
                    .run(|c| {
                        let p = c.position();
                        let value = columns(c, &terrain.biome_map, &terrain.dimension);
                        assert!(results.lock().unwrap().insert((p.x, p.z), value).is_none());
                    })
                    .unwrap();
            });
        }
    });
    let expected_len = (4 * BATCH * BATCH) as usize;
    assert_eq!(expected.len(), expected_len);
    let mut results = results.into_inner().unwrap();
    for (k, v) in expected {
        let actual = results.remove(&k).unwrap();
        for (i, (a, b)) in actual.iter().zip(v.iter()).enumerate() {
            assert_eq!(a, b, "{k:?} cell {i}");
        }
    }
    assert!(results.is_empty());
    {
        let q = group.jobs.get().unwrap().lock().unwrap();
        assert!(q.ready.is_empty() && q.terrain.is_empty() && q.busy == 0 && q.ahead == 0);
        assert_eq!(q.last.len(), serial.stage_timings().chunks as usize);
        assert!(q.last.len() < 4 * (BATCH as usize + 4).pow(2));
    }
    r.retire(&group);
    assert!(r.current.is_empty() && r.group.is_none());
    r.ask(&origins, [560, 860]);
    let other = r.cooperate(&generator, 3, &cache).unwrap();
    r.retire(&group);
    assert!(r.group.is_some());
    r.ask(&[(-112, -224)], [-1792, -3584]);
    assert!(other.cancel.load(Ordering::Relaxed));
    other.run(|_| panic!("canceled group published a chunk"))?;
    assert_eq!(other.jobs.get().unwrap().lock().unwrap().busy, 0);
    r.retire(&other);
    assert_eq!(r.chunks, [(-112, -224)]);
    Ok(())
}
