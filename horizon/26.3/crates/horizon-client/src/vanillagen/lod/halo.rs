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

/// Snapshot of the neighbours that can use an undecorated copy. Bit
/// (dz + 1) * 3 + dx + 1 is the neighbouring batch at offset (dx, dz).
struct Neighbours {
    origin: (i32, i32),
    mask: u16,
}

impl Neighbours {
    fn needs(&self, key: (i32, i32)) -> bool {
        let side = |offset| {
            if offset < 2 {
                -1
            } else if offset >= BATCH - 2 {
                1
            } else {
                0
            }
        };
        let dx = side(key.0 - self.origin.0);
        let dz = side(key.1 - self.origin.1);
        let wanted = |x: i32, z: i32| self.mask & (1 << ((z + 1) * 3 + x + 1)) != 0;
        wanted(dx, 0) || wanted(0, dz) || wanted(dx, dz)
    }
}

#[derive(Default)]
pub(super) struct Halo(Arc<Mutex<Retained>>, Option<Neighbours>);

impl Halo {
    /// A snapshot affects only admission. Changed requests can always
    /// read an existing copy, and misses always use the ordinary generator.
    pub(super) fn for_batch(
        &self,
        origin: (i32, i32),
        upcoming: impl Iterator<Item = (i32, i32)>,
    ) -> Self {
        let mut mask = 0;
        for (x, z) in upcoming.take(12) {
            let dx = (x - origin.0) / BATCH;
            let dz = (z - origin.1) / BATCH;
            if dx.abs().max(dz.abs()) == 1 {
                mask |= 1 << ((dz + 1) * 3 + dx + 1);
            }
        }
        Self(self.0.clone(), Some(Neighbours { origin, mask }))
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
        let hit = self.0.lock().unwrap().terrain.get(&key).cloned();
        if let Some(fresh) = hit.and_then(|proto| proto.copy_for_preview()) {
            return Ok(fresh);
        }
        let chunk = worker.generate_proto(ChunkPos::new(key.0, key.1))?;
        if self.1.as_ref().is_none_or(|n| n.needs(key))
            && let Some(fresh) = chunk.copy_for_preview()
        {
            let bytes = fresh.heap_bytes().into_iter().sum::<usize>();
            if bytes <= MAX_BYTES {
                let mut retained = self.0.lock().unwrap();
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
