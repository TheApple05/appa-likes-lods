//! View turns change the order of missing work, never quadtree membership.
//! Keep a share for the panorama so a stationary view still converges.
use super::{BACKDROP, MAX_LEVEL, SEAM, TileKey, Wanted, ZoomAim};
use std::{cmp::Reverse, collections::BinaryHeap};

/// Keep two frames' worth of jobs ready, subject to a floor that leaves
/// work for every worker through scheduling jitter and a fixed ceiling.
/// Cold samples can take tens of milliseconds, while a warm cache can
/// deliver a whole queue between frames. Grow on a burst, decay gradually.
pub(super) struct Window {
    floor: usize,
    target: usize,
}
impl Window {
    pub fn new(workers: usize) -> Self {
        let floor = (workers * 4).max(16);
        Self {
            floor,
            target: floor,
        }
    }
    pub fn observe(&mut self, finished: usize) {
        self.target = self
            .floor
            .max(finished.saturating_mul(2))
            .max(self.target - self.target.div_ceil(16));
    }
    pub fn limit(&self, ceiling: usize) -> usize {
        self.target.min(ceiling)
    }
}

#[derive(Default)]
pub(super) struct Requests {
    forward: BinaryHeap<Reverse<Wanted>>,
    foreground: BinaryHeap<Reverse<Wanted>>,
    rim: BinaryHeap<Reverse<Wanted>>,
    sky: BinaryHeap<Reverse<Wanted>>,
    near_sq: Option<i64>,
    rest: BinaryHeap<Reverse<Wanted>>,
    issued: u32,
    view: Option<ZoomAim>,
    micros: [u64; MAX_LEVEL as usize + 1],
    typical: u64,
}

impl Requests {
    pub fn empty(&self) -> bool {
        self.forward.is_empty()
            && self.rest.is_empty()
            && self.foreground.is_empty()
            && self.rim.is_empty()
            && self.sky.is_empty()
    }
    pub fn clear(&mut self) {
        self.forward.clear();
        self.rest.clear();
        self.foreground.clear();
        self.rim.clear();
        self.sky.clear();
        self.near_sq = None;
    }
    /// Reserve front slots outside the near renderer's footprint. A teleport
    /// otherwise spends the first several hundred jobs making stand-ins for
    /// the same chunks that the near workers are already about to deliver.
    pub fn share_first_view(&mut self, near_chunks: i32) {
        debug_assert!(self.empty());
        self.near_sq = Some((i64::from(near_chunks.max(0)) * 16).pow(2));
    }
    pub fn look(&mut self, view: Option<ZoomAim>) -> bool {
        let changed = self.view != view;
        self.view = view;
        changed
    }
    pub fn visible(&self, key: TileKey, camera: [i32; 2]) -> bool {
        self.view.is_none_or(|view| view.covers(key, camera))
    }
    /// Decoration cost is per chunk. Prefer the view, but admit nearby
    /// work behind the player before foreground chunks twice as far away.
    /// A hard front/back split filled the outer rings before a short turn.
    pub fn detail_cost(&self, key: TileKey, camera: [i32; 2]) -> i64 {
        let d2 = key.reach(camera);
        if self.visible(key, camera) {
            d2
        } else {
            d2.saturating_mul(4)
        }
    }
    pub fn sampled(&mut self, key: TileKey, micros: u64) {
        let avg = &mut self.micros[key.level as usize];
        // Cap the effect of an interrupted worker or a single index open.
        let cost = micros.clamp(1, 1_000_000);
        *avg = if *avg == 0 {
            cost
        } else {
            (*avg * 7 + cost + 4) / 8
        };
        self.typical = if self.typical == 0 {
            cost
        } else {
            (self.typical * 31 + cost + 16) / 32
        };
    }
    pub fn push(&mut self, mut wanted: Wanted, camera: [i32; 2]) {
        if self.view.is_none() {
            self.forward.push(Reverse(wanted));
            return;
        }
        let key = wanted.key();
        if wanted.class != SEAM {
            // Chebyshev distance makes diagonal tiles nearer than the gaps
            // straight ahead. Rank by radial distance, including half the
            // tile width so a giant cell just touching a ring cannot win.
            let size = f64::from(key.size());
            let distance = (key.reach(camera) as f64).sqrt() + size * 0.5;
            let cost = self.micros[key.level as usize];
            let weight = if cost == 0 {
                1.0
            } else {
                (cost as f64 / self.typical as f64).clamp(0.25, 4.0)
            };
            let divisor = if wanted.class == BACKDROP {
                // Area alone favours a distant skyline over a missing strip
                // beside the near chunks. Within the 16-chunk transition,
                // give small parents a comparable share of the first view.
                const NEAR_WIDTH: f64 = 16.0 * 16.0;
                size * size + NEAR_WIDTH * NEAR_WIDTH
            } else {
                size
            };
            wanted.distance = (1024.0 * distance * distance * weight / divisor) as i64;
        }
        if !self.visible(key, camera) {
            self.rest.push(Reverse(wanted));
        } else if let Some(near) = self.near_sq
            && wanted.class == BACKDROP
        {
            if key.reach(camera) < near {
                self.foreground.push(Reverse(wanted));
            } else {
                self.sky.push(Reverse(wanted));
            }
        } else if wanted.class == SEAM && self.near_sq.is_some_and(|near| key.reach(camera) >= near)
        {
            self.rim.push(Reverse(wanted));
        } else {
            self.forward.push(Reverse(wanted));
        }
    }
    pub fn pop(&mut self) -> Option<Wanted> {
        // In front, fill the join, the backdrop and the near stand-ins
        // together. Never spend a reserved slot on final refinement while
        // first coverage is missing. Every fourth job still serves a turn.
        let reserved = match self.issued % 4 {
            0 => self.foreground.pop(),
            1 => self.sky.pop(),
            2 if self
                .forward
                .peek()
                .is_some_and(|Reverse(w)| w.class == SEAM) =>
            {
                self.forward.pop()
            }
            3 => self.rest.pop(),
            _ => None,
        };
        reserved
            .or_else(|| self.foreground.pop())
            .or_else(|| self.rim.pop())
            .or_else(|| self.sky.pop())
            .or_else(|| self.forward.pop())
            .or_else(|| self.rest.pop())
            .map(|Reverse(w)| w)
    }
    pub fn issued(&mut self) {
        // Count only jobs actually scheduled. Pending or canceled entries
        // must not consume the panorama's time.
        self.issued = self.issued.wrapping_add(1);
    }
}

impl Wanted {
    pub(super) fn key(self) -> TileKey {
        TileKey {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nearby_detail_beats_a_distant_forward_batch_on_both_headings() {
        let mut requests = Requests::default();
        for yaw in [0.0, 180.0] {
            requests.look(ZoomAim::new(yaw, 70., 2.));
            let cost = |z: i32| {
                let z = if yaw == 0.0 { z } else { -z - 1 };
                requests.detail_cost(TileKey { x: 0, z, level: 0 }, [0, 0])
            };
            assert!(cost(16) < cost(-17));
            assert!(cost(-17) < cost(48));
        }
    }
    #[test]
    fn burst_absorption_recovers_to_a_short_queue_on_expensive_work() {
        let mut window = Window::new(8);
        let initial = window.limit(256);
        for n in [32, 64, 128, 256] {
            window.observe(n);
            assert_eq!(window.limit(256), (2 * n).min(256));
        }
        for _ in 0..100 {
            window.observe(1);
        }
        assert_eq!(window.limit(256), initial);
        assert!(initial >= 8);
        assert_eq!(window.limit(4), 4);
    }
    #[test]
    fn temporary_rows_share_the_first_view_with_the_skyline_and_turns() {
        let mut jobs = Requests::default();
        jobs.look(ZoomAim::new(0., 70., 2.));
        jobs.share_first_view(12);
        for (class, level, z) in [
            (SEAM, 0, 1),
            (BACKDROP, 2, 7),
            (BACKDROP, 2, 2),
            (SEAM, 0, -4),
            (BACKDROP, 1, 3),
        ] {
            jobs.push(
                Wanted {
                    class,
                    level,
                    z,
                    x: 0,
                    overlap: false,
                    distance: i64::from(i32::abs(z)),
                },
                [0, 0],
            );
        }
        let mut first = Vec::new();
        for _ in 0..4 {
            first.push(jobs.pop().unwrap().z);
            jobs.issued();
        }
        assert!(matches!(first[0], 2 | 3));
        assert_eq!(&first[1..], &[7, 1, -4]);
        assert!(!jobs.empty());
        jobs.clear();
        assert!(jobs.empty());
    }

    #[test]
    fn first_front_jobs_include_the_join_and_the_horizon_even_on_a_teleport() {
        let mut requests = Requests::default();
        requests.look(ZoomAim::new(0., 70., 2.));
        requests.share_first_view(12);
        for (class, level, z) in [
            (SEAM, 0, 1),
            (SEAM, 0, 2),
            (SEAM, 0, 3),
            (SEAM, 0, 13),
            (SEAM, 0, -3),
            (BACKDROP, 2, 5),
            (BACKDROP, 2, 6),
            (super::super::REST, 0, 18),
        ] {
            requests.push(
                Wanted {
                    class,
                    overlap: false,
                    distance: i64::from(i32::abs(z)),
                    x: 0,
                    z,
                    level,
                },
                [0, 0],
            );
        }
        let mut order = Vec::new();
        while !requests.empty() {
            order.push(requests.pop().unwrap().z);
            requests.issued();
        }
        assert_eq!(order, [13, 5, 1, -3, 6, 2, 3, 18]);
        requests.clear();
        assert!(requests.pop().is_none());
    }

    #[test]
    fn turning_prefers_newly_visible_tiles_and_keeps_both_sides_moving() {
        for yaw in [0.0, 180.0] {
            let mut requests = Requests::default();
            requests.look(ZoomAim::new(yaw, 70., 2.));
            for z in [-9, -8, -7, -6, 6, 7, 8, 9] {
                requests.push(
                    Wanted {
                        class: SEAM,
                        overlap: false,
                        distance: i64::from(i32::abs(z)),
                        x: 0,
                        z,
                        level: 0,
                    },
                    [0, 0],
                );
            }
            let mut order = Vec::new();
            while let Some(w) = requests.pop() {
                order.push(requests.visible(w.key(), [0, 0]));
                requests.issued();
            }
            assert_eq!(order.len(), 8);
            assert!(order[0] && order[1] && order[2]);
            assert!(!order[3]);
            assert_eq!(order.iter().filter(|&&front| front).count(), 4);
        }
    }
}
