//! Sparse parents of tiles already read at one chunk per column. Never
//! visit individual chunk records to fill a coarser view. A missing child
//! keeps its whole cell on the normal generator path.
use super::*;

const BYTES: usize = 256 * 4;

fn complete(current: &[u32; 256], stored: &[u8; BYTES], x: usize, z: usize, side: usize) -> bool {
    (z..z + side).all(|dz| {
        (x..x + side).all(|dx| {
            let i = dz * 16 + dx;
            current[i] != 0 && current[i].to_le_bytes() == stored[i * 4..i * 4 + 4]
        })
    })
}

fn still_current(save: &SaveDir, mut since: u64, x: i32, z: i32) -> bool {
    match save.far_changes().since(&mut since) {
        far_changes::Changed::All => false,
        far_changes::Changed::Chunks(changed) => !changed
            .iter()
            .any(|&(cx, cz)| cx >> 4 == x >> 4 && cz >> 4 == z >> 4),
    }
}

impl SaveDir {
    pub(in crate::save) fn keep_footprint(
        &self,
        x: i32,
        z: i32,
        since: u64,
        saved: &[Option<Column>],
    ) {
        let Some(summaries) = self.outstanding.summaries.get() else {
            return;
        };
        let Some(mut revisions) = self.far_footprint(x, z) else {
            return;
        };
        if !still_current(self, since, x, z) {
            return;
        }
        let now = (summaries.clock)();
        let mut stamps = [0u8; BYTES];
        for (i, stamp) in revisions.iter_mut().enumerate() {
            if saved[i].is_none() || u64::from(*stamp) >= now {
                *stamp = 0;
            }
            stamps[i * 4..i * 4 + 4].copy_from_slice(&stamp.to_le_bytes());
        }
        let key = crc32fast::hash(&stamps);
        let store = &summaries.footprints;
        if store.revision(x >> 4, z >> 4) == Some(key)
            || !(0..64).any(|i| complete(&revisions, &stamps, (i % 8) * 2, (i / 8) * 2, 2))
        {
            return;
        }
        let columns = std::array::from_fn(|i| saved[i].clone().unwrap_or_default());
        let mut payload = stamps.to_vec();
        payload.extend_from_slice(&encode_reduced(
            &Reduced::with_models(&columns, &summaries.hanging),
            true,
        ));
        // A save racing this write cannot authorize old data. Parents are
        // used only after comparing each source revision on the read side.
        store.write(x >> 4, z >> 4, key, &payload);
    }

    /// A tile at 32 or 64 blocks per cell needs at most four or sixteen
    /// sparse records. An empty index needs no region header reads.
    pub(in crate::save) fn read_footprints(
        &self,
        x: i32,
        z: i32,
        side: i32,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Vec<Option<Column>> {
        let Some(summaries) = self.outstanding.summaries.get() else {
            return Vec::new();
        };
        let store = &summaries.footprints;
        let mut result = Vec::new();
        for dz in 0..side {
            for dx in 0..side {
                if stop.load(Ordering::Relaxed) {
                    return Vec::new();
                }
                let (cx, cz) = (x + dx * 16, z + dz * 16);
                let (px, pz) = (cx >> 4, cz >> 4);
                let Some(key) = store.revision(px, pz) else {
                    continue;
                };
                let Some((stamps, reduced)) = store.read(px, pz, key, |data| {
                    let (stamps, body) = data.split_first_chunk::<BYTES>()?;
                    Some((*stamps, decode_reduced(body, true)?))
                }) else {
                    continue;
                };
                let since = self.far_changes().end();
                let Some(current) = self.far_footprint(cx, cz) else {
                    continue;
                };
                if !still_current(self, since, cx, cz) {
                    continue;
                }
                let side = side as usize;
                for j in (0..16).step_by(side) {
                    for i in (0..16).step_by(side) {
                        if complete(&current, &stamps, i, j, side) {
                            if result.is_empty() {
                                result.resize(256, None);
                            }
                            let row = (dz as usize * 16 + j) / side;
                            let col = (dx as usize * 16 + i) / side;
                            result[row * 16 + col] = reduced.column(i, j, side).cloned();
                        }
                    }
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_missing_or_stale_chunk_only_disqualifies_its_parents() {
        let mut current = [78; 256];
        let mut stored = [0u8; BYTES];
        for slot in stored.chunks_exact_mut(4) {
            slot.copy_from_slice(&78u32.to_le_bytes());
        }
        assert!(complete(&current, &stored, 4, 12, 4));
        current[15 * 16 + 7] = 79;
        assert!(!complete(&current, &stored, 4, 12, 4));
        assert!(!complete(&current, &stored, 6, 14, 2));
        assert!(complete(&current, &stored, 4, 14, 2));
        current[0] = 0;
        stored[..4].fill(0);
        assert!(!complete(&current, &stored, 0, 0, 2));
    }
}
