//! Group resident fine tiles at upload, not at every draw. Each tile lives in
//! just one map. Tiles at least a cell wide have nothing to share a test with.
use super::{
    Bounds, DVec3, Frustum, FxHashMap, FxHashSet, Instant, SectionGpu, Tile, TileKey, Visible,
};

const WIDTH: i32 = 128;
type Coord = (i32, i32);
type Members<M> = FxHashMap<TileKey, Tile<M>>;

fn cell(key: TileKey) -> Option<Coord> {
    (key.size() < WIDTH).then(|| {
        let [x, _, z] = key.origin();
        (x.div_euclid(WIDTH), z.div_euclid(WIDTH))
    })
}

struct Cell<M> {
    tiles: Members<M>,
    bounds: Bounds,
}

impl<M> Cell<M> {
    fn intersects(&self, (x, z): Coord, camera: DVec3, view: &Frustum) -> bool {
        // Bound origins and local offsets separately. Subtract the camera
        // before adding offsets, just like Bounds::visible: even at a clip
        // plane rounding cannot put a member outside this box. A mod's warp
        // need not give nested envelopes, so only test its individual tiles.
        if self.tiles.len() == 1 || view.warp.is_some() {
            return true;
        }
        let first = DVec3::new(f64::from(x * WIDTH), 0.0, f64::from(z * WIDTH));
        let last = first + DVec3::new(WIDTH as f64, 0.0, WIDTH as f64);
        view.intersects(
            (first - camera + self.bounds.min.as_dvec3()).as_vec3(),
            (last - camera + self.bounds.max.as_dvec3()).as_vec3(),
        )
    }
}

/// Prepared for an unwarped, single-pass view. The near instance prefix
/// can change while the far terrain remains completely still.
struct Solid {
    band: u32,
    tile: u32,
    indices: u32,
    base: u32,
    page: u32,
}

pub(in crate::gfx) struct Tiles<M = SectionGpu> {
    coarse: Members<M>,
    fine: FxHashMap<Coord, Cell<M>>,
    len: usize,
    /// The renderer gives this vector back after drawing. A settled view can
    /// keep its exact leaf order without walking and sorting again.
    sorted: Vec<Visible>,
    ancestors: FxHashSet<TileKey>,
    settled: Option<(DVec3, [glam::Vec4; 6])>,
    repeated: bool,
    solid_eye: Option<glam::Vec3>,
    solids: Vec<Solid>,
}

impl<M> Default for Tiles<M> {
    fn default() -> Self {
        Self {
            coarse: Default::default(),
            fine: Default::default(),
            len: 0,
            sorted: Vec::new(),
            ancestors: Default::default(),
            settled: None,
            repeated: false,
            solid_eye: None,
            solids: Vec::new(),
        }
    }
}

impl<M> Tiles<M> {
    pub(super) fn insert(&mut self, key: TileKey, tile: Tile<M>) {
        self.settled = None;
        let Some(coord) = cell(key) else {
            self.len += usize::from(self.coarse.insert(key, tile).is_none());
            return;
        };
        let group = self.fine.entry(coord).or_insert_with(|| Cell {
            tiles: Default::default(),
            bounds: tile.bounds,
        });
        // Grow until the cell empties. Removing a member or expiring a
        // stand-in can only make the test more conservative.
        group.bounds.include(tile.bounds);
        if let Some(old) = &tile.previous {
            group.bounds.include(old.bounds);
        }
        self.len += usize::from(group.tiles.insert(key, tile).is_none());
    }

    pub(super) fn remove(&mut self, key: &TileKey) -> Option<Tile<M>> {
        self.settled = None;
        let tile = if let Some(coord) = cell(*key) {
            let group = self.fine.get_mut(&coord)?;
            let tile = group.tiles.remove(key)?;
            if group.tiles.is_empty() {
                self.fine.remove(&coord);
            }
            tile
        } else {
            self.coarse.remove(key)?
        };
        self.len -= 1;
        Some(tile)
    }

    pub(in crate::gfx) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(in crate::gfx) fn get(&self, key: &TileKey) -> Option<&Tile<M>> {
        match cell(*key) {
            Some(coord) => self.fine.get(&coord)?.tiles.get(key),
            None => self.coarse.get(key),
        }
    }

    pub(super) fn get_mut(&mut self, key: &TileKey) -> Option<&mut Tile<M>> {
        self.settled = None;
        self.lookup_mut(key)
    }

    fn lookup_mut(&mut self, key: &TileKey) -> Option<&mut Tile<M>> {
        match cell(*key) {
            Some(coord) => self.fine.get_mut(&coord)?.tiles.get_mut(key),
            None => self.coarse.get_mut(key),
        }
    }

    pub(in crate::gfx) fn iter(&self) -> impl Iterator<Item = (&TileKey, &Tile<M>)> {
        self.coarse
            .iter()
            .chain(self.fine.values().flat_map(|c| &c.tiles))
    }

    pub(in crate::gfx) fn values(&self) -> impl Iterator<Item = &Tile<M>> {
        self.iter().map(|(_, t)| t)
    }

    pub(in crate::gfx) fn values_mut(&mut self) -> impl Iterator<Item = &mut Tile<M>> {
        self.settled = None;
        self.coarse
            .values_mut()
            .chain(self.fine.values_mut().flat_map(|c| c.tiles.values_mut()))
    }

    pub(super) fn into_tiles(self) -> impl Iterator<Item = Tile<M>> {
        self.coarse
            .into_values()
            .chain(self.fine.into_values().flat_map(|c| c.tiles.into_values()))
    }

    /// Gives back the capacity a larger far view grew the maps to but the
    /// tiles that left no longer use (`Renderer::release_settled_memory`,
    /// #19332): the tiles that stay keep theirs.
    pub(in crate::gfx) fn shrink_to_fit(&mut self) {
        self.ancestors.clear();
        self.ancestors.shrink_to_fit();
        self.sorted.shrink_to_fit();
        self.solids.shrink_to_fit();
        self.coarse.shrink_to_fit();
        self.fine.shrink_to_fit();
        for cell in self.fine.values_mut() {
            cell.tiles.shrink_to_fit();
        }
    }

    pub(in crate::gfx) fn heap_bytes(&self) -> usize {
        let capacity = self.coarse.capacity()
            + self
                .fine
                .values()
                .map(|c| c.tiles.capacity())
                .sum::<usize>();
        capacity * (size_of::<TileKey>() + size_of::<Tile<M>>() + 1)
            + self.fine.capacity() * (size_of::<Coord>() + size_of::<Cell<M>>() + 1)
            + self.ancestors.capacity() * (size_of::<TileKey>() + 1)
            + self.sorted.capacity() * size_of::<Visible>()
            + self.solids.capacity() * size_of::<Solid>()
    }

    pub(super) fn visible(
        &self,
        camera: DVec3,
        view: &Frustum,
        now: Instant,
        out: &mut Vec<Visible>,
    ) -> bool {
        let whole = now.checked_sub(super::FADE);
        let mut settled = true;
        let fine = self.fine.iter().filter_map(|(&coord, group)| {
            group
                .intersects(coord, camera, view)
                .then_some(&group.tiles)
        });
        for tiles in std::iter::once(&self.coarse).chain(fine) {
            for (&key, tile) in tiles {
                if let Some(v) = tile.visible(key, camera, view, now, whole) {
                    settled &= v.fade == 0;
                    out.push(v);
                }
            }
        }
        settled
    }

    /// Take ownership through presentation, as for the shadow and near lists.
    /// A new list also invalidates its solid commands. Keep occlusion and
    /// translucent draws live even while reusing the frustum candidates.
    pub(in crate::gfx) fn take_visible(
        &mut self,
        camera: DVec3,
        view: Option<&Frustum>,
        now: Instant,
        scratch: &mut Vec<Visible>,
    ) -> Vec<Visible> {
        let mut out = std::mem::take(&mut self.sorted);
        let previous = self.settled.take();
        self.repeated = false;
        let Some(view) = view else {
            self.solid_eye = None;
            self.solids.clear();
            out.clear();
            return out;
        };
        // A mod's warp can change independently of its clip planes.
        let fixed = view.warp.is_none().then_some((camera, view.planes));
        if !out.is_empty() && fixed.is_some() && previous == fixed {
            self.settled = fixed;
            self.repeated = true;
            return out;
        }
        self.solid_eye = None;
        self.solids.clear();
        out.clear();
        let settled = self.visible(camera, view, now, &mut out);
        // A child can publish before its siblings. Neither it nor its
        // uncut parent has to be fading or retiring yet. Use the draws
        // themselves so a held mesh also gets ordered until it disappears.
        let top = out.iter().map(|v| v.key.level).max().unwrap_or(0);
        if top > 0 {
            self.ancestors.clear();
            for v in &out {
                super::add_ancestors(&mut self.ancestors, v.key, top);
            }
            for v in &mut out {
                v.backing = v.key.level > 0 && self.ancestors.contains(&v.key);
            }
        }
        super::sort_visible(&mut out, scratch);
        if settled {
            self.settled = fixed;
        }
        out
    }

    pub(in crate::gfx) fn restore_visible(&mut self, sorted: Vec<Visible>) {
        self.sorted = sorted;
    }

    /// No extra copy during flight. Only record a list once we have used
    /// the same settled tiles twice. Remember the projection center too:
    /// it determines which faces the side test leaves out.
    pub(in crate::gfx) fn remember_solids(
        &mut self,
        eye: glam::Vec3,
        near: usize,
        tiles: &[Visible],
        draws: &[[u32; 5]],
        pages: &[(u32, Option<u32>)],
    ) {
        if !self.repeated || self.settled.is_none() {
            return;
        }
        self.solid_eye = None;
        self.solids.clear();
        // Keep at most 4 MiB of optional commands.
        if draws.len() > (4 << 20) / size_of::<Solid>() {
            return;
        }
        debug_assert_eq!(draws.len(), pages.len());
        self.solids.reserve_exact(draws.len());
        self.solids.extend(draws.iter().zip(pages).map(
            |(&[indices, instances, first, base, index], &(page, sorted))| {
                debug_assert_eq!((instances, first, sorted), (1, 0, None));
                let tile = index - near as u32;
                Solid {
                    band: crate::gfx::page_runs::distance_band(tiles[tile as usize].distance)
                        as u32,
                    tile,
                    indices,
                    base,
                    page,
                }
            },
        ));
        // PageRuns is stable within (band, page). Group just the far
        // suffix once in the same order. Subsequent near commands still
        // go first within each bucket regardless of their instance count.
        if let Some(first) = self.solids.first()
            && self.solids.iter().any(|s| s.page != first.page)
        {
            self.solids.sort_by_key(|s| (s.band, s.page));
        }
        self.solid_eye = Some(eye);
    }

    pub(in crate::gfx) fn append_solids(
        &self,
        eye: glam::Vec3,
        near: usize,
        tiles: &[Visible],
        draws: &mut Vec<[u32; 5]>,
        pages: &mut Vec<(u32, Option<u32>)>,
        runs: &mut crate::gfx::page_runs::PageRuns,
    ) -> bool {
        if !self.repeated || self.settled.is_none() || self.solid_eye != Some(eye) {
            return false;
        }
        draws.reserve(self.solids.len());
        pages.reserve(self.solids.len());
        for batch in self
            .solids
            .chunk_by(|a, b| a.band == b.band && a.page == b.page)
        {
            let first = &batch[0];
            let distance = tiles[first.tile as usize].distance;
            runs.push(distance, first.page, draws.len(), batch.len(), [0; 3]);
            draws.extend(
                batch
                    .iter()
                    .map(|d| [d.indices, 1, 0, d.base, near as u32 + d.tile]),
            );
            pages.resize(pages.len() + batch.len(), (first.page, None));
        }
        true
    }

    pub(super) fn visible_count(&self) -> usize {
        self.sorted.len()
    }
}

impl Tiles<SectionGpu> {
    /// Sorting water only mutates the mesh's index order. Bounds, publication
    /// and stand-in state can only change through the invalidating methods.
    pub(in crate::gfx) fn drawn_mut(&mut self, key: &TileKey) -> &mut SectionGpu {
        self.lookup_mut(key)
            .expect("visible resident tile")
            .drawn_mut()
    }
}

impl super::LodTracker {
    /// During the first upload job there may be many residents but none
    /// eligible for a leaf test. A tile leaving alone can draw while unshown.
    pub(in crate::gfx) fn waiting_for_batch<M>(&self, tiles: &Tiles<M>) -> bool {
        self.unshown.len() == tiles.len && self.dying.is_empty()
    }
}

impl<M> std::ops::Index<&TileKey> for Tiles<M> {
    type Output = Tile<M>;

    fn index(&self, key: &TileKey) -> &Self::Output {
        self.get(key).expect("resident far tile")
    }
}
