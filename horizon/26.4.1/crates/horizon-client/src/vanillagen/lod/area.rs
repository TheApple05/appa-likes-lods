//! Combine already requested neighbours. Every target still waits for
//! its nine feature writers. Adjacent batches now share the mutable proto
//! chunks along their common border as well as the feature ordering.
use super::{Arc, AtomicBool, BATCH, FeatureView, FxHashSet, Requests, batch_origin};

type Key = (i32, i32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Area {
    pub origin: Key,
    pub width: i32,
    pub depth: i32,
}

impl Area {
    pub fn square(origin: Key, size: i32) -> Self {
        Self {
            origin,
            width: size,
            depth: size,
        }
    }

    pub fn contains(self, (x, z): Key) -> bool {
        (self.origin.0..self.origin.0 + self.width).contains(&x)
            && (self.origin.1..self.origin.1 + self.depth).contains(&z)
    }

    pub fn joined(self) -> bool {
        self.width > BATCH || self.depth > BATCH
    }

    pub fn origins(self) -> impl Iterator<Item = Key> {
        let (x, z) = self.origin;
        (x..x + self.width)
            .step_by(BATCH as usize)
            .flat_map(move |i| {
                (z..z + self.depth)
                    .step_by(BATCH as usize)
                    .map(move |j| (i, j))
            })
    }

    /// A feature reads and may change any of its nine chunks. Walk back
    /// through the original order. If even one of those chunks is needed,
    /// keep the job and mark every one of its inputs. This keeps indirect
    /// dependencies, such as a tree outside the view blocking another tree.
    pub fn retain_features(&self, jobs: &mut Vec<Key>, wanted: impl Fn(Key) -> bool) {
        const SIDE: usize = (2 * BATCH + 6) as usize;
        const { assert!(SIDE <= 32) };
        let (ax, az) = self.origin;
        let mut need = [0u32; SIDE];
        for z in 0..self.depth {
            for x in 0..self.width {
                if wanted((ax + x, az + z)) {
                    need[(z + 3) as usize] |= 1 << (x + 3);
                }
            }
        }
        // Up to two extra centers and one terrain column on each edge.
        jobs.reverse();
        jobs.retain(|&(x, z)| {
            let bits = 7u32 << (x - ax + 2);
            let start = (z - az + 2) as usize;
            let rows = &mut need[start..start + 3];
            if rows.iter().all(|&row| row & bits == 0) {
                return false;
            }
            for row in rows {
                *row |= bits;
            }
            true
        });
        jobs.reverse();
    }

    // Prefer a complete square, then the earliest available side neighbour.
    // Don't overtake the head of the queue or take the last job of another
    // decoration thread. Bound the search independently of view distance.
    fn choose(head: Key, queued: &[Key], threads: usize) -> Self {
        let spare = queued.len().saturating_sub(threads);
        let mut area = Self::square(head, BATCH);
        if spare == 0 {
            return area;
        }
        let mut adjacent = FxHashSet::default();
        for key in queued.iter().take(16).copied().map(batch_origin) {
            let (dx, dz) = (key.0 - head.0, key.1 - head.1);
            if dx.abs().max(dz.abs()) != BATCH {
                continue;
            }
            adjacent.insert((dx, dz));
            if !area.joined() && (dx == 0 || dz == 0) {
                area = Self {
                    origin: (key.0.min(head.0), key.1.min(head.1)),
                    width: BATCH + dx.abs(),
                    depth: BATCH + dz.abs(),
                };
            }
        }
        if spare >= 3 {
            for dx in [-BATCH, BATCH] {
                for dz in [-BATCH, BATCH] {
                    if adjacent.contains(&(dx, 0))
                        && adjacent.contains(&(0, dz))
                        && adjacent.contains(&(dx, dz))
                    {
                        return Self::square((head.0 + dx.min(0), head.1 + dz.min(0)), 2 * BATCH);
                    }
                }
            }
        }
        area
    }
}

impl Requests {
    pub(super) fn claim(
        &mut self,
        threads: usize,
        ordinary: bool,
    ) -> (Area, Arc<AtomicBool>, Option<Arc<FeatureView>>) {
        let head = batch_origin(self.chunks[0]);
        let single = Area::square(head, BATCH);
        let mut area = single;
        let mut view = self.view_for(head);
        // Shapers and chunks beyond the ticket range keep their existing
        // independent order. No ticket map scales with the far radius.
        if ordinary && view.is_some() {
            let proposed = Area::choose(head, &self.chunks, threads);
            if proposed.joined() && proposed.origins().all(|key| self.view_for(key).is_some()) {
                area = proposed;
                view = self.view.clone();
            }
        }
        let cancel = self.start(head);
        if area.joined() {
            self.chunks.retain(|&key| !area.contains(key));
            for origin in area.origins() {
                if origin != head {
                    self.current.insert(origin, cancel.clone());
                }
            }
        }
        (area, cancel, view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn far_area_groups_only_waiting_neighbours_and_cancels_them_together() {
        let mut r = Requests::default();
        let pending = [(-1, 2), (-2, -2), (7, 0), (4, -5), (41, 2), (27, -18)];
        r.ask(&pending, [0, 0]);
        let (area, cancel, view) = r.claim(3, true);
        assert_eq!(area, Area::square((-8, -8), 16));
        assert!(view.is_some());
        assert_eq!(r.chunks, [(41, 2), (27, -18)]);
        assert_eq!(r.current.len(), 4);
        // The camera moved east. Only one member is still wanted.
        r.ask(&[(7, 2)], [640, 0]);
        assert!(!cancel.load(Ordering::Relaxed));
        assert!(r.chunks.is_empty());
        r.ask(&[(63, 0)], [960, 0]);
        assert!(cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn far_area_traces_earlier_features_through_outside_chunks() {
        let batch = Area::square((-16, -8), BATCH * 2);
        // A writes B's neighbourhood. B in turn affects C, the only
        // writer of the target. D touches B too late to affect C.
        let mut jobs = vec![
            (-18, -10),
            (-16, -8),
            (-6, -5),
            (-14, -6),
            (-16, -9),
            (1, 9),
        ];
        batch.retain_features(&mut jobs, |key| key == (-13, -5));
        assert_eq!(jobs, [(-18, -10), (-16, -8), (-14, -6)]);
        let all = |area: Area| {
            let (ax, az) = area.origin;
            (ax - 1..=ax + area.width)
                .flat_map(|x| (az - 1..=az + area.depth).map(move |z| (x, z)))
                .collect::<Vec<_>>()
        };
        let mut jobs = all(batch);
        batch.retain_features(&mut jobs, |_| true);
        assert_eq!(jobs, all(batch));
        batch.retain_features(&mut jobs, |_| false);
        assert!(jobs.is_empty());
    }

    #[test]
    fn far_area_preserves_shapers_sparse_requests_and_parallelism() {
        let mut r = Requests::default();
        r.ask(&[(3, 3), (10, 4), (2, -4), (10, -2)], [0, 0]);
        let queue = &r.chunks;
        assert_eq!(Area::choose((0, 0), queue, 4), Area::square((0, 0), 8));
        assert_eq!(
            Area::choose((0, 0), queue, 3),
            Area {
                origin: (0, 0),
                width: 16,
                depth: 8
            }
        );
        let (area, _, _) = r.claim(1, false);
        assert_eq!(area, Area::square((0, 0), 8));
        assert_eq!(r.chunks.len(), 3);
        let mut r = Requests::default();
        r.ask(&[(3, 3), (11, -5)], [0, 0]);
        assert_eq!(r.claim(1, true).0, Area::square((0, 0), 8));
    }
}
