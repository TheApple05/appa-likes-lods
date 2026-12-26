//! Temporary terrain for the overlapping two-chunk margins of far
//! decoration batches. Owned by one builder in one seed and dimension.
use super::*;

const MAX_CHUNKS: usize = 512;
const MAX_BYTES: usize = 32 << 20;

#[derive(Default)]
struct Retained {
    terrain: FxHashMap<(i32, i32), Arc<ProtoChunk>>,
    order: VecDeque<((i32, i32), usize)>,
    bytes: usize,
}

/// Nearby independent batches that can use undecorated copies.
/// A joined region can extend across two batch origins on each axis.
struct Neighbours {
    view: Option<Arc<FeatureView>>,
    upcoming: Vec<(i32, i32)>,
}

impl Neighbours {
    fn needs(&self, (x, z): (i32, i32)) -> bool {
        self.upcoming.iter().any(|&(ax, az)| {
            (ax - 2..ax + BATCH + 2).contains(&x) && (az - 2..az + BATCH + 2).contains(&z)
        })
    }
}

#[derive(Default)]
pub(super) struct Halo {
    cache: Arc<Mutex<Retained>>,
    neighbours: Option<Neighbours>,
    pub(super) footprint: Option<DetailFootprint>,
}

impl Halo {
    pub(super) fn view(&self) -> Option<&FeatureView> {
        self.neighbours.as_ref()?.view.as_deref()
    }

    /// The neighbour list affects only admission. Changed requests can always
    /// read an existing copy, and misses always use the ordinary generator.
    pub(super) fn for_batch(
        &self,
        origin: (i32, i32),
        view: Option<Arc<FeatureView>>,
        upcoming: impl Iterator<Item = (i32, i32)>,
    ) -> Self {
        let upcoming = upcoming
            .take(12)
            .filter(|&(x, z)| (x - origin.0).abs().max((z - origin.1).abs()) <= 2 * BATCH)
            .collect();
        Self {
            cache: self.cache.clone(),
            neighbours: Some(Neighbours { view, upcoming }),
            footprint: None,
        }
    }

    /// A joined job can be several batches wide. Share the same bounded
    /// store and select only margins adjacent to another requested batch.
    pub(super) fn for_group(&self, origins: &[(i32, i32)], queued: &[(i32, i32)]) -> Self {
        let upcoming = queued
            .iter()
            .copied()
            .map(batch_origin)
            .take(32)
            .filter(|&(x, z)| {
                origins
                    .iter()
                    .any(|&(a, b)| x.abs_diff(a).max(z.abs_diff(b)) <= BATCH as u32)
            })
            .collect();
        Self {
            cache: self.cache.clone(),
            neighbours: Some(Neighbours {
                view: None,
                upcoming,
            }),
            footprint: None,
        }
    }

    /// Never reuse the result of decorating a neighbour. Each worker gets
    /// fresh storage, including all heightmaps and scheduled state, before
    /// it replays the normal feature order. No lock covers generation.
    pub(super) fn terrain(
        &self,
        worker: &mut GeneratorWorker,
        key: (i32, i32),
    ) -> Result<ProtoChunk, GeneratorError> {
        let shared = |v: i32| !(2..BATCH - 2).contains(&v.rem_euclid(BATCH));
        if !shared(key.0) && !shared(key.1) {
            return worker.generate_proto(ChunkPos::new(key.0, key.1));
        }
        let hit = self.cache.lock().unwrap().terrain.get(&key).cloned();
        if let Some(fresh) = hit.and_then(|proto| proto.copy_for_preview()) {
            return Ok(fresh);
        }
        let chunk = worker.generate_proto(ChunkPos::new(key.0, key.1))?;
        if self.neighbours.as_ref().is_none_or(|n| n.needs(key))
            && let Some(fresh) = chunk.copy_for_preview()
        {
            let bytes = fresh.heap_bytes().into_iter().sum::<usize>();
            if bytes <= MAX_BYTES {
                let mut retained = self.cache.lock().unwrap();
                if !retained.terrain.contains_key(&key) {
                    while retained.terrain.len() >= MAX_CHUNKS || retained.bytes + bytes > MAX_BYTES
                    {
                        let (old, cost) = retained.order.pop_front().unwrap();
                        retained.terrain.remove(&old);
                        retained.bytes -= cost;
                    }
                    retained.bytes += bytes;
                    retained.order.push_back((key, bytes));
                    retained.terrain.insert(key, Arc::new(fresh));
                }
            }
        }
        Ok(chunk)
    }
}
