//! Saved chunks in far terrain: `Persistent`'s far sampler reads each
//! level's saved chunks (`decode_lod_surfaces`) over the generator's far
//! samples, for tiles fine enough to show them, and the generator only for
//! tiles with a chunk not saved. A chunk queued to be saved again drops its
//! decoded columns at once (`far_changes`): edits show in the next sample.
use super::*;
use far_changes::Changed;

/// A saved chunk's far columns as read: decoded from its record, or its
/// far summary (`far_summaries`), which has every tile stride but one.
#[derive(Clone)]
pub(super) enum SavedFar {
    Columns(LodSurfaces),
    Reduced(Arc<far_summaries::Reduced>),
}
impl SavedFar {
    /// The column `width` blocks wide from `x z` in the chunk
    /// (`Column::reduced`); None when only the decoded chunk has it.
    fn reduced(
        &self,
        hanging: &crate::lod::HangingStates,
        x: usize,
        z: usize,
        width: usize,
    ) -> Option<crate::lod::Column> {
        match self {
            Self::Columns(columns) => Some(crate::lod::Column::reduced_with(
                hanging, columns, x, z, width,
            )),
            Self::Reduced(reduced) => reduced.column(x, z, width).cloned(),
        }
    }
    fn columns(&self) -> Option<&LodSurfaces> {
        match self {
            Self::Columns(columns) => Some(columns),
            Self::Reduced(_) => None,
        }
    }
}

/// Saved chunks kept read for far terrain (each up to tens of kilobytes),
/// and for how long: edits saved later show after it.
const LOD_DECODED: usize = 1024;
const LOD_DECODED_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// The coarsest far tile spacing whose columns read saved chunks: 16 blocks
/// a column, and 4 with Reduced far detail (`LodSampler::set_approximate`).
pub(super) const SAVED_LOD_STRIDE: i32 = 16;
const SAVED_LOD_STRIDE_REDUCED: i32 = 4;
pub(super) struct SavedLodSampler<G: ChunkGenerator> {
    pub(super) hanging: crate::lod::HangingStates,
    pub(super) stop: Arc<std::sync::atomic::AtomicBool>,
    pub(super) generator: Arc<Persistent<G>>,
    pub(super) inner: Box<dyn crate::streaming::LodSampler>,
    pub(super) cache: std::collections::VecDeque<((i32, i32), Option<SavedFar>)>,
    pub(super) details: Vec<crate::streaming::LodDetail>,
    /// Reduced far detail: saved chunks only in tiles up to
    /// `SAVED_LOD_STRIDE_REDUCED` blocks a column.
    pub(super) approximate: bool,
    /// Chunks the generator decorated for far terrain alone, kept from
    /// earlier sessions; saved chunks take precedence over them.
    pub(super) generated: Arc<crate::lod::cache::DiskCache>,
    /// The generator's far samples from earlier sessions (`lod::bake`).
    pub(super) bake: Option<Arc<crate::lod::bake::LodBake>>,
    /// The save's change log read up to here (`cache` is as of then).
    pub(super) seen: u64,
}
impl<G: ChunkGenerator> SavedLodSampler<G> {
    /// Forget the decoded chunks saved again since the last call, and read
    /// again the details waiting for `drain_details` that were read before
    /// such a save.
    fn catch_up(&mut self) {
        let changed = self.generator.save.far_changes().since(&mut self.seen);
        let touched = |key: &(i32, i32)| match &changed {
            Changed::Chunks(chunks) => chunks.contains(key),
            Changed::All => true,
        };
        if matches!(&changed, Changed::Chunks(chunks) if chunks.is_empty()) {
            return;
        }
        self.cache.retain(|(key, _)| !touched(key));
        if !self.details.iter().any(|(key, _)| touched(key)) {
            return;
        }
        let details = std::mem::take(&mut self.details);
        for (key, columns) in details {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            let columns = if touched(&key) {
                // Read again as `request_detail` reads it; one neither saved
                // nor generated in an earlier session is left out, and far
                // terrain asks for it again.
                match self
                    .saved_columns(key)
                    .or_else(|| self.generated.get(key.0, key.1))
                {
                    Some(columns) => columns,
                    None => continue,
                }
            } else {
                columns
            };
            self.details.push((key, columns));
        }
    }
    /// Chunk `key`'s saved far columns, decoded (`full`) or as its summary
    /// has them where it has one; None where it isn't saved.
    fn saved(&mut self, key: (i32, i32), full: bool) -> Option<SavedFar> {
        let index = self.cache.iter().position(|(at, _)| *at == key);
        let cached = match index.map(|index| self.cache.remove(index).unwrap()) {
            Some((_, Some(SavedFar::Reduced(_)))) | None if full => (
                key,
                self.generator.save.lod_saved_shared(
                    key.0,
                    key.1,
                    true,
                    &self.generator.registry,
                    &self.generator.biomes,
                ),
            ),
            Some(cached) => cached,
            None => (
                key,
                self.generator.save.lod_saved_shared(
                    key.0,
                    key.1,
                    false,
                    &self.generator.registry,
                    &self.generator.biomes,
                ),
            ),
        };
        let saved = cached.1.clone();
        self.cache.push_front(cached);
        self.cache.truncate(128);
        saved
    }
    fn saved_columns(&mut self, key: (i32, i32)) -> Option<LodSurfaces> {
        self.saved(key, true)?.columns().cloned()
    }
    /// For the normal aligned tile, fetch each referenced chunk once. This
    /// also skips allocating a grid of empty options on unexplored ground.
    fn saved_grid(&mut self, x: i32, z: i32, width: i32) -> Vec<Option<crate::lod::Column>> {
        let (cx, cz) = (x >> 4, z >> 4);
        let present = self
            .generator
            .save
            .far_presence(cx, cz, width)
            .unwrap_or([u16::MAX; 16]);
        if present == [0; 16] {
            return Vec::new();
        }
        let width = width as usize;
        let cells = 16 / width;
        let mut result = vec![None; 256];
        for (dz, &row) in present[..width].iter().enumerate() {
            for dx in 0..width {
                if row & (1 << dx) == 0 {
                    continue;
                }
                if self.stop.load(Ordering::Relaxed) {
                    return Vec::new();
                }
                let Some(saved) = self.saved((cx + dx as i32, cz + dz as i32), width == 1) else {
                    continue;
                };
                for j in 0..cells {
                    let start = (dz * cells + j) * 16 + dx * cells;
                    for i in 0..cells {
                        result[start + i] =
                            saved.reduced(&self.hanging, i * width, j * width, width);
                    }
                }
            }
        }
        if width == 16 && (cx | cz) & 15 == 0 && !self.stop.load(Ordering::Relaxed) {
            self.generator
                .save
                .keep_footprint(cx, cz, self.seen, &result);
        }
        result
    }
    /// The saved column `width` blocks wide from block `x z`, None where its
    /// chunk isn't saved.
    fn saved_column(&mut self, x: i32, z: i32, width: i32) -> Option<crate::lod::Column> {
        let key = (x >> 4, z >> 4);
        let (cx, cz, width) = ((x & 15) as usize, (z & 15) as usize, width as usize);
        // One block a column: only the chunk itself has it.
        if width > 1
            && let Some(column) = self
                .saved(key, false)?
                .reduced(&self.hanging, cx, cz, width)
        {
            return Some(column);
        }
        let columns = self.saved_columns(key)?;
        Some(crate::lod::Column::reduced_with(
            &self.hanging,
            &columns,
            cx,
            cz,
            width,
        ))
    }
}
impl<G: ChunkGenerator> crate::streaming::LodSampler for SavedLodSampler<G> {
    fn skip_backdrop(&self, x: i32, z: i32, stride: i32) -> bool {
        // A 4x4 or 8x8 parent on fully explored ground decodes the very
        // same chunk records as its descendants. Let the finer reads run
        // first. A header is only a cost hint. The final reads still check
        // pending writes, revisions and record contents normally.
        if !matches!(stride, 4 | 8) || (self.approximate && stride > SAVED_LOD_STRIDE_REDUCED) {
            return false;
        }
        self.generator
            .save
            .far_presence(x >> 4, z >> 4, stride)
            .is_some_and(|rows| {
                rows[..stride as usize]
                    .iter()
                    .all(|&r| r == (1u16 << stride) - 1)
            })
    }
    fn set_detail_waker(&mut self, wake: Box<dyn Fn() + Send + Sync>) {
        self.inner.set_detail_waker(wake);
    }
    fn set_stop_flag(&mut self, stop: Arc<std::sync::atomic::AtomicBool>) {
        self.inner.set_stop_flag(stop.clone());
        self.stop = stop;
    }
    fn fork(&self) -> Option<Box<dyn crate::streaming::LodSampler>> {
        Some(Box::new(Self {
            hanging: self.hanging.clone(),
            stop: self.stop.clone(),
            generator: self.generator.clone(),
            inner: self.inner.fork()?,
            cache: Default::default(),
            details: Vec::new(),
            approximate: self.approximate,
            generated: self.generated.clone(),
            bake: self.bake.clone(),
            seen: self.generator.save.far_changes().end(),
        }))
    }
    fn set_approximate(&mut self, approximate: bool) {
        self.approximate = approximate;
        self.inner.set_approximate(approximate);
    }
    fn set_detail_footprint(&mut self, view: crate::streaming::DetailFootprint) {
        self.inner.set_detail_footprint(view);
    }
    fn request_detail(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        self.catch_up();
        let mut missing = Vec::new();
        for &key in chunks {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            // Covers partial tiles and arrivals after sampling too.
            if let Some(columns) = self
                .saved_columns(key)
                .or_else(|| self.generated.get(key.0, key.1))
            {
                self.details.push((key, columns));
            } else {
                missing.push(key);
            }
        }
        self.inner.request_detail(&missing, center);
    }
    fn drain_details(&mut self) -> Vec<crate::streaming::LodDetail> {
        let mut details = Vec::new();
        self.visit_details(&mut |detail| {
            details.push(detail);
            true
        });
        details
    }
    fn visit_details(
        &mut self,
        visit: &mut dyn FnMut(crate::streaming::LodDetail) -> bool,
    ) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            self.details.clear();
            return false;
        }
        // A chunk saved since it was asked for: read again (here, and the
        // details waiting in `catch_up`), not taken from what was read when
        // it was asked for.
        self.catch_up();
        for detail in self.details.drain(..) {
            if self.stop.load(Ordering::Relaxed) || !visit(detail) {
                return false;
            }
        }
        // Keep at most the producer's current batch. No extra worker or
        // outstanding write queue survives this pass through the coordinator.
        let mut writes = Vec::new();
        for (key, generated) in self.inner.drain_details() {
            if self.stop.load(Ordering::Relaxed) {
                return false;
            }
            // A generation batch also returns neighbouring, unrequested chunks.
            // Prefer a saved build, then the version the player has already
            // seen. Replaying features from a new view can change the trees
            // in a previously decorated neighbour.
            let columns = self
                .saved_columns(key)
                .or_else(|| self.generated.get(key.0, key.1))
                .unwrap_or_else(|| {
                    writes.push((key, generated.clone()));
                    generated
                });
            if !visit((key, columns)) {
                return false;
            }
        }
        for ((x, z), columns) in writes {
            if self.stop.load(Ordering::Relaxed) {
                return false;
            }
            self.generated.put(x, z, &columns);
        }
        true
    }
    fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<crate::lod::Column> {
        self.grid_with_detail(x, z, stride, side).0
    }
    fn grid_with_detail(
        &mut self,
        x: i32,
        z: i32,
        stride: i32,
        side: usize,
    ) -> (Vec<crate::lod::Column>, [u64; 4], bool) {
        if self.stop.load(Ordering::Relaxed) {
            return (Vec::new(), [0; 4], false);
        }
        self.catch_up();
        // Individual saved chunks show in tiles up to 16 blocks a column.
        // Beyond that, Full can reuse complete, revision-checked parents
        // from previous visits without decoding another chunk. With Reduced far
        // detail only up to 4 (within about a kilometre): coarser tiles keep
        // the generator's terrain, which saved chunks were made from, since
        // decoding up to 256 saved chunks for each of them held the whole far
        // view back for minutes in large saves. Edits that far away show once
        // their tiles refine on approach.
        let limit = if self.approximate {
            SAVED_LOD_STRIDE_REDUCED
        } else {
            SAVED_LOD_STRIDE
        };
        let cell = |index: usize| {
            (
                x + (index % side) as i32 * stride,
                z + (index / side) as i32 * stride,
            )
        };
        let trace = |stage| {
            if crate::lod::trace::enabled() && side == 16 && stride > 0 {
                let key = crate::lod::TileKey {
                    x: x.div_euclid(stride * 16),
                    z: z.div_euclid(stride * 16),
                    level: stride.trailing_zeros() as u8,
                };
                crate::lod::trace::mark(stage, key, 0);
            }
        };
        trace("read_saved");
        let saved: Vec<Option<crate::lod::Column>> =
            if !self.approximate && side == 16 && matches!(stride, 32 | 64) && (x | z) & 255 == 0 {
                self.generator
                    .save
                    .read_footprints(x >> 4, z >> 4, stride / 16, &self.stop)
            } else if stride > limit {
                Vec::new()
            } else if side == 16 && matches!(stride, 1 | 2 | 4 | 8 | 16) && (x | z) & 15 == 0 {
                self.saved_grid(x, z, stride)
            } else {
                (0..side * side)
                    .map_while(|index| {
                        if self.stop.load(Ordering::Relaxed) {
                            return None;
                        }
                        let (wx, wz) = cell(index);
                        Some(self.saved_column(wx, wz, stride))
                    })
                    .collect()
            };
        if self.stop.load(Ordering::Relaxed) {
            return (Vec::new(), [0; 4], false);
        }
        trace("read_detail");
        // Every column saved: the generator has nothing to add.
        if !saved.is_empty() && saved.iter().all(Option::is_some) {
            trace("saved");
            let mask = if side == 16 { [u64::MAX; 4] } else { [0; 4] };
            return (
                saved.into_iter().flatten().collect(),
                mask,
                side == 16 && stride <= 16,
            );
        }
        // On a revisit, assemble a complete decorated tile on this worker
        // before publishing it. Never let procedural detail cover a saved
        // edit. Leave larger parents to the inexpensive terrain sampler.
        if matches!(stride, 1 | 2 | 4)
            && side == 16
            && (x | z) & 15 == 0
            && saved.is_empty()
            && let Some(columns) =
                self.generated
                    .detail_tile_with(&self.hanging, x >> 4, z >> 4, stride, || {
                        self.stop.load(Ordering::Relaxed)
                    })
        {
            trace("decorated");
            return (columns, [u64::MAX; 4], false);
        }
        if self.stop.load(Ordering::Relaxed) {
            return (Vec::new(), [0; 4], false);
        }
        trace("read_bake");
        let approximate = self.approximate;
        let baked = (self.bake.as_ref()).and_then(|b| b.grid(approximate, [x, z], stride, side));
        trace(if baked.is_some() { "baked" } else { "generate" });
        let mut columns = baked.unwrap_or_else(|| {
            if self.stop.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let columns = self.inner.grid(x, z, stride, side);
            if self.stop.load(Ordering::Relaxed) {
                return Vec::new();
            }
            trace("write_bake");
            if let Some(bake) = &self.bake {
                bake.put_grid(approximate, [x, z], stride, side, &columns);
            }
            trace("wrote_bake");
            columns
        });
        let mut mask = [0; 4];
        for (i, (column, saved)) in columns.iter_mut().zip(saved).enumerate() {
            if let Some(saved) = saved {
                *column = saved;
                if side == 16 {
                    mask[i / 64] |= 1 << (i % 64);
                }
            }
        }
        (columns, mask, mask != [0; 4] && stride <= 16)
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface> {
        self.column(x, z).surface
    }
    fn column(&mut self, x: i32, z: i32) -> crate::lod::Column {
        self.reduced_column(x, z, 1)
    }
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> crate::lod::Column {
        self.catch_up();
        if width <= 16
            && let Some(column) = self.saved_column(x, z, width)
        {
            return column;
        }
        self.inner.reduced_column(x, z, width)
    }
}

/// A saved chunk whose record couldn't be read or decoded.
struct Unread;

fn prune_lod_decoded(decoded: &mut LodDecoded) -> bool {
    decoded
        .chunks
        .retain(|_, (at, _)| at.elapsed() < LOD_DECODED_TTL);
    decoded.order.retain(|k| decoded.chunks.contains_key(k));
    if decoded.chunks.capacity() > decoded.chunks.len().saturating_mul(2) {
        decoded.chunks.shrink_to_fit();
    }
    if decoded.order.capacity() > decoded.order.len().saturating_mul(2) {
        decoded.order.shrink_to_fit();
    }
    !decoded.chunks.is_empty()
}

impl SaveDir {
    /// Evicts decoded far-LOD chunks older than `LOD_DECODED_TTL`, drops stale
    /// queue keys left by `far_saved`, and shrinks oversized backing storage.
    /// Returns whether any entries remain.
    pub fn prune_expired_lod_decoded(&self) -> bool {
        let mut decoded = self.lod_decoded.lock().unwrap();
        prune_lod_decoded(&mut decoded)
    }

    /// Clears `lod_decoded` and kept `far_regions` headers, shrinking their
    /// backing storage.
    pub fn clear_lod_caches(&self) {
        {
            let mut decoded = self.lod_decoded.lock().unwrap();
            decoded.chunks.clear();
            decoded.chunks.shrink_to_fit();
            decoded.order.clear();
            decoded.order.shrink_to_fit();
        }
        self.far_regions.clear();
    }

    /// The chunks queued to this level's region files (`queue`).
    pub fn far_changes(&self) -> &far_changes::FarChanges {
        &self.outstanding.far
    }
    /// `chunks` were queued to be saved, readable from the pending writes:
    /// logged and their decoded columns dropped under the decoded columns'
    /// lock (taken before the log's, as `lod_saved_shared` takes them), so
    /// a far read that sees the log can't find the old columns still kept,
    /// and one that read before the log doesn't keep what it read.
    pub(super) fn far_saved(&self, chunks: impl Iterator<Item = (i32, i32)> + Clone) {
        let mut decoded = self.lod_decoded.lock().unwrap();
        self.outstanding.far.push(chunks.clone());
        for key in chunks {
            decoded.chunks.remove(&key);
        }
    }
    /// Clear `chunks` from the region files and wait for it, as a test's
    /// stand-in for any save of them.
    #[cfg(test)]
    pub(crate) fn clear_chunks(&self, chunks: &[(i32, i32)]) -> Result<()> {
        let records = chunks.iter().map(|&key| (key, None)).collect();
        self.write_records("region", records, true)
    }
    /// `lod_saved`, read once for all far sampling threads: each saved
    /// chunk lies under far tiles of several levels, sampled on any thread.
    pub(super) fn lod_saved_shared(
        &self,
        x: i32,
        z: i32,
        full: bool,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<SavedFar> {
        if let Some((at, columns)) = self.lod_decoded.lock().unwrap().chunks.get(&(x, z))
            && at.elapsed() < LOD_DECODED_TTL
            && (!full || matches!(columns, SavedFar::Columns(_)))
        {
            return Some(columns.clone());
        }
        let before = self.far_changes().end();
        let columns = self.lod_saved(x, z, full, assets, biomes)?;
        let mut decoded = self.lod_decoded.lock().unwrap();
        // Queued to be saved again while it was read: what was read may be
        // the old save, not kept (`far_saved` logs the change under this
        // lock).
        if self.far_changes().changed_since(before, (x, z)) {
            return Some(columns);
        }
        let needs_prune = decoded.order.front().is_some_and(|k| {
            decoded
                .chunks
                .get(k)
                .is_none_or(|(at, _)| at.elapsed() >= LOD_DECODED_TTL)
        });
        if needs_prune {
            prune_lod_decoded(&mut decoded);
        }
        let fresh = (std::time::Instant::now(), columns.clone());
        if decoded.chunks.insert((x, z), fresh).is_none() {
            decoded.order.push_back((x, z));
            while decoded.order.len() > LOD_DECODED {
                if let Some(old) = decoded.order.pop_front() {
                    decoded.chunks.remove(&old);
                }
            }
        }
        Some(columns)
    }
    /// Read far summaries of this level's chunks, and write them where they
    /// are missing (`far_summaries`): far terrain reads this level.
    pub(super) fn keep_far_summaries(
        &self,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> &far_summaries::FarSummaries {
        (self.outstanding.summaries)
            .get_or_init(|| Arc::new(far_summaries::FarSummaries::new(&self.root, assets, biomes)))
    }
    /// A saved chunk's far columns: unless `full` is asked for, its summary
    /// where one was written from its record as saved now; else decoded from
    /// the record (and the summary written where it was missing, unless the
    /// chunk was saved again meanwhile).
    pub(super) fn lod_saved(
        &self,
        x: i32,
        z: i32,
        full: bool,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<SavedFar> {
        // A save queues the chunk (`pending`), then logs it: a save that
        // raced this read is in the log since `before`, or still pending.
        let before = self.far_changes().end();
        let pending = (self.pending.lock().ok()?).contains_key(&(Folder::Region, x, z));
        let summaries = self
            .outstanding
            .summaries
            .get()
            .filter(|_| !pending && !full);
        // No timestamp while the region is being written: decoded below.
        if let Some(summaries) = summaries
            && let Some(timestamp) = self.far_timestamp(x, z)
        {
            if let far_summaries::Summary::Columns(reduced) = summaries.read(x, z, timestamp) {
                return reduced.map(SavedFar::Reduced);
            }
            let read = self.far_columns(x, z, assets, biomes);
            // A record that couldn't be read or decoded writes no summary:
            // the next read tries again. The clock first: a save queued
            // after the checks that follow takes its timestamp later, past
            // the settled second, so the summary can't pass as its.
            if let Ok(columns) = &read
                && summaries.settled(timestamp)
                && self.far_timestamp(x, z) == Some(timestamp)
                && !self.far_changes().changed_since(before, (x, z))
            {
                let reduced = columns
                    .as_deref()
                    .map(|cols| far_summaries::Reduced::with_models(cols, &summaries.hanging));
                summaries.write(x, z, timestamp, reduced.as_ref());
            }
            return read.ok().flatten().map(SavedFar::Columns);
        }
        self.lod_surfaces(x, z, assets, biomes)
            .map(SavedFar::Columns)
    }
    pub(super) fn lod_surfaces(
        &self,
        x: i32,
        z: i32,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<LodSurfaces> {
        self.far_columns(x, z, assets, biomes).ok().flatten()
    }
    /// A saved chunk's far columns, None for a proto chunk (it has none), or
    /// `Unread` where its record couldn't be read or decoded.
    fn far_columns(
        &self,
        x: i32,
        z: i32,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> std::result::Result<Option<LodSurfaces>, Unread> {
        let root = match self
            .far_chunk(x, z, assets.registry, biomes)
            .ok_or(Unread)?
        {
            BackendChunk::Chunk(chunk) => encode_with(
                &chunk,
                assets.registry,
                biomes,
                self.tables.get().map(|tables| &**tables),
                self.shape,
            ),
            BackendChunk::Tag(root) => root,
        };
        // Proto saves may still be missing decoration from their neighbors.
        if super::chunk_status(&root.tag)
            .is_some_and(|status| status != "minecraft:full" && status != "full")
        {
            return Ok(None);
        }
        let columns = decode_lod_surfaces(
            &root,
            assets,
            biomes,
            self.shape.column(),
            self.shape.sky_light,
        );
        columns.map(Some).ok_or(Unread)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streaming::LodSampler;

    /// A generator that must not be asked: every column is saved.
    struct Unasked;
    impl LodSampler for Unasked {
        fn sample(&mut self, _: i32, _: i32) -> Option<crate::lod::Surface> {
            panic!("a tile of saved chunks needs no generator")
        }
        fn grid(&mut self, _: i32, _: i32, _: i32, _: usize) -> Vec<crate::lod::Column> {
            panic!("a tile of saved chunks needs no generator")
        }
    }

    /// A generator that answers every chunk asked for in detail with
    /// columns of nothing.
    #[derive(Default)]
    struct Empty(Vec<(i32, i32)>);
    impl LodSampler for Empty {
        fn sample(&mut self, _: i32, _: i32) -> Option<crate::lod::Surface> {
            None
        }
        fn request_detail(&mut self, chunks: &[(i32, i32)], _: [i32; 2]) {
            self.0.extend_from_slice(chunks);
        }
        fn drain_details(&mut self) -> Vec<crate::streaming::LodDetail> {
            let empty: LodSurfaces = Arc::new(std::array::from_fn(|_| Default::default()));
            self.0.drain(..).map(|key| (key, empty.clone())).collect()
        }
    }

    /// The test resources, a save in a fresh folder named `name`, and a
    /// chunk at 0 0 of stone at y 60, with a tower up to y 199 at 3 5 when
    /// `tower`.
    #[allow(clippy::type_complexity)]
    fn fixture(
        name: &str,
    ) -> Option<(
        crate::assets::Assets,
        Biomes,
        PathBuf,
        Arc<SaveDir>,
        impl Fn(&crate::assets::Assets, &Biomes, bool) -> NamedTag,
    )> {
        let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES")?);
        let assets = crate::assets::Assets::load(&root).expect("assets");
        let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.clone(),
        ))
        .expect("biomes");
        let chunk = |assets: &crate::assets::Assets, biomes: &Biomes, tower: bool| {
            let stone = assets.registry.default_state("minecraft:stone").unwrap();
            let mut chunk = Chunk::empty(0, 0);
            for i in 0..256i32 {
                chunk.set(i & 15, 60, i >> 4, stone.0);
            }
            if tower {
                for y in 61..200 {
                    chunk.set(3, y, 5, stone.0);
                }
            }
            chunk.lit = true;
            encode(&chunk, assets.registry, biomes)
        };
        let dir = std::env::temp_dir().join(format!("horizon-far-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let save = Arc::new(SaveDir::new(dir.clone(), LevelShape::OVERWORLD));
        Some((assets, biomes, dir, save, chunk))
    }

    fn sampler(
        assets: crate::assets::Assets,
        biomes: Biomes,
        dir: &Path,
        save: &Arc<SaveDir>,
        inner: Box<dyn LodSampler>,
    ) -> SavedLodSampler<crate::testgen::TestTerrain> {
        let terrain = Arc::new(crate::testgen::TestTerrain::new(assets.registry, &biomes).unwrap());
        SavedLodSampler {
            hanging: crate::lod::HangingStates::new(assets.registry),
            stop: Arc::default(),
            seen: save.far_changes().end(),
            generator: Arc::new(Persistent {
                inner: terrain,
                save: save.clone(),
                registry: Arc::new(assets),
                biomes: Arc::new(biomes),
            }),
            inner,
            cache: Default::default(),
            details: Vec::new(),
            approximate: false,
            generated: Arc::new(crate::lod::cache::DiskCache::new(dir.join("far"), 1)),
            bake: None,
        }
    }

    #[test]
    fn leaving_a_world_discards_waiting_generation_before_writing_it() {
        let Some((assets, biomes, dir, save, _)) = fixture("cancel-on-exit") else {
            return;
        };
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Empty::default()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        sampler.set_stop_flag(stop.clone());
        sampler.request_detail(&[(4, -8)], [64, -128]);
        stop.store(true, Ordering::Relaxed);
        assert!(sampler.drain_details().is_empty());
        assert!(sampler.generated.get(4, -8).is_none());
        assert_eq!(
            sampler.grid_with_detail(64, -128, 1, 16),
            (Vec::new(), [0; 4], false)
        );
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dense_backdrops_skip_decodes_but_final_tiles_still_read_saved_edits() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("direct-saved") else {
            return;
        };
        let tower = chunk(&assets, &biomes, true);
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
        let grid = |x: i32, z: i32| ((x - 4, z - 8), Some(tower.clone()));
        let mut records = (0..4)
            .flat_map(|z| (0..4).map(move |x| (x, z)))
            .map(|(x, z)| grid(x, z))
            .collect::<Vec<_>>();
        let last = records.pop().unwrap();
        save.write_records("region", records, false).unwrap();
        save.flush().unwrap();
        assert!(!sampler.skip_backdrop(-64, -128, 4));
        save.write_records("region", vec![last], false).unwrap();
        save.flush().unwrap();
        assert!(sampler.skip_backdrop(-64, -128, 4));
        assert!(sampler.cache.is_empty());
        let (tile, mask, saved) = sampler.grid_with_detail(-64, -128, 1, 16);
        assert!(saved);
        assert_eq!(mask, [u64::MAX; 4]);
        assert_eq!(tile[5 * 16 + 3].surface.unwrap().height, 200);
        save.clear_chunks(&[(-4, -8)]).unwrap();
        save.flush().unwrap();
        assert!(!sampler.skip_backdrop(-64, -128, 4));
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_warm_fine_tile_reuses_decoration_but_never_over_a_saved_edit() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("warm-grid") else {
            return;
        };
        let tower = chunk(&assets, &biomes, true);
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
        let grid = std::array::from_fn(|_| crate::lod::Column::default());
        sampler.generated.put(0, 0, &grid);
        let (warm, mask, saved) = sampler.grid_with_detail(0, 0, 1, 16);
        assert!(!saved);
        assert_eq!(warm, grid);
        assert_eq!(mask, [u64::MAX; 4]);
        save.write_records("region", vec![((0, 0), Some(tower))], false)
            .unwrap();
        let (edited, _, saved) = sampler.grid_with_detail(0, 0, 1, 16);
        assert!(saved);
        assert_eq!(edited[5 * 16 + 3].surface.unwrap().height, 200);
        save.flush().unwrap();
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn warm_detail_tiles_skip_previews_and_respect_saved_changes() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("warm-parent") else {
            return;
        };
        let tower = chunk(&assets, &biomes, true);
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
        let empty = std::array::from_fn(|_| crate::lod::Column::default());
        for x in 0..4 {
            for z in 0..4 {
                sampler.generated.put(x, z, &empty);
            }
        }
        for width in [2, 4] {
            let (warm, mask, saved) = sampler.grid_with_detail(0, 0, width, 16);
            assert!(!saved);
            assert_eq!(warm, empty);
            assert_eq!(mask, [u64::MAX; 4]);
        }
        sampler.inner = Box::new(Empty::default());
        save.write_records("region", vec![((0, 0), Some(tower))], false)
            .unwrap();
        for width in [2, 4] {
            let (edited, mask, saved) = sampler.grid_with_detail(0, 0, width, 16);
            assert!(saved);
            assert!(
                edited
                    .iter()
                    .flat_map(|c| c.spans.iter())
                    .any(|s| s.max >= 200)
            );
            let count = mask.iter().map(|word| word.count_ones()).sum::<u32>();
            assert_eq!(count, (16 / width as u32).pow(2));
        }
        save.flush().unwrap();
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn far_detail_reaches_the_view_before_writes_and_abandons_a_closed_view() {
        let Some((assets, biomes, dir, save, _)) = fixture("publish-first") else {
            return;
        };
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::<Empty>::default());
        let disk = sampler.generated.clone();
        let keys = [(3, -1), (4, -1)];
        sampler.request_detail(&keys, [0, 0]);
        let mut delivered = Vec::new();
        assert!(sampler.visit_details(&mut |(key, _)| {
            assert!(disk.get(3, -1).is_none());
            delivered.push(key);
            true
        }));
        assert_eq!(delivered, keys);
        for (x, z) in keys {
            assert!(disk.get(x, z).is_some());
        }
        sampler.request_detail(&[(5, -1), (6, -1)], [0, 0]);
        let mut calls = 0;
        assert!(!sampler.visit_details(&mut |_| {
            calls += 1;
            false
        }));
        assert_eq!(calls, 1);
        assert!(disk.get(5, -1).is_none() && disk.get(6, -1).is_none());
        drop(disk);
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlapping_batches_keep_visible_decoration_until_a_real_edit() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("repeat-neighbour") else {
            return;
        };
        let tower = chunk(&assets, &biomes, true);
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Empty(vec![(0, 0)])));
        let seen = std::array::from_fn(|_| {
            crate::lod::Column::from_surface(Some(crate::lod::Surface {
                height: 72,
                state: horizon_world::registry::BlockStateId(1),
                water: None,
                biome: 0,
            }))
        });
        sampler.generated.put(0, 0, &seen);
        sampler.request_detail(&[(1, 0)], [80, 0]);
        let returned = sampler.drain_details();
        assert_eq!(returned.len(), 2);
        assert_eq!(returned[0].0, (0, 0));
        assert_eq!(returned[0].1.as_ref(), &seen);
        assert_eq!(sampler.generated.get(0, 0).unwrap().as_ref(), &seen);
        assert!(sampler.generated.get(1, 0).unwrap()[0].surface.is_none());
        sampler.inner = Box::new(Empty(vec![(0, 0)]));
        save.write_records("region", vec![((0, 0), Some(tower))], false)
            .unwrap();
        let saved = sampler.drain_details();
        assert_eq!(saved[0].1[5 * 16 + 3].surface.unwrap().height, 200);
        save.flush().unwrap();
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chunk_saved_while_it_is_generated_in_detail_answers_as_saved() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("detail") else {
            return;
        };
        let tower = chunk(&assets, &biomes, true);
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::<Empty>::default());
        // Not saved when asked for: the generator makes it.
        sampler.request_detail(&[(0, 0)], [0, 0]);
        save.write_records("region", vec![((0, 0), Some(tower))], false)
            .unwrap();
        let details = sampler.drain_details();
        assert_eq!(details.len(), 1);
        let top = details[0].1[5 * 16 + 3].surface.map(|s| s.height);
        assert_eq!(top, Some(200));
        save.flush().unwrap();
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_detail_waiting_while_its_chunk_is_saved_again_is_read_again() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("detail-again") else {
            return;
        };
        let (flat, tower) = (
            chunk(&assets, &biomes, false),
            chunk(&assets, &biomes, true),
        );
        save.write_records("region", vec![((0, 0), Some(flat))], true)
            .unwrap();
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
        // Saved when asked for: its detail waits, read from the save.
        sampler.request_detail(&[(0, 0)], [0, 0]);
        save.write_records("region", vec![((0, 0), Some(tower))], false)
            .unwrap();
        let details = sampler.drain_details();
        assert_eq!(details.len(), 1);
        let top = details[0].1[5 * 16 + 3].surface.map(|s| s.height);
        assert_eq!(top, Some(200));
        save.flush().unwrap();
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_tile_skips_the_generator_and_shows_a_build_once_saved() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("lod") else {
            return;
        };
        let (flat, tower) = (
            chunk(&assets, &biomes, false),
            chunk(&assets, &biomes, true),
        );
        save.write_records("region", vec![((0, 0), Some(flat))], true)
            .unwrap();
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::new(Unasked));
        let height = |columns: &[crate::lod::Column], i: usize| columns[i].surface.unwrap().height;
        let before = sampler.grid(0, 0, 1, 16);
        assert_eq!(height(&before, 5 * 16 + 3), 61);
        // Built on and saved: the next tile shows it, past the decoded
        // chunks kept by the sampler and by the save.
        save.write_records("region", vec![((0, 0), Some(tower))], false)
            .unwrap();
        let after = sampler.grid(0, 0, 1, 16);
        assert_eq!(height(&after, 5 * 16 + 3), 200);
        assert_eq!(after[0], before[0]);
        save.flush().unwrap();
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_tower_survives_distant_reopen_until_its_chunk_is_removed() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("footprint") else {
            return;
        };
        save.keep_far_summaries(&assets, &biomes);
        let records = (0..16)
            .map(|i| {
                (
                    (-64 + i % 4, -64 + i / 4),
                    Some(chunk(&assets, &biomes, i == 0)),
                )
            })
            .collect();
        save.write_records("region", records, true).unwrap();
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::<Empty>::default());
        let (assets, biomes) = (
            sampler.generator.registry.clone(),
            sampler.generator.biomes.clone(),
        );
        assert!(
            save.read_footprints(-64, -64, 2, &Default::default())
                .is_empty()
        );
        // As with the ordinary summary, same-second writes must settle first.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        sampler.grid(-1024, -1024, 16, 16);
        for stride in [32, 64] {
            let (grid, mask, _) = sampler.grid_with_detail(-1024, -1024, stride, 16);
            assert_eq!(grid[0].spans.last().unwrap().max, 200);
            assert_eq!(mask[0], if stride == 32 { 0x30003 } else { 1 });
        }
        sampler.set_approximate(true);
        assert_eq!(sampler.grid_with_detail(-1024, -1024, 32, 16).1, [0; 4]);
        drop(sampler);
        drop(save);
        let reopened = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
        reopened.keep_far_summaries(&assets, &biomes);
        let tower = reopened.read_footprints(-64, -64, 4, &Default::default());
        assert_eq!(tower[0].as_ref().unwrap().spans.last().unwrap().max, 200);
        reopened.clear_chunks(&[(-64, -64)]).unwrap();
        assert!(
            reopened
                .read_footprints(-64, -64, 4, &Default::default())
                .is_empty()
        );
        let neighbours = reopened.read_footprints(-64, -64, 2, &Default::default());
        assert!(neighbours[0].is_none() && neighbours[1].is_some());
        drop(reopened);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sparse_grid_matches_individual_saved_columns_at_each_stride_and_after_delete() {
        let Some((assets, biomes, dir, save, chunk)) = fixture("sparse-grid") else {
            return;
        };
        let tower = chunk(&assets, &biomes, true);
        save.write_records("region", vec![((0, 0), Some(tower))], true)
            .unwrap();
        let mut sampler = sampler(assets, biomes, &dir, &save, Box::<Empty>::default());
        for width in [1, 2, 4, 8, 16] {
            let (tile, mask, _) = sampler.grid_with_detail(0, 0, width, 16);
            assert_eq!(tile.len(), 256);
            for (index, col) in tile.iter().enumerate() {
                let x = (index % 16) as i32 * width;
                let z = (index / 16) as i32 * width;
                assert_eq!(
                    mask[index / 64] & (1 << (index % 64)) != 0,
                    x < 16 && z < 16
                );
                assert_eq!(*col, sampler.saved_column(x, z, width).unwrap_or_default());
            }
        }
        save.clear_chunks(&[(0, 0)]).unwrap();
        assert_eq!(sampler.grid_with_detail(0, 0, 2, 16).1, [0; 4]);
        assert!(
            sampler
                .grid(0, 0, 16, 16)
                .iter()
                .all(|c| c.spans.is_empty())
        );
        drop(sampler);
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_expired_lod_decoded_evicts_expired_cleans_stale_order_and_shrinks() {
        let dir = std::env::temp_dir().join(format!("horizon-far-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);

        let empty: LodSurfaces = Arc::new(std::array::from_fn(|_| Default::default()));
        let expired_at = std::time::Instant::now()
            .checked_sub(LOD_DECODED_TTL + std::time::Duration::from_secs(5))
            .expect("system uptime exceeds LOD_DECODED_TTL + 5s");
        let fresh_at = std::time::Instant::now();

        let (chunks_cap_before, order_cap_before) = {
            let mut decoded = save.lod_decoded.lock().unwrap();
            for i in 0..200 {
                let key = (i, 0);
                decoded
                    .chunks
                    .insert(key, (expired_at, SavedFar::Columns(empty.clone())));
                decoded.order.push_back(key);
            }
            for i in 0..4 {
                let key = (1000 + i, 0);
                decoded
                    .chunks
                    .insert(key, (fresh_at, SavedFar::Columns(empty.clone())));
                decoded.order.push_back(key);
            }
            (decoded.chunks.capacity(), decoded.order.capacity())
        };

        // Simulate `far_saved` removing two fresh keys from `chunks` without touching `order`.
        save.far_saved([(1000, 0), (1001, 0)].into_iter());
        assert_eq!(save.lod_decoded.lock().unwrap().order.len(), 204);

        assert!(save.prune_expired_lod_decoded());
        {
            let decoded = save.lod_decoded.lock().unwrap();
            assert_eq!(decoded.chunks.len(), 2);
            assert!(decoded.chunks.contains_key(&(1002, 0)));
            assert!(decoded.chunks.contains_key(&(1003, 0)));
            assert_eq!(decoded.order.len(), 2);
            assert!(decoded.order.iter().all(|k| decoded.chunks.contains_key(k)));
            assert!(decoded.chunks.capacity() < chunks_cap_before);
            assert!(decoded.order.capacity() < order_cap_before);
        }

        // Clearing empties and shrinks `lod_decoded` completely.
        save.clear_lod_caches();
        {
            let decoded = save.lod_decoded.lock().unwrap();
            assert!(decoded.chunks.is_empty());
            assert!(decoded.order.is_empty());
            assert_eq!(decoded.chunks.capacity(), 0);
            assert_eq!(decoded.order.capacity(), 0);
        }
        assert!(!save.prune_expired_lod_decoded());

        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }
}
