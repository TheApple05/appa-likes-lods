//! Coalesce detail for a tile already on screen. Level two alone used
//! more than half of all remeshes during a fresh 256-chunk flight. No
//! grouping at the seam, on edits or for a tile without a visible mesh.
use super::{ReducedColumns, Summary, TileKey, VecDeque};
use std::time::{Duration, Instant};

// Half the detail polling interval. Missing children never hold a partial
// update indefinitely. Count backing storage as well as group slots.
const WAIT: Duration = Duration::from_millis(125);
const MAX_BYTES: usize = 8 << 20;
const MAX_TILES: usize = 32;

struct Group {
    tile: TileKey,
    since: Instant,
    mask: u16,
    bytes: usize,
    members: Vec<Summary>,
}

impl Group {
    fn bit(&self, (cx, cz): (i32, i32)) -> Option<u16> {
        let level = self.tile.level;
        if (cx >> level, cz >> level) != (self.tile.x, self.tile.z) {
            return None;
        }
        let mask = (1 << level) - 1;
        Some(1 << ((cx & mask) + ((cz & mask) << level)))
    }
}

#[derive(Default)]
pub(super) struct Groups {
    waiting: VecDeque<Group>,
    bytes: usize,
}

impl Groups {
    pub fn contains(&self, chunk: (i32, i32)) -> bool {
        self.waiting
            .iter()
            .any(|group| group.bit(chunk).is_some_and(|bit| group.mask & bit != 0))
    }

    fn release(&mut self, at: usize, out: &mut VecDeque<Summary>) {
        let group = self.waiting.remove(at).unwrap();
        self.bytes -= group.bytes;
        out.extend(group.members);
    }

    pub fn before_observation(&mut self, chunk: (i32, i32), out: &mut VecDeque<Summary>) {
        if let Some(at) = self
            .waiting
            .iter()
            .position(|group| group.bit(chunk).is_some())
        {
            self.release(at, out);
        }
    }

    pub fn flush(&mut self, out: &mut VecDeque<Summary>) {
        while !self.waiting.is_empty() {
            self.release(0, out);
        }
    }

    pub fn expire(&mut self, now: Instant, out: &mut VecDeque<Summary>) {
        while self
            .waiting
            .front()
            .is_some_and(|group| now.duration_since(group.since) >= WAIT)
        {
            self.release(0, out);
        }
    }

    pub fn push(
        &mut self,
        tile: TileKey,
        chunk: (i32, i32),
        columns: ReducedColumns,
        asked: u64,
        now: Instant,
        out: &mut VecDeque<Summary>,
    ) {
        debug_assert!(matches!(tile.level, 1 | 2));
        let bytes = std::mem::size_of::<Summary>()
            + columns.columns.heap_bytes()
            + columns
                .levels
                .iter()
                .filter_map(|v| v.get())
                .map(|level| level.heap_bytes())
                .sum::<usize>();
        let at = self
            .waiting
            .iter()
            .position(|group| group.tile == tile)
            .unwrap_or_else(|| {
                self.waiting.push_back(Group {
                    tile,
                    since: now,
                    mask: 0,
                    bytes: 0,
                    members: Vec::new(),
                });
                self.waiting.len() - 1
            });
        let group = &mut self.waiting[at];
        let bit = group.bit(chunk).expect("planned leaf contains the chunk");
        let duplicate = group.mask & bit != 0;
        group.members.push(Summary::Detail(chunk, columns, asked));
        group.mask |= bit;
        group.bytes += bytes;
        self.bytes += bytes;
        // Release a repeated answer in arrival order. apply_summary still
        // checks each request's refresh cursor when the frame can take it.
        if duplicate || group.mask.count_ones() == 1 << (2 * tile.level) {
            self.release(at, out);
        }
        while self.waiting.len() > MAX_TILES || self.bytes > MAX_BYTES {
            self.release(0, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lod::Column;
    use std::sync::Arc;

    fn columns() -> ReducedColumns {
        ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default())))
    }

    #[test]
    fn coarse_children_release_together_and_keep_their_request_cursors() {
        let mut groups = Groups::default();
        let now = Instant::now();
        let mut out = VecDeque::new();
        for level in [1u8, 2] {
            let tile = TileKey {
                x: -1,
                z: -2,
                level,
            };
            let side = 1i32 << level;
            for i in 0..side * side {
                let p = (i % side - side, i / side - 2 * side);
                assert!(out.is_empty());
                groups.push(tile, p, columns(), i as u64, now, &mut out);
            }
            assert_eq!(out.len(), (side * side) as usize);
            assert_eq!(groups.bytes, 0);
            for (i, summary) in out.drain(..).enumerate() {
                assert!(matches!(summary, Summary::Detail(_,_,asked) if asked == i as u64));
            }
        }
    }

    #[test]
    fn partial_groups_release_on_deadline_edit_repetition_and_pressure() {
        let mut groups = Groups::default();
        let now = Instant::now();
        let mut out = VecDeque::new();
        let tile = TileKey {
            x: 0,
            z: 0,
            level: 2,
        };
        groups.push(tile, (0, 0), columns(), 0, now, &mut out);
        assert!(groups.contains((0, 0)) && !groups.contains((0, 1)));
        groups.expire(now + WAIT / 2, &mut out);
        assert!(out.is_empty());
        groups.expire(now + WAIT, &mut out);
        assert_eq!(out.len(), 1);
        groups.push(tile, (0, 0), columns(), 1, now, &mut out);
        groups.before_observation((0, 0), &mut out);
        assert_eq!(out.len(), 2);
        for i in 2..4 {
            groups.push(tile, (1, 1), columns(), i, now, &mut out);
        }
        assert_eq!(out.len(), 4);
        for x in 0..=MAX_TILES as i32 {
            groups.push(
                TileKey { x, ..tile },
                (x * 4, 0),
                columns(),
                22,
                now,
                &mut out,
            );
        }
        assert!(out.len() >= 5);
        groups.flush(&mut out);
        assert_eq!(out.len(), 5 + MAX_TILES);
        assert_eq!(groups.bytes, 0);
    }
}
