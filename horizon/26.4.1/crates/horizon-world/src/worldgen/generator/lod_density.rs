//! A Full tile of stride 4, 2 or 1 evaluates final density at exactly
//! the same four-block lattice, then reconstructs different columns.
//! Copy just the common samples before interpolation. In particular the
//! parent never supplies a biome, a surface, or an answer to a steep probe.
use super::{DensityVolume, OnceLock, RwLock, shard_of};
use std::collections::VecDeque;

const SHARDS: usize = 16;
const BYTES: usize = (8 << 20) / SHARDS;
const ENTRIES: usize = 64;

#[derive(Default)]
struct Shard {
    bytes: usize,
    parents: VecDeque<(DensityVolume, Box<[f32]>)>,
}

/// Owned by one immutable seeded generator. Keep independent samplers
/// independent on contention too. Missing a reuse opportunity is harmless.
#[derive(Default)]
pub(super) struct Lattices {
    pub(super) independent: OnceLock<bool>,
    shards: [RwLock<Shard>; SHARDS],
}

impl Lattices {
    fn shard(&self, volume: DensityVolume) -> &RwLock<Shard> {
        let [x, _, z] = volume.minimum();
        &self.shards[shard_of((x.div_euclid(64), z.div_euclid(64)), SHARDS)]
    }

    pub(super) fn fill(&self, volume: DensityVolume, out: &mut [f32]) -> bool {
        let Ok(shard) = self.shard(volume).try_read() else {
            return false;
        };
        let [_, height, width] = volume.sizes();
        for (parent, values) in shard.parents.iter().rev() {
            if parent.steps() != volume.steps()
                || parent.sizes()[1] != height
                || parent.minimum()[1] != volume.minimum()[1]
            {
                continue;
            }
            let Some(first) = parent.index_of_block(volume.minimum()) else {
                continue;
            };
            if parent.index_of_block(volume.maximum()).is_none() {
                continue;
            }
            // Y is contiguous, then Z, then X. The parent's row
            // pitch is longer than a child's, even in the first child.
            let pitch = height * parent.sizes()[2];
            for (x, row) in out.chunks_exact_mut(height * width).enumerate() {
                let start = first + x * pitch;
                row.copy_from_slice(&values[start..start + row.len()]);
            }
            return true;
        }
        false
    }

    pub(super) fn remember(&self, volume: DensityVolume, values: &[f32]) {
        let bytes = std::mem::size_of_val(values);
        if bytes > BYTES || volume.sizes()[0] < 9 {
            return;
        }
        let Ok(mut shard) = self.shard(volume).try_write() else {
            return;
        };
        if shard.parents.iter().any(|(v, _)| *v == volume) {
            return;
        }
        while shard.bytes + bytes > BYTES || shard.parents.len() == ENTRIES {
            let (_, old) = shard.parents.pop_front().unwrap();
            shard.bytes -= std::mem::size_of_val(&*old);
        }
        shard.parents.push_back((volume, values.into()));
        shard.bytes += bytes;
    }

    pub(super) fn clear(&self) {
        for shard in &self.shards {
            *shard.write().unwrap() = Shard::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_lattice_copies_only_matching_density_nodes_and_bounds_its_store() {
        let store = Lattices::default();
        let grid = |x, y, z, n, h, step| {
            DensityVolume::new([n, h, n], [x, y, z], [step, 8, step]).unwrap()
        };
        let parent = grid(-64, -64, -128, 17, 49, 4);
        let original: Vec<_> = (0..parent.size())
            .map(|i| (i as f32 - 2000.) * 0.015625)
            .collect();
        store.remember(parent, &original);
        for tx in 0..4 {
            for tz in 0..4 {
                let x = -64 + tx * 16;
                let z = -128 + tz * 16;
                let child = grid(x, -64, z, 5, 49, 4);
                let mut dst = vec![f32::NAN; child.size()];
                assert!(store.fill(child, &mut dst));
                for (i, value) in dst.into_iter().enumerate() {
                    let pos = [
                        x + (i / (49 * 5)) as i32 * 4,
                        -64 + (i % 49) as i32 * 8,
                        z + ((i / 49) % 5) as i32 * 4,
                    ];
                    assert_eq!(value, original[parent.index_of_block(pos).unwrap()]);
                }
            }
        }
        for wrong in [
            grid(-62, -64, -128, 5, 49, 4),
            grid(-64, -64, -128, 5, 49, 8),
            grid(-64, -56, -128, 5, 49, 4),
            grid(-64, -64, -128, 5, 48, 4),
            grid(-8, -64, -128, 5, 49, 4),
        ] {
            let mut dst = vec![0.; wrong.size()];
            assert!(!store.fill(wrong, &mut dst));
            assert!(dst.iter().all(|&v| v == 0.));
        }
        for n in 1..24 {
            store.remember(grid(-64, n * 8, -128, 17, 49, 4), &original);
        }
        assert!(store.shard(parent).read().unwrap().bytes <= BYTES);
        let mut dst = vec![0.; parent.size()];
        assert!(!store.fill(parent, &mut dst));
        assert!(store.fill(grid(-64, 184, -128, 17, 49, 4), &mut dst));
        store.clear();
        assert!(!store.fill(grid(-64, 184, -128, 17, 49, 4), &mut dst));
    }
}
