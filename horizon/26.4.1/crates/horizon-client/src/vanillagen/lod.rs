//! Speculative decoration is isolated from gameplay and never writes normal saves.
use super::*;
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    lod::{Column, Span, Surface},
    streaming::{DetailFootprint, LodDetail},
};
use horizon_world::{
    heightmap::HeightmapState,
    registry::BlockStateId,
    worldgen::{
        decoration_order::{DecorationOrder, vanilla_order},
        generator::{GenBlockStates, GeneratorError, LodColumn},
    },
};
use std::{
    collections::VecDeque,
    sync::{
        Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

mod area;
mod group;
mod halo;
mod islands;
mod vegetation;
use area::Area;
use halo::Halo;
use islands::EndIslands;
use vegetation::Vegetation;
const CACHE: usize = 1024;
// The count bounds bookkeeping. The byte limits also bound tall, highly
// fragmented columns and results piling up behind a slow save device.
const CACHE_BYTES: usize = 64 << 20;
const READY_BYTES: usize = 8 << 20;
/// Chunks waiting for decoration: enough batches to keep every thread busy.
const REQUESTS: usize = 1024;
/// Chunks a side a decoration batch emits. Each needs a two-chunk border of
/// proto chunks, which the batch shares: 4 built four protos per chunk, 8
/// builds 2.25, and the protos (noise, surface) are most of far decoration.
const BATCH: i32 = 8;
fn batch_origin((x, z): (i32, i32)) -> (i32, i32) {
    (x.div_euclid(BATCH) * BATCH, z.div_euclid(BATCH) * BATCH)
}
/// Relative feature order changes which trees can grow into their neighbours.
/// Share the same player-centred ranks between batches. Build these lazily on
/// a decoration worker, never while holding the request mutex.
struct FeatureView {
    center: (i32, i32),
    radius: i32,
    order: OnceLock<DecorationOrder>,
}

fn feature_centers(area: Area, view: Option<&FeatureView>) -> Vec<(i32, i32)> {
    let origin = area.origin;
    // Include the preceding row towards the viewer even when the queue
    // cannot join the next batch. An earlier tree outside the target can
    // block a later one. Grouping must not decide if the row exists.
    let axis = |first: i32, size: i32, eye: Option<i32>| {
        let last = first + size;
        (first - 1 - i32::from(eye.is_some_and(|p| p < first)))
            ..=(last + i32::from(eye.is_some_and(|p| p >= last)))
    };
    let xs = axis(origin.0, area.width, view.map(|v| v.center.0));
    let zs = axis(origin.1, area.depth, view.map(|v| v.center.1));
    if let Some(view) = view {
        let order = view.order.get_or_init(|| {
            let mut order = DecorationOrder::default();
            order.reassign(view.center, view.radius, |_, _| false);
            order
        });
        let mut jobs = Vec::with_capacity(xs.size_hint().0 * zs.size_hint().0);
        for x in xs.clone() {
            for z in zs.clone() {
                jobs.push((order.rank(x, z).unwrap_or(u64::MAX), (x, z)));
            }
        }
        jobs.sort_unstable();
        return jobs.into_iter().map(|(_, key)| key).collect();
    }
    debug_assert_eq!(area.width, area.depth);
    let size = area.width;
    let center = (origin.0 + size / 2, origin.1 + size / 2);
    vanilla_order(center, size / 2)
        .into_iter()
        .filter(|&(x, z)| xs.contains(&x) && zs.contains(&z))
        .collect()
}

#[derive(Default)]
struct Requests {
    view: Option<Arc<FeatureView>>,
    group: Option<Arc<group::Group>>,
    footprint: Option<DetailFootprint>,
    chunks: Vec<(i32, i32)>,
    center: [i32; 2],
    /// The batches the decoration threads are working on.
    current: FxHashMap<(i32, i32), Arc<AtomicBool>>,
    finished: FxHashSet<(i32, i32)>,
    results: Vec<(LodDetail, usize)>,
    bytes: usize,
    waiting: bool,
}
impl Requests {
    fn view_for(&mut self, origin: (i32, i32)) -> Option<Arc<FeatureView>> {
        let [x, z] = self.center.map(|block| block.div_euclid(16));
        let needed = |first: i32, camera: i32| {
            (first - 1)
                .abs_diff(camera)
                .max((first + BATCH).abs_diff(camera))
        };
        let radius = needed(origin.0, x).max(needed(origin.1, z));
        // Outside the range of actual near chunks do not allocate a ticket
        // map proportional to the square of the far distance.
        if radius > crate::options_file::MAX_RENDER_DISTANCE as u32 {
            return None;
        }
        if self
            .view
            .as_ref()
            .is_none_or(|v| v.center != (x, z) || (v.radius as u32) < radius)
        {
            self.view = Some(Arc::new(FeatureView {
                center: (x, z),
                radius: (radius.next_power_of_two() as i32)
                    .min(crate::options_file::MAX_RENDER_DISTANCE),
                order: OnceLock::new(),
            }));
        }
        self.view.clone()
    }

    fn start(&mut self, origin: (i32, i32)) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.chunks.retain(|&key| batch_origin(key) != origin);
        self.current.insert(origin, cancelled.clone());
        cancelled
    }

    /// What the far terrain wants built now (`Builder::request`): the chunks
    /// it draws without their detail, in the view order
    /// `Lod::request_detail` chose, without those being built or
    /// built already. They replace the ones asked for before: what an earlier
    /// request had and this one leaves out is behind the player, out of view,
    /// or under the near chunks. Kept, it was built first, being the nearest,
    /// while the columns ahead waited: flying at 40 blocks a second, two thirds
    /// of the far columns built had been left behind by the time they were.
    fn ask(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        // A large jump can leave all workers building the previous view
        // for seconds. Stop between chunks when the old area is receding
        // and no longer requested. A turn or normal flight must not keep
        // restarting the costly two-chunk margin of an active batch.
        let moved = center[0]
            .abs_diff(self.center[0])
            .max(center[1].abs_diff(self.center[1]));
        if moved >= (2 * BATCH * 16) as u32 {
            // A joined job is still useful if any of its batches remains in demand.
            let needed: FxHashSet<_> = chunks
                .iter()
                .filter_map(|&key| self.current.get(&batch_origin(key)).map(Arc::as_ptr))
                .collect();
            for (&origin, cancel) in &self.current {
                let mid = (origin.0 + BATCH / 2, origin.1 + BATCH / 2);
                if distance(mid, center) > distance(mid, self.center)
                    && !needed.contains(&Arc::as_ptr(cancel))
                {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        self.center = center;
        self.chunks.clear();
        // A worker produces the whole batch. Preserve the first request
        // for each origin so the view's priorities survive a cache miss.
        let mut queued = FxHashSet::default();
        for &key in chunks {
            let origin = batch_origin(key);
            if !self.current.contains_key(&origin)
                && !self.finished.contains(&key)
                && queued.insert(origin)
            {
                self.chunks.push(key);
                if self.chunks.len() >= REQUESTS {
                    break;
                }
            }
        }
    }
}
#[derive(Default)]
struct Shared {
    requests: Mutex<Requests>,
    halo: Halo,
    ready: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
    wake: Condvar,
    stop: AtomicBool,
}
impl Shared {
    fn complete(&self, detail: LodDetail, cancel: &AtomicBool) {
        let bytes = std::mem::size_of_val(detail.1.as_ref())
            + detail.1.iter().map(|c| c.spans.heap_bytes()).sum::<usize>();
        let mut requests = self.requests.lock().unwrap();
        loop {
            // Neighbouring requests can generate a chunk that is still
            // queued or cached. One copy is enough for this generator.
            if self.stop.load(Ordering::Relaxed)
                || cancel.load(Ordering::Relaxed)
                || requests.finished.contains(&detail.0)
            {
                return;
            }
            // A single unusually large result must still be deliverable.
            if requests.results.is_empty() || requests.bytes + bytes <= READY_BYTES {
                break;
            }
            requests.waiting = true;
            requests = self.wake.wait(requests).unwrap();
        }
        requests.finished.insert(detail.0);
        requests.results.push((detail, bytes));
        requests.bytes += bytes;
        drop(requests);
        if let Some(ready) = self.ready.get() {
            ready();
        }
    }

    fn take_results(&self) -> Vec<(LodDetail, usize)> {
        let mut requests = self.requests.lock().unwrap();
        let results = std::mem::take(&mut requests.results);
        requests.bytes = 0;
        if std::mem::take(&mut requests.waiting) {
            drop(requests);
            self.wake.notify_all();
        }
        results
    }

    fn stop(&self) {
        // A worker checking the condition must never miss the wakeup.
        let requests = self.requests.lock().unwrap_or_else(|e| e.into_inner());
        self.stop.store(true, Ordering::Relaxed);
        for cancel in requests.current.values() {
            cancel.store(true, Ordering::Relaxed);
        }
        drop(requests);
        self.wake.notify_all();
    }
}
fn distance((x, z): (i32, i32), center: [i32; 2]) -> i64 {
    let dx = i64::from(x * 16 + 8 - center[0]);
    let dz = i64::from(z * 16 + 8 - center[1]);
    dx * dx + dz * dz
}
struct Builder {
    footprint: Option<DetailFootprint>,
    shared: Arc<Shared>,
    threads: Vec<thread::JoinHandle<()>>,
}
impl Builder {
    fn new(terrain: Arc<VanillaTerrain>, background: bool) -> Self {
        let shared = Arc::new(Shared::default());
        // Idle priority: decoration only takes time the near chunks, the
        // ticks and the frame leave, so more cores can share it: a third of
        // the threads, rounded up (a 4-thread machine's one thread left idle
        // time while the far trees and structures came in).
        let count = horizon_threads::worker_count().div_ceil(3).clamp(1, 12);
        let threads = (0..count)
            .map(|_| Self::spawn(terrain.clone(), shared.clone(), background, count))
            .collect();
        Self {
            shared,
            threads,
            footprint: None,
        }
    }
    fn spawn(
        terrain: Arc<VanillaTerrain>,
        worker: Arc<Shared>,
        background: bool,
        threads: usize,
    ) -> thread::JoinHandle<()> {
        horizon_guest_stack::builder()
            .name("Far decoration".into())
            .spawn(move || {
                if background {
                    horizon_threads::idle_current();
                }
                // A superflat world's far ring is its flat ground (`FlatTerrain::lod_surface`);
                // a normal overworld rebuilt here would draw hills, oceans and trees.
                if !terrain.noise_ground() {
                    worker.stop();
                    return;
                }
                // Structure pieces have mutable one-shot placement flags. Sharing
                // gameplay's seeded pipeline would consume its chests/spawners.
                let generator = match OverworldGenerator::for_dimension(
                    terrain.generator.data().clone(),
                    terrain.seed,
                    &terrain.preset,
                    &terrain.dimension,
                ) {
                    Ok(generator) => generator,
                    Err(error) => {
                        log::warn!("Horizon: far decoration unavailable: {error}");
                        worker.stop();
                        return;
                    }
                };
                let mut state = generator.worker();
                loop {
                    let shaper = generator.chunk_shaper().map(|s| &**s);
                    let (area, cancel, halo) = {
                        let mut requests = worker.requests.lock().unwrap();
                        while requests.group.is_none()
                            && requests.chunks.is_empty()
                            && !worker.stop.load(Ordering::Relaxed)
                        {
                            requests = worker.wake.wait(requests).unwrap();
                        }
                        if worker.stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if shaper.is_none()
                            && let Some(group) =
                                requests.cooperate(&generator, threads, &worker.halo)
                        {
                            drop(requests);
                            worker.wake.notify_all();
                            if let Err(error) = group.run(|chunk| {
                                let pos = chunk.position();
                                let cols = columns(chunk, &terrain.biome_map, &terrain.dimension);
                                worker.complete(((pos.x, pos.z), cols), &group.cancel);
                            }) {
                                log::warn!(
                                    "Horizon: far decoration failed near {:?}: {error}",
                                    group.origins[0]
                                );
                                worker.stop();
                                break;
                            }
                            worker.requests.lock().unwrap().retire(&group);
                            continue;
                        }
                        let (area, cancel, view) = requests.claim(threads, shaper.is_none());
                        let mut halo = worker.halo.for_batch(
                            area.origin,
                            view,
                            requests
                                .current
                                .keys()
                                .copied()
                                .filter(|&key| !area.contains(key))
                                .chain(requests.chunks.iter().copied().map(batch_origin)),
                        );
                        if halo.view().is_some() && shaper.is_none() {
                            halo.footprint = requests.footprint.clone();
                        }
                        if requests.chunks.is_empty() {
                            requests.footprint = None;
                        }
                        (area, cancel, halo)
                    };
                    let result =
                        decorate_area(&mut state, area, shaper, Some(&halo), &cancel, |chunk| {
                            let pos = chunk.position();
                            let key = (pos.x, pos.z);
                            let columns = columns(chunk, &terrain.biome_map, &terrain.dimension);
                            worker.complete((key, columns), &cancel);
                        });
                    {
                        let mut requests = worker.requests.lock().unwrap();
                        for origin in area.origins() {
                            requests.current.remove(&origin);
                        }
                    }
                    match result {
                        Ok(_) => {}
                        Err(error) => {
                            log::warn!(
                                "Horizon: far decoration failed at {} {}: {error}",
                                area.origin.0,
                                area.origin.1
                            );
                            worker.stop();
                            break;
                        }
                    }
                }
            })
            .expect("far decoration worker")
    }
    fn request(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        if self.shared.stop.load(Ordering::Relaxed) {
            return;
        }
        let mut requests = self.shared.requests.lock().unwrap();
        requests.ask(chunks, center);
        requests.footprint = self
            .footprint
            .take()
            .filter(|_| !requests.chunks.is_empty());
        drop(requests);
        self.shared.wake.notify_all();
    }
}
impl Drop for Builder {
    fn drop(&mut self) {
        self.shared.stop();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Share the two-chunk terrain halo and one-chunk feature halo across adjacent
/// targets. Emit each target only after all nine feature centers have run.
/// These proto chunks never enter World, lighting or normal save queues. A level's chunk shaper
/// goes over each chunk as the real ones get it: on the terrain before decoration reads it, and
/// again before the chunk is drawn, over what features wrote.
fn decorate_area(
    worker: &mut GeneratorWorker,
    area: Area,
    shaper: Option<&dyn horizon_core::chunk_shape::ChunkShaper>,
    halo: Option<&Halo>,
    stop: &AtomicBool,
    mut emit: impl FnMut(&ProtoChunk),
) -> Result<FxHashMap<(i32, i32), ProtoChunk>, GeneratorError> {
    // Each region starts afresh; flags from a previous speculative structure
    // placement must not suppress blocks in this region.
    worker.forget_structure_starts();
    let origin = area.origin;
    let halo = halo.filter(|_| shaper.is_none() && area.width >= BATCH);
    let mut chunks = FxHashMap::default();
    // Preserve the original order for shapers and individual requests.
    if halo.is_none() {
        for dx in -2..area.width + 2 {
            for dz in -2..area.depth + 2 {
                if stop.load(Ordering::Relaxed) {
                    return Ok(FxHashMap::default());
                }
                let key = (origin.0 + dx, origin.1 + dz);
                let mut chunk = worker.generate_proto(ChunkPos::new(key.0, key.1))?;
                if let Some(shaper) = shaper {
                    chunk.shape(shaper);
                }
                chunks.insert(key, chunk);
            }
        }
    }
    let mut jobs = feature_centers(area, halo.and_then(Halo::view));
    let extent = halo.and_then(|s| s.footprint.as_deref());
    let wanted = |key| area.contains(key) && extent.is_none_or(|has| has(key));
    if extent.is_some() {
        area.retain_features(&mut jobs, &wanted);
    }
    let mut remaining = FxHashMap::<_, u8>::default();
    for &(x, z) in &jobs {
        for dx in -1..=1 {
            for dz in -1..=1 {
                *remaining.entry((x + dx, z + dz)).or_default() += 1;
            }
        }
    }
    for (x, z) in jobs {
        if stop.load(Ordering::Relaxed) {
            return Ok(FxHashMap::default());
        }
        // A feature sees precisely its 3x3 neighbourhood. Generate the
        // terrain when that neighbourhood first needs it, keeping the
        // feature order and all nine writes to every target unchanged.
        // This lets the centre appear before all 144 protos are ready.
        if let Some(halo) = halo {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let key = (x + dx, z + dz);
                    if let std::collections::hash_map::Entry::Vacant(entry) = chunks.entry(key) {
                        if stop.load(Ordering::Relaxed) {
                            return Ok(FxHashMap::default());
                        }
                        entry.insert(halo.terrain(worker, key)?);
                    }
                }
            }
        }
        let mut region: [ProtoChunk; 9] = std::array::from_fn(|i| {
            chunks
                .remove(&(x + i as i32 % 3 - 1, z + i as i32 / 3 - 1))
                .expect("generated neighborhood")
        });
        worker.decorate(&mut region)?;
        for chunk in region {
            let pos = chunk.position();
            chunks.insert((pos.x, pos.z), chunk);
        }
        for dx in -1..=1 {
            for dz in -1..=1 {
                let key = (x + dx, z + dz);
                if let Some(left) = remaining.get_mut(&key) {
                    *left -= 1;
                    if *left == 0 {
                        if wanted(key) {
                            let chunk = chunks.get_mut(&key).expect("generated target");
                            if let Some(shaper) = shaper {
                                chunk.shape(shaper);
                            }
                            emit(chunk);
                        }
                        // A joined batch lives longer than a single square.
                        // Free raw chunks as soon as their last writer leaves.
                        if area.joined() || extent.is_some() {
                            chunks.remove(&key);
                        }
                    }
                }
            }
        }
    }
    assert!(
        remaining.values().all(|&left| left == 0),
        "incomplete far decoration halo"
    );
    Ok(chunks)
}

#[cfg(test)]
fn decorated_batch(
    worker: &mut GeneratorWorker,
    origin: (i32, i32),
    size: i32,
    shaper: Option<&dyn horizon_core::chunk_shape::ChunkShaper>,
    halo: Option<&Halo>,
    stop: &AtomicBool,
    emit: impl FnMut(&ProtoChunk),
) -> Result<FxHashMap<(i32, i32), ProtoChunk>, GeneratorError> {
    decorate_area(worker, Area::square(origin, size), shaper, halo, stop, emit)
}

#[cfg(test)]
fn decorated_region(
    worker: &mut GeneratorWorker,
    center: (i32, i32),
    stop: &AtomicBool,
) -> Result<Option<ProtoChunk>, GeneratorError> {
    Ok(decorated_batch(worker, center, 1, None, None, stop, |_| {})?.remove(&center))
}
fn columns(chunk: &ProtoChunk, biome_map: &[u16], dimension: &str) -> Arc<[Column; 256]> {
    let states = chunk.data().block_states();
    let registry = chunk.data().registry();
    // The level's range, all of it inside its column; the column's bottom
    // stands for "no surface".
    let (min, height) = (chunk.terrain.min_y(), chunk.terrain.height());
    let max = min + height;
    let bottom = crate::chunk::ColumnLayout::of_level(min, height).min_y();
    let water = registry.default_state("minecraft:water");
    Arc::new(std::array::from_fn(|index| {
        let x = (index & 15) as i32;
        let z = (index >> 4) as i32;
        let mut column = Column::default();
        let mut plant = None;
        let mut strand = false;
        // Resolve the state once for a solid, empty or fluid run. Biomes
        // can change within a run, but only at the four-block quart boundary.
        let mut emit = |mut state: BlockStateId, mut y: i32, end: i32| {
            let properties = states.get(state);
            if properties.is_air() {
                return;
            }
            let mut name = registry.state(state).map_or("", |s| s.name.as_str());
            let hanging = crate::lod::hanging_plant(name);
            if !hanging
                && !properties.blocks_motion_in_heightmap()
                && !properties.has_fluid()
                && !crate::lod::visible_non_solid(name)
            {
                if crate::lod::surface_plant(name)
                    && let Some(s) = column.surface
                    && s.water.is_none()
                {
                    if s.height == y {
                        plant = Some((y, state, (end - y > 1).then_some(state)));
                    } else if let Some((base, _, upper)) = &mut plant
                        && *base + 1 == y
                    {
                        *upper = Some(state);
                    }
                }
                return;
            }
            // Keep the source water as the surface, even when a submerged
            // cutout supplies a second model inside that fluid.
            let mut fluid_state = state;
            if !properties.blocks_motion_in_heightmap()
                && properties.has_fluid()
                && !matches!(name, "minecraft:water" | "minecraft:lava")
                && let Some(water) = water
            {
                fluid_state = water;
                if !crate::lod::water_plant(name) {
                    state = water;
                }
                name = "minecraft:water";
            }
            let fluid = matches!(name, "minecraft:water" | "minecraft:lava");
            // shortcut: no propagated far block light, use the normal lighting
            // engine if accurate distant block-light propagation is required.
            // Skylight is `shade_sky`'s, once the column is complete.
            let light = if dimension == "minecraft:the_nether" {
                0
            } else {
                240
            } | if name == "minecraft:lava" {
                15 << 12
            } else {
                0
            };
            while y < end {
                let next = ((y | 3) + 1).min(end);
                let biome = biome_map
                    .get(chunk.biome_id_at(x, y, z).0 as usize)
                    .copied()
                    .unwrap_or(0);
                let span = Span {
                    min: y as i16,
                    max: next as i16,
                    state,
                    biome,
                    light,
                };
                column.push(span);
                if hanging {
                    strand = true;
                    y = next;
                    continue;
                }
                if fluid {
                    let surface = column.surface.get_or_insert(Surface {
                        height: bottom,
                        state: BlockStateId(0),
                        water: None,
                        biome,
                    });
                    surface.water = Some((next, fluid_state));
                } else {
                    column.surface = Some(Surface {
                        height: next,
                        state,
                        water: None,
                        biome,
                    });
                }
                y = next;
            }
        };
        let mut current = None;
        let mut first = min;
        let mut y = min;
        chunk
            .terrain
            .column_runs(x, z, min, max - 1, |state, blocks| {
                if current != Some(state) {
                    if let Some(previous) = current {
                        emit(previous, first, y);
                    }
                    current = Some(state);
                    first = y;
                }
                y += blocks as i32;
            });
        if let Some(state) = current {
            emit(state, first, y);
        }
        if dimension != "minecraft:the_nether" {
            shade_sky(
                &mut column,
                states,
                Dampening::PerLevel,
                strand.then_some(registry),
            );
        }
        // Keep the crossed model after shading, so it does not attenuate
        // the sky light of its support. A higher roof supersedes it.
        if let Some((y, state, upper)) = plant
            && column.surface.is_some_and(|s| s.height == y)
        {
            column.add_surface_plant(state, upper);
        }
        column
    }))
}
/// How much of its own dampening a run records, for [`shade_sky`]. Either
/// way the light it passes on to the spans under it is the same, so seabeds
/// and the ground under canopies are lit identically.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dampening {
    /// A span a level, as a real chunk's light has them. A column that
    /// `Column::reduced` merges with its neighbours needs this: a reduction
    /// takes the brightest light of each slice it merges, so one bright span
    /// for a whole sea lit its bed as brightly as its surface.
    PerLevel,
    /// One span for the run, lit as its top is. A previewed column already
    /// stands for a whole far cell and is never reduced against neighbouring
    /// columns, so nothing merges a run with the bed under it, and the levels
    /// between its top and its bottom reach no face that is drawn: the spans
    /// inside a run have neither a top nor a bottom face (`hides` matches on
    /// state, not light), and the side of a run is exposed at its top, where
    /// the light is the run's brightest -- below that the neighbour hides it,
    /// and above it `add_side` raises the light to the neighbour's own sky.
    ///
    /// Over real seed-1234 terrain, nine tiles each at levels 0, 2, 4 and 6,
    /// `PerLevel` leaves 18.7, 12.3, 12.0 and 12.6 spans a column where the
    /// runs themselves are 4.1 to 4.5: 64% to 78% of every stored far span
    /// was a gradient step, and a sea 15 blocks deep or more spent 16 spans
    /// on one.
    PerRun,
}
/// Skylight as it reaches the top of each span straight down from the sky:
/// fluids and leaves take a level per block, as vanilla's dampening does.
/// Full skylight everywhere lit seabeds and the ground under canopies as if
/// they stood in the open.
// ponytail: straight down only. Solid blocks take none, though vanilla's
// stop it: the faces under them that far terrain shows are cliffs and
// overhangs, which vanilla lights sideways from the open air, and they went
// black. The lighting engine for exact light.
fn shade_sky(
    column: &mut Column,
    states: &GenBlockStates,
    dampening: Dampening,
    models: Option<&horizon_world::registry::BlockRegistry>,
) {
    shade_runs(
        column,
        |id| {
            let state = states.get(id);
            // A solid block stops no light here, as the note above says; a
            // fluid or leaves take a level a block.
            !(state.motion && state.no_leaves)
                && !models
                    .and_then(|registry| registry.state(id))
                    .is_some_and(|s| crate::lod::hanging_plant(&s.name))
        },
        dampening,
    );
}
/// [`shade_sky`] over a predicate rather than the generator's block states,
/// which have no constructor outside `horizon-world`.
fn shade_runs(column: &mut Column, dampens: impl Fn(BlockStateId) -> bool, dampening: Dampening) {
    let mut sky = 15u32;
    let mut shaded = Vec::with_capacity(column.spans.len());
    for span in column.spans.iter().rev() {
        let lit = |min, max, sky: u32| Span {
            min,
            max,
            light: (span.light & !0xf0) | (sky << 4) as u16,
            ..*span
        };
        if !dampens(span.state) {
            shaded.push(lit(span.min, span.max, sky));
            continue;
        }
        if dampening == Dampening::PerRun {
            shaded.push(lit(span.min, span.max, sky));
            // What the per-level walk below leaves, so the spans under the
            // run are lit the same either way.
            let height = i32::from(span.max) - i32::from(span.min);
            sky = sky.saturating_sub(height.max(0) as u32);
            continue;
        }
        let mut top = span.max;
        while top > span.min {
            let bottom = if sky == 0 { span.min } else { top - 1 };
            shaded.push(lit(bottom, top, sky));
            sky = sky.saturating_sub((top - bottom) as u32);
            top = bottom;
        }
    }
    shaded.reverse();
    column.spans = shaded.into();
}

/// One sample cannot distinguish an arch from a hole in an isolated
/// column. Preserve the highest opening another sample also sees, using
/// only neighbours already present in this grid. The mesher closes any
/// remaining cavities that cannot be reached from outside the terrain.
/// Inputs run from sky down. Return the air interval above its floor.
fn supported_opening(
    samples: &[LodColumn],
    index: usize,
    side: usize,
    width: i32,
) -> Option<(i16, i16)> {
    let min_height = (width / 2).max(2);
    for pair in samples[index].1.windows(2) {
        let (bottom, top) = (pair[1].1, pair[0].0);
        if top.saturating_sub(bottom) < min_height {
            continue;
        }
        let neighbours = [
            (index % side != 0).then(|| index - 1),
            (index % side + 1 < side).then_some(index + 1),
            index.checked_sub(side),
            (index + side < samples.len()).then_some(index + side),
        ];
        if neighbours.into_iter().flatten().any(|other| {
            samples[other]
                .1
                .windows(2)
                .any(|p| top.min(p[0].0).saturating_sub(bottom.max(p[1].1)) >= min_height)
        }) {
            return Some((bottom as i16, top as i16));
        }
    }
    None
}

/// Close unsupported gaps and replace water from unsimulated aquifers
/// with the ground below. A river under an arch stays at its own level.
fn fill_under_surface(
    column: &mut Column,
    opening: Option<(i16, i16)>,
    fluid: impl Fn(BlockStateId) -> bool,
) {
    let Some(top) = column.spans.iter().rposition(|span| !fluid(span.state)) else {
        return;
    };
    let Some(ground) = column.spans[..=top].iter().find(|span| !fluid(span.state)) else {
        return;
    };
    let mut state = ground.state;
    let mut filled = Column {
        surface: column.surface,
        spans: crate::lod::Spans::with_capacity(column.spans.len()),
    };
    for (index, &span) in column.spans.iter().enumerate() {
        let mut span = span;
        if index <= top {
            if fluid(span.state) {
                if !opening.is_some_and(|(bottom, _)| bottom == span.max) {
                    span.state = state;
                }
            } else {
                state = span.state;
            }
            if let Some(below) = filled.spans.last_mut()
                && below.max < span.min
                && opening != Some((below.max, span.min))
            {
                below.max = span.min;
            }
        }
        filled.push(span);
    }
    *column = filled;
}

/// A whole tile inside visited chunks needs no density work at all. This
/// used to evaluate the lattice first and throw all of it away in the per-cell
/// cache check below.
fn cached_grid(
    hanging: &crate::lod::HangingStates,
    cache: &FxHashMap<(i32, i32), Arc<[Column; 256]>>,
    x: i32,
    z: i32,
    width: i32,
    side: usize,
) -> Option<Vec<Column>> {
    if width > 16 || cache.is_empty() {
        return None;
    }
    let mut columns = Vec::with_capacity(side * side);
    for dz in 0..side {
        for dx in 0..side {
            let (wx, wz) = (x + dx as i32 * width, z + dz as i32 * width);
            let cached = cache.get(&(wx >> 4, wz >> 4))?;
            columns.push(Column::reduced_with(
                hanging,
                cached,
                (wx & 15) as usize,
                (wz & 15) as usize,
                width as usize,
            ));
        }
    }
    Some(columns)
}

pub(super) struct VanillaLodSampler {
    hanging: crate::lod::HangingStates,
    generator: Arc<VanillaTerrain>,
    worker: GeneratorWorker,
    builder: Option<Builder>,
    vegetation: Arc<Vegetation>,
    islands: EndIslands,
    cache: FxHashMap<(i32, i32), Arc<[Column; 256]>>,
    order: VecDeque<((i32, i32), usize)>,
    cache_bytes: usize,
    details: Vec<LodDetail>,
    /// Reduced far detail: `lod_grid` approximates wide cells.
    approximate: bool,
}
impl VanillaLodSampler {
    pub(super) fn new(generator: Arc<VanillaTerrain>) -> Self {
        let worker = generator.generator.worker();
        let builder = Some(Builder::new(generator.clone(), true));
        let vegetation = Arc::new(Vegetation::new(
            generator.generator.data(),
            &generator.biome_map,
            generator.seed,
        ));
        let islands = EndIslands::new(generator.clone());
        Self {
            hanging: crate::lod::HangingStates::new(generator.generator.data().registry()),
            generator,
            worker,
            builder,
            vegetation,
            islands,
            cache: FxHashMap::default(),
            order: VecDeque::new(),
            cache_bytes: 0,
            details: Vec::new(),
            approximate: false,
        }
    }
}
impl LodSampler for VanillaLodSampler {
    fn set_detail_waker(&mut self, wake: Box<dyn Fn() + Send + Sync>) {
        if let Some(builder) = &self.builder {
            let _ = builder.shared.ready.set(wake);
        }
    }

    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        Some(Box::new(Self {
            hanging: self.hanging.clone(),
            generator: self.generator.clone(),
            worker: self.generator.generator.worker(),
            builder: None,
            vegetation: self.vegetation.clone(),
            islands: self.islands.fork(),
            cache: FxHashMap::default(),
            order: VecDeque::new(),
            cache_bytes: 0,
            details: Vec::new(),
            approximate: self.approximate,
        }))
    }
    fn set_approximate(&mut self, approximate: bool) {
        self.approximate = approximate;
    }
    fn set_detail_footprint(&mut self, view: DetailFootprint) {
        if let Some(builder) = &mut self.builder {
            builder.footprint = Some(view);
        }
    }
    fn request_detail(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        let mut missing = Vec::new();
        for &key in chunks {
            if let Some(columns) = self.cache.get(&key) {
                self.details.push((key, columns.clone()));
            } else {
                missing.push(key);
            }
        }
        if let Some(builder) = &mut self.builder {
            builder.request(&missing, center);
        }
    }
    fn drain_details(&mut self) -> Vec<LodDetail> {
        let Some(builder) = &self.builder else {
            return std::mem::take(&mut self.details);
        };
        for ((key, columns), bytes) in builder.shared.take_results() {
            self.order.push_back((key, bytes));
            self.cache_bytes += bytes;
            let old = self.cache.insert(key, columns.clone());
            debug_assert!(old.is_none());
            while self.cache.len() > CACHE || self.cache_bytes > CACHE_BYTES {
                let (old, cost) = self.order.pop_front().expect("cached decoration");
                self.cache.remove(&old);
                self.cache_bytes -= cost;
                builder
                    .shared
                    .requests
                    .lock()
                    .unwrap()
                    .finished
                    .remove(&old);
            }
            self.details.push((key, columns));
        }
        std::mem::take(&mut self.details)
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        self.column(x, z).surface
    }
    fn column(&mut self, x: i32, z: i32) -> Column {
        self.reduced_column(x, z, 1)
    }
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> Column {
        if width <= 16
            && let Some(columns) = self.cache.get(&(x >> 4, z >> 4))
        {
            return Column::reduced_with(
                &self.hanging,
                columns,
                (x & 15) as usize,
                (z & 15) as usize,
                width as usize,
            );
        }
        self.grid(x, z, width, 1).pop().unwrap_or_default()
    }
    fn grid(&mut self, x: i32, z: i32, width: i32, side: usize) -> Vec<Column> {
        if let Some(columns) = cached_grid(&self.hanging, &self.cache, x, z, width, side) {
            return columns;
        }
        let samples =
            match self
                .worker
                .lod_grid(x + width / 2, z + width / 2, width, side, self.approximate)
            {
                Ok(samples) => samples,
                Err(error) => {
                    log::warn!("Horizon: direct far sampling failed: {error}");
                    // LodSampler::grid reserves a short result for a retry.
                    // A full grid of air is valid terrain, e.g. the End void.
                    return Vec::new();
                }
            };
        let preserve =
            !self.approximate && width > 1 && self.generator.dimension == "minecraft:overworld";
        samples
            .iter()
            .enumerate()
            .map(|(index, (surface, spans))| {
                let (wx, wz) = (
                    x + (index % side) as i32 * width,
                    z + (index / side) as i32 * width,
                );
                if width <= 16
                    && let Some(columns) = self.cache.get(&(wx >> 4, wz >> 4))
                {
                    return Column::reduced_with(
                        &self.hanging,
                        columns,
                        (wx & 15) as usize,
                        (wz & 15) as usize,
                        width as usize,
                    );
                }
                let opening = if preserve {
                    supported_opening(&samples, index, side, width)
                } else {
                    None
                };
                self.preview_column(
                    wx + width / 2,
                    wz + width / 2,
                    width,
                    *surface,
                    spans,
                    opening,
                )
            })
            .collect()
    }
}
impl VanillaLodSampler {
    fn preview_column(
        &mut self,
        x: i32,
        z: i32,
        width: i32,
        surface: Option<SurfaceSample>,
        spans: &[(i32, i32, BlockStateId)],
        opening: Option<(i16, i16)>,
    ) -> Column {
        let surface = surface.map(|sample| self.generator.client_surface(sample));
        let biome = surface.map_or(0, |surface| surface.biome);
        let registry = self.generator.generator.data().registry();
        let mut column = Column {
            surface,
            spans: crate::lod::Spans::new(),
        };
        for &(min, max, state) in spans.iter().rev() {
            column.push(Span {
                min: min as i16,
                max: max as i16,
                state,
                biome,
                light: if self.generator.dimension == "minecraft:the_nether" {
                    0
                } else {
                    240
                } | if registry
                    .state(state)
                    .is_some_and(|s| s.name == "minecraft:lava")
                {
                    15 << 12
                } else {
                    0
                },
            });
        }
        let nether = self.generator.dimension == "minecraft:the_nether";
        let light = if nether { 0 } else { 240 };
        if width > 1 && self.generator.dimension == "minecraft:overworld" {
            let states = self.generator.generator.data().block_states();
            fill_under_surface(&mut column, opening, |state| states.get(state).has_fluid());
        }
        self.vegetation.apply(&mut column, x, z, width, light);
        self.islands.apply(&mut column, x, z, width, light);
        if !nether {
            shade_sky(
                &mut column,
                self.generator.generator.data().block_states(),
                Dampening::PerRun,
                None,
            );
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use horizon_world::native_load_context::DataLoadOrigin;
    #[test]
    fn opening_needs_a_matching_neighbour_and_resolvable_height() {
        let rock = BlockStateId(1);
        let arch = (None, vec![(92, 103, rock), (-64, 62, rock)]);
        let mut samples = vec![(None, Vec::new()); 9];
        samples[2] = arch.clone();
        samples[3] = arch.clone();
        assert_eq!(supported_opening(&samples, 2, 3, 4), None, "no row wrap");
        samples[5] = (None, vec![(80, 102, rock), (-64, 73, rock)]);
        assert_eq!(supported_opening(&samples, 2, 3, 4), Some((62, 92)));
        assert_eq!(supported_opening(&samples, 2, 3, 16), None);
        samples[5] = (None, vec![(57, 99, rock), (-64, 51, rock)]);
        assert_eq!(supported_opening(&samples, 2, 3, 4), None);
    }

    #[test]
    fn river_below_an_arch_survives_but_buried_water_does_not() {
        let cell = |min, max, state| Span {
            min,
            max,
            state: BlockStateId(state),
            biome: 0,
            light: 240,
        };
        let spans = vec![
            cell(-64, 0, 1),
            cell(0, 9, 2),
            cell(11, 60, 1),
            cell(60, 63, 2),
            cell(78, 98, 1),
        ];
        let mut column = Column {
            surface: None,
            spans: spans.into(),
        };
        let fluid = |s: BlockStateId| s.0 == 2;
        fill_under_surface(&mut column, Some((63, 78)), fluid);
        assert_eq!(
            column.spans.as_slice(),
            &[cell(-64, 60, 1), cell(60, 63, 2), cell(78, 98, 1)]
        );
        fill_under_surface(&mut column, None, fluid);
        assert_eq!(column.spans.as_slice(), &[cell(-64, 98, 1)]);
    }
    /// The all-cached path must return exactly the per-cell reductions the
    /// old override produced, including negative chunk coordinates.
    #[test]
    fn cached_grid_equals_each_cells_reduction() {
        let mut cache: FxHashMap<(i32, i32), Arc<[Column; 256]>> = FxHashMap::default();
        let columns: Arc<[Column; 256]> = Arc::new(std::array::from_fn(|i| {
            Column::from_surface(Some(Surface {
                height: 60 + i as i32 % 8,
                state: BlockStateId(i as u32 % 3 + 1),
                water: None,
                biome: 0,
            }))
        }));
        cache.insert((0, 0), columns.clone());
        cache.insert((-1, -1), columns.clone());
        for (x, z) in [(0, 0), (4, 4), (8, 8), (-8, -8), (-16, -16)] {
            let fast = cached_grid(&Default::default(), &cache, x, z, 4, 2)
                .unwrap_or_else(|| panic!("inside cached chunks at {x},{z}"));
            for dz in 0..2 {
                for dx in 0..2 {
                    let (wx, wz) = (x + dx * 4, z + dz * 4);
                    assert_eq!(
                        fast[dz as usize * 2 + dx as usize],
                        Column::reduced(&columns, (wx & 15) as usize, (wz & 15) as usize, 4)
                    );
                }
            }
        }
        // One missing chunk falls back to the generator path.
        assert!(cached_grid(&Default::default(), &cache, 12, 0, 4, 2).is_none());
        assert!(cached_grid(&Default::default(), &cache, 0, 0, 32, 2).is_none());
    }

    use super::*;
    #[test]
    fn far_detail_delivers_one_large_chunk_and_shutdown_releases_producers() {
        let shared = Arc::new(Shared::default());
        let (notify, ready) = std::sync::mpsc::channel();
        assert!(
            shared
                .ready
                .set(Box::new(move || {
                    notify.send(()).unwrap();
                }))
                .is_ok()
        );
        let columns = Arc::new(std::array::from_fn(|_| Column {
            spans: crate::lod::Spans::with_capacity(4096),
            ..Column::default()
        }));
        let producer = {
            let shared = shared.clone();
            let columns = columns.clone();
            thread::spawn(move || {
                let cancel = AtomicBool::new(false);
                for key in [(1, 2), (1, 2), (2, 2), (3, 2)] {
                    shared.complete((key, columns.clone()), &cancel);
                }
            })
        };
        let next = || {
            ready
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
        };
        next();
        let first = shared.take_results();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0.0, (1, 2));
        assert!(Arc::ptr_eq(&first[0].0.1, &columns));
        next();
        shared.stop();
        producer.join().unwrap();
        let last = shared.take_results();
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].0.0, (2, 2));
        assert!(ready.try_recv().is_err());
    }

    #[test]
    fn far_features_follow_the_near_view_across_batch_boundaries() {
        let mut requests = Requests::default();
        for (center, origin) in [((35, 53), (48, 64)), ((-36, -54), (-56, -72))] {
            requests.ask(&[origin], [center.0 * 16 + 15, center.1 * 16 + 9]);
            let view = requests.view_for(origin).unwrap();
            let expected = |(ax, az): (i32, i32)| {
                vanilla_order(center, 32)
                    .into_iter()
                    .filter(|&(x, z)| {
                        // All nine writers plus one preceding row per
                        // axis. Also test a batch to the left of the camera.
                        let axis = |v: i32, lo: i32, c: i32| {
                            (lo - 1..=lo + BATCH).contains(&v)
                                || (c < lo && v == lo - 2)
                                || (c >= lo + BATCH && v == lo + BATCH + 1)
                        };
                        axis(x, ax, center.0) && axis(z, az, center.1)
                    })
                    .collect::<Vec<_>>()
            };
            let adjacent = (origin.0 + BATCH, origin.1);
            let other = requests.view_for(adjacent).unwrap();
            assert!(Arc::ptr_eq(&view, &other));
            assert!(view.order.get().is_none());
            assert_eq!(expected(origin).len(), 121);
            // Rearranging the same requests must keep all common
            // feature centers in the same order, including the inner rim.
            let joined = Area {
                origin,
                width: 2 * BATCH,
                depth: BATCH,
            };
            let combined = feature_centers(joined, Some(&view));
            let separate = expected(origin);
            let common = combined
                .into_iter()
                .filter(|p| separate.contains(p))
                .collect::<Vec<_>>();
            assert_eq!(common, separate);
            let local = feature_centers(Area::square(origin, BATCH), None);
            let center_only = separate
                .into_iter()
                .filter(|p| local.contains(p))
                .collect::<Vec<_>>();
            assert_eq!(center_only.len(), local.len());
            assert_ne!(center_only, local);
            requests.ask(&[(4096, -8192)], [65536, -131072]);
            assert!(requests.view_for(origin).is_none());
            // An in-flight batch keeps the order it started with.
            for key in [origin, adjacent] {
                assert_eq!(
                    feature_centers(Area::square(key, BATCH), Some(&view)),
                    expected(key)
                );
            }
        }
    }

    /// The far decoration threads build what the latest request asks for:
    /// the columns an earlier one asked for, left behind since, are not built.
    #[test]
    fn far_detail_follows_the_latest_request() {
        let mut requests = Requests::default();
        requests.ask(&[(24, 2), (25, 1), (-17, 0), (-24, 1), (10, 0)], [0, 0]);
        assert_eq!(requests.chunks, [(24, 2), (-17, 0), (10, 0)]);
        requests.ask(&[(0, 0), (1, 0), (40, 0)], [0, 0]);
        // Flown on east: the columns at the start are behind, out of the request.
        let still_wanted = requests.start(batch_origin((48, 0)));
        let old = requests.start((0, 0));
        let approaching = requests.start((56, 8));
        requests.finished.insert((41, 0));
        requests.ask(&[(40, 0), (41, 0), (48, 1), (60, 3)], [640, 0]);
        // Neither what is being built nor what is done is asked for again.
        assert_eq!(requests.chunks, [(40, 0), (60, 3)]);
        assert_eq!(requests.center, [640, 0]);
        assert!(old.load(Ordering::Relaxed));
        assert!(!still_wanted.load(Ordering::Relaxed));
        assert!(!approaching.load(Ordering::Relaxed));
        requests.ask(&[(60, 3)], [624, 0]);
        assert!(!still_wanted.load(Ordering::Relaxed));
        requests.ask(&[(-80, 3)], [-1280, 0]);
        assert!(still_wanted.load(Ordering::Relaxed));
        assert!(approaching.load(Ordering::Relaxed));
    }
    #[test]
    #[ignore = "daily"]
    fn decorated_lod_refines_real_seed_canopies_and_all_dimensions() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::new(terrain_resources, 1234)?);
        let mut sampler = VanillaLodSampler::new(terrain.clone());
        // This bounded test waits for decoration. Idle workers can be starved
        // by other tests, so keep the real request/result path at normal priority.
        sampler.builder = Some(Builder::new(terrain.clone(), false));
        let mut fork = sampler.fork().expect("independent far sampler");
        let direct = sampler.grid(-1024, 0, 32, 16);
        assert_eq!(
            direct,
            fork.grid(-1024, 0, 32, 16),
            "sampling workers must agree on seed/biome vegetation"
        );
        let grass = assets
            .registry
            .default_state("minecraft:grass_block")
            .unwrap();
        let planted = |ground, biome, width, x, z| {
            let mut column = Column::from_surface(Some(Surface {
                height: 80,
                state: ground,
                water: None,
                biome,
            }));
            sampler.vegetation.apply(&mut column, x, z, width, 240);
            column
        };
        let forest = biomes.id("minecraft:forest");
        let plains = biomes.id("minecraft:plains");
        let leaves = |column: &Column| {
            column.spans.iter().any(|span| {
                assets
                    .registry
                    .state(span.state)
                    .unwrap()
                    .name
                    .ends_with("_leaves")
            })
        };
        let mut forest_count = 0;
        let mut plains_count = 0;
        for z in 0..64 {
            for x in 0..64 {
                forest_count += usize::from(leaves(&planted(grass, forest, 1, x, z)));
                plains_count += usize::from(leaves(&planted(grass, plains, 1, x, z)));
            }
        }
        assert!(
            forest_count > 1000 && forest_count > plains_count * 4,
            "feature-derived vegetation density: forest={forest_count}, plains={plains_count}"
        );
        for width in [16, 32, 128, 512, 1024] {
            assert!(
                leaves(&planted(grass, forest, width, 0, 0)),
                "forest canopy missing at scale {width}"
            );
        }
        // The End's chorus plants come from the biome's own feature data: only
        // end highlands carry it, and only end stone is a valid ground.
        let end_stone = assets
            .registry
            .default_state("minecraft:end_stone")
            .unwrap();
        let chorus_name = |state| {
            matches!(
                assets.registry.state(state).unwrap().name.as_str(),
                "minecraft:chorus_plant" | "minecraft:chorus_flower"
            )
        };
        let chorus = |column: &Column| column.spans.iter().any(|span| chorus_name(span.state));
        let highlands = biomes.id("minecraft:end_highlands");
        assert!(
            sampler.vegetation.chorus_count(highlands).unwrap_or(0.) > 0.,
            "end highlands keep the chorus feature"
        );
        assert_eq!(
            sampler.vegetation.chorus_count(forest),
            None,
            "a biome without the feature estimates none"
        );
        let mut highlands_count = 0;
        let mut control_count = 0;
        for z in 0..64 {
            for x in 0..64 {
                highlands_count += usize::from(chorus(&planted(end_stone, highlands, 1, x, z)));
                control_count += usize::from(chorus(&planted(end_stone, forest, 1, x, z)));
            }
        }
        assert!(
            highlands_count > 0 && control_count == 0,
            "feature-derived chorus density: highlands={highlands_count}, forest={control_count}"
        );
        let stem = (0..64)
            .flat_map(|z| (0..64).map(move |x| (x, z)))
            .map(|(x, z)| planted(end_stone, highlands, 1, x, z))
            .find(|column| chorus(column))
            .expect("a chorus column");
        let plant = stem
            .spans
            .iter()
            .find(|span| chorus_name(span.state))
            .unwrap();
        assert!(
            (2..=5).contains(&(i32::from(plant.max - plant.min))),
            "stem height follows the feature's 2..=5"
        );
        let top = stem.spans.last().unwrap();
        assert_eq!(
            assets.registry.state(top.state).unwrap().name,
            "minecraft:chorus_flower"
        );
        assert_eq!(stem.surface.unwrap().height, i32::from(top.max));
        let mut wide = 0;
        for width in [2, 4] {
            for z in (0..64).step_by(2) {
                for x in (0..64).step_by(2) {
                    wide += usize::from(chorus(&planted(end_stone, highlands, width, x, z)));
                }
            }
        }
        assert!(wide > 0, "nearby LOD cells still draw chorus");
        for z in (0..64).step_by(16) {
            for x in (0..64).step_by(16) {
                assert!(
                    !chorus(&planted(end_stone, highlands, 16, x, z)),
                    "a 16-block cell is too wide to read as one plant"
                );
            }
        }
        let key = (-64, 0);
        sampler.request_detail(&[key], [-1024, 0]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let generated = loop {
            if let Some((_, columns)) = sampler.drain_details().into_iter().find(|(k, _)| *k == key)
            {
                break columns;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "decoration worker stalled"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let count = |suffix: &str| {
            generated
                .iter()
                .flat_map(|column| &column.spans)
                .filter(|span| {
                    assets
                        .registry
                        .state(span.state)
                        .unwrap()
                        .name
                        .ends_with(suffix)
                })
                .map(|span| i32::from(span.max - span.min))
                .sum::<i32>()
        };
        assert!(count("_leaves") > 0, "unexplored forest has a real canopy");
        assert!(count("_log") > 0, "canopy retains its trunks");
        let sky = |span: &Span| (span.light >> 4) & 15;
        assert!(
            generated
                .iter()
                .filter_map(|column| column.spans.last())
                .all(|top| sky(top) == 15),
            "the top of every column is in the open"
        );
        assert!(
            generated
                .iter()
                .flat_map(|column| &column.spans)
                .any(|span| (1..15).contains(&sky(span))),
            "ground under the canopy is shaded, not black"
        );
        assert!(generated.iter().all(|column| {
            column
                .spans
                .windows(2)
                .all(|pair| pair[0].max <= pair[1].min)
        }));
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(
                    sampler.column(key.0 * 16 + x, key.1 * 16 + z),
                    generated[(z * 16 + x) as usize]
                );
            }
        }
        sampler.request_detail(&[key], [-1024, 0]);
        let cached = sampler.drain_details();
        assert!(
            Arc::ptr_eq(&cached[0].1, &generated),
            "reuses completed compact data"
        );
        drop(sampler);
        // A view abandoned after the first finished target should leave
        // the rest of the halo ungenerated. The target itself still has
        // all nine neighbour writes and must match an uninterrupted pass.
        let mut interrupted = terrain.generator.worker();
        let cancel = AtomicBool::new(false);
        let mut first = None;
        assert!(
            decorated_batch(
                &mut interrupted,
                key,
                BATCH,
                None,
                Some(&Halo::default()),
                &cancel,
                |chunk| {
                    let pos = chunk.position();
                    first.get_or_insert_with(|| {
                        (
                            (pos.x, pos.z),
                            columns(chunk, &terrain.biome_map, "minecraft:overworld"),
                        )
                    });
                    cancel.store(true, Ordering::Relaxed);
                }
            )?
            .is_empty()
        );
        assert!(interrupted.stage_timings().chunks < (BATCH + 4).pow(2) as u64);
        let (first_key, first_columns) = first.unwrap();
        drop(interrupted);
        let mut worker = terrain.generator.worker();
        let started = std::time::Instant::now();
        for x in 0..BATCH {
            for z in 0..BATCH {
                decorated_region(&mut worker, (key.0 + x, key.1 + z), &AtomicBool::new(false))?
                    .unwrap();
            }
        }
        let separate = started.elapsed();
        let started = std::time::Instant::now();
        let mut emitted = FxHashMap::default();
        let halo = Halo::default();
        let east = (key.0 + BATCH, key.1);
        let first_batch = halo.for_batch(key, None, std::iter::once(east));
        let region = decorated_batch(
            &mut worker,
            key,
            BATCH,
            None,
            Some(&first_batch),
            &AtomicBool::new(false),
            |chunk| {
                let pos = chunk.position();
                assert!(
                    emitted
                        .insert(
                            (pos.x, pos.z),
                            columns(chunk, &terrain.biome_map, "minecraft:overworld")
                        )
                        .is_none()
                );
            },
        )?;
        eprintln!(
            "far generation: {} separate targets={separate:?}, shared targets={:?}",
            emitted.len(),
            started.elapsed()
        );
        assert_eq!(emitted.len(), (BATCH * BATCH) as usize);
        assert_eq!(emitted[&first_key], first_columns);
        for (key, data) in emitted {
            assert_eq!(
                data,
                columns(&region[&key], &terrain.biome_map, "minecraft:overworld"),
                "emitted before all neighbouring features completed"
            );
        }
        drop(region);
        // A different worker picks up the batch to the east. Decorations
        // from the first batch must not be present in its terrain inputs.
        let last_batch = halo.for_batch(east, None, std::iter::empty());
        let mut other = terrain.generator.worker();
        let mut reused = FxHashMap::default();
        decorated_batch(
            &mut other,
            east,
            BATCH,
            None,
            Some(&last_batch),
            &AtomicBool::new(false),
            |chunk| {
                let pos = chunk.position();
                reused.insert(
                    (pos.x, pos.z),
                    columns(chunk, &terrain.biome_map, "minecraft:overworld"),
                );
            },
        )?;
        assert!(other.stage_timings().chunks < (BATCH + 4).pow(2) as u64);
        assert_eq!(reused.len(), (BATCH * BATCH) as usize);
        decorated_batch(
            &mut worker,
            east,
            BATCH,
            None,
            None,
            &AtomicBool::new(false),
            |chunk| {
                let pos = chunk.position();
                assert_eq!(
                    reused.remove(&(pos.x, pos.z)).unwrap(),
                    columns(chunk, &terrain.biome_map, "minecraft:overworld")
                );
            },
        )?;
        assert!(reused.is_empty());
        // The common border must see all nine writes before either
        // final chunk is released. Count actual terrain builds without
        // relying on cached protos from the square runs above.
        group::compare(&terrain)?;
        let mut pair = Requests::default();
        pair.ask(&[(48, 64), (56, 64)], [560, 860]);
        let (area, cancel, view) = pair.claim(1, true);
        let joint = Halo::default().for_batch(area.origin, view.clone(), std::iter::empty());
        let mut combined = terrain.generator.worker();
        let mut outputs = FxHashSet::default();
        let retain = |p: (i32, i32)| [(48, 64), (48, 65), (49, 64), (54, 65)].contains(&p);
        let mut expected = FxHashMap::default();
        let left = decorate_area(&mut combined, area, None, Some(&joint), &cancel, |chunk| {
            let pos = chunk.position();
            assert!(area.contains((pos.x, pos.z)));
            assert!(outputs.insert((pos.x, pos.z)));
            if retain((pos.x, pos.z)) {
                expected.insert(
                    (pos.x, pos.z),
                    columns(chunk, &terrain.biome_map, "minecraft:overworld"),
                );
            }
        })?;
        assert!(left.is_empty());
        assert_eq!(outputs.len(), (2 * BATCH * BATCH) as usize);
        assert!(combined.stage_timings().chunks < 2 * (BATCH + 4).pow(2) as u64);
        let mut trimmed = Halo::default().for_batch(area.origin, view, std::iter::empty());
        trimmed.footprint = Some(Arc::new(retain));
        let mut scoped = terrain.generator.worker();
        assert_eq!(expected.len(), 4);
        let left = decorate_area(&mut scoped, area, None, Some(&trimmed), &cancel, |chunk| {
            let pos = chunk.position();
            assert_eq!(
                expected.remove(&(pos.x, pos.z)).unwrap(),
                columns(chunk, &terrain.biome_map, "minecraft:overworld")
            );
        })?;
        assert!(expected.is_empty() && left.is_empty());
        assert!(scoped.stage_timings().chunks < combined.stage_timings().chunks);
        assert_eq!(batch_origin((-1, -BATCH - 1)), (-BATCH, -2 * BATCH));
        let stop = AtomicBool::new(true);
        assert!(decorated_region(&mut terrain.generator.worker(), key, &stop)?.is_none());
        for (dimension, center) in [
            ("minecraft:the_nether", (0, 0)),
            ("minecraft:the_end", (16, 0)),
        ] {
            let generator = OverworldGenerator::for_dimension(
                terrain.generator.data().clone(),
                1234,
                "minecraft:normal",
                dimension,
            )?;
            let mut emitted = 0;
            let mut region = decorated_batch(
                &mut generator.worker(),
                center,
                BATCH,
                None,
                None,
                &AtomicBool::new(false),
                |_| emitted += 1,
            )?;
            assert_eq!(emitted, (BATCH * BATCH) as usize);
            let chunk = region.remove(&center).unwrap();
            let data = columns(&chunk, &terrain.biome_map, dimension);
            if dimension == "minecraft:the_nether" {
                assert!(
                    data.iter()
                        .flat_map(|c| &c.spans)
                        .all(|s| s.light & 0xf0 == 0)
                );
                assert!(data.iter().flat_map(|c| &c.spans).any(|s| {
                    assets.registry.state(s.state).unwrap().name == "minecraft:lava"
                        && s.light >> 12 == 15
                }));
            } else {
                assert!(
                    data.iter().all(|c| c.spans.is_empty()),
                    "End void stays empty"
                );
            }
        }
        // A level's chunk shaper goes over far decoration's chunks as over the real ones: one that
        // empties the target leaves nothing to draw there, trees and ores included.
        #[derive(Debug)]
        struct Empty((i32, i32));
        impl horizon_core::chunk_shape::ChunkShaper for Empty {
            fn shape(
                &self,
                cx: i32,
                cz: i32,
                fill: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
            ) {
                if (cx, cz) != self.0 {
                    return;
                }
                for i in 0..256 {
                    fill(horizon_core::chunk_shape::ShapedRun {
                        x: cx * 16 + i % 16,
                        z: cz * 16 + i / 16,
                        y: -64,
                        height: 448,
                        block: "minecraft:air",
                    });
                }
            }
            fn keeps_piece(&self, _: [i32; 3], _: [i32; 3]) -> bool {
                true
            }
        }
        let mut shaped = None;
        decorated_batch(
            &mut terrain.generator.worker(),
            key,
            BATCH,
            Some(&Empty(key)),
            Some(&Halo::default()),
            &AtomicBool::new(false),
            |chunk| {
                let pos = chunk.position();
                if (pos.x, pos.z) == key {
                    shaped = Some(columns(chunk, &terrain.biome_map, "minecraft:overworld"));
                }
            },
        )?;
        assert!(
            shaped
                .expect("target emitted")
                .iter()
                .all(|c| c.spans.is_empty()),
            "an emptied chunk draws nothing far away"
        );
        // Reuse the saved-proto bastion fixture. Repeated speculative regions
        // must reconstruct structures after their one-shot placement flags ran.
        let generator = OverworldGenerator::for_dimension(
            terrain.generator.data().clone(),
            -1860902098141295193,
            "minecraft:normal",
            "minecraft:the_nether",
        )?;
        let mut worker = generator.worker();
        let mut previous = None;
        for _ in 0..2 {
            let chunk = decorated_region(&mut worker, (3, 7), &AtomicBool::new(false))?.unwrap();
            assert!(
                chunk
                    .structures()
                    .iter()
                    .any(|(name, _, _, _)| name.contains("bastion"))
            );
            let data = columns(&chunk, &terrain.biome_map, "minecraft:the_nether");
            let snapshot = (data, chunk.block_entities);
            if let Some(previous) = &previous {
                assert_eq!(
                    &snapshot, previous,
                    "speculative structure state leaked between regions"
                );
            }
            previous = Some(snapshot);
        }
        Ok(())
    }
    /// Small End islands are decoration over the void, so the direct sampler
    /// has to estimate them from `end_island_decorated`.
    #[test]
    #[ignore = "daily"]
    fn end_small_islands_are_estimated_over_the_void() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::for_dimension(
            terrain_resources,
            1234,
            "minecraft:the_end",
        )?);
        let mut sampler = VanillaLodSampler::new(terrain.clone());
        let mut search = terrain.generator.worker();
        let mut center = None;
        'search: for x in (1024..=8192).step_by(512) {
            for z in (-8192..=8192).step_by(512) {
                let biome = search.noise_biomes(&[[x >> 2, 16, z >> 2]]);
                if biome.first().and_then(|name| name.as_deref())
                    != Some("minecraft:small_end_islands")
                {
                    continue;
                }
                if search.surface_sample(x, z).is_some() {
                    continue;
                }
                center = Some((x, z));
                break 'search;
            }
        }
        let (cx, cz) = center.expect("a small end islands region");
        let end_stone = assets
            .registry
            .default_state("minecraft:end_stone")
            .unwrap();
        // The estimator itself, a wide void at one block per cell.
        let mut islands = 0;
        for z in cz - 128..cz + 128 {
            for x in cx - 128..cx + 128 {
                let mut column = Column::default();
                sampler.islands.apply(&mut column, x, z, 1, 240);
                let Some(surface) = column.surface else {
                    continue;
                };
                assert!(
                    (56..=71).contains(&surface.height),
                    "island top at {}",
                    surface.height
                );
                assert_eq!(surface.state, end_stone);
                assert!(column.spans.iter().any(|span| {
                    span.state == end_stone && i32::from(span.max) == surface.height
                }));
                assert!(
                    column.spans.iter().all(|span| i32::from(span.min) >= 45),
                    "an estimated island floats above the void"
                );
                islands += 1;
            }
        }
        assert!(islands > 0, "no estimated small islands in a 256² void");
        // And through the whole direct-sampling path with the real biome map.
        let sampled = sampler.grid(cx - 32, cz - 32, 1, 64);
        assert!(
            sampled.iter().any(|column| column
                .surface
                .is_some_and(|surface| surface.state == end_stone)),
            "direct sampling shows an island in the real small end islands biome"
        );
        Ok(())
    }
    /// The refined path must keep the real feature's end stone in its columns.
    #[test]
    #[ignore = "daily"]
    fn end_small_islands_from_decoration_survive_far_columns() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::for_dimension(
            terrain_resources,
            1234,
            "minecraft:the_end",
        )?);
        let sampler = VanillaLodSampler::new(terrain.clone());
        let mut worker = terrain.generator.worker();
        let stop = AtomicBool::new(false);
        let mut centers = Vec::new();
        'search: for cx in (64..=512).step_by(4) {
            for cz in (-512..=512).step_by(4) {
                let (x, z) = (cx * 16 + 8, cz * 16 + 8);
                let biome = worker.noise_biomes(&[[x >> 2, 16, z >> 2]]);
                if biome.first().and_then(|name| name.as_deref())
                    != Some("minecraft:small_end_islands")
                {
                    continue;
                }
                if worker.surface_sample(x, z).is_some() {
                    continue;
                }
                centers.push((cx, cz));
                if centers.len() >= 200 {
                    break 'search;
                }
            }
        }
        for &(cx, cz) in &centers {
            // The replay is cheap; only decorate chunks it actually places in.
            let origins = sampler.islands.origins(cx, cz);
            if origins.is_empty() {
                continue;
            }
            let Some(chunk) = decorated_region(&mut worker, (cx, cz), &stop)? else {
                continue;
            };
            for [x, y, z] in &origins {
                assert!((55..=70).contains(y), "island origin at y {y} in {cx} {cz}");
                assert_eq!(
                    chunk.block_name(*x, *y, *z),
                    "minecraft:end_stone",
                    "exact origin {x} {y} {z} is the real island's top centre"
                );
            }
            let min = chunk.terrain.min_y();
            let max = min + chunk.terrain.height();
            let mut raw = 0;
            for y in min..max {
                for z in 0..16 {
                    for x in 0..16 {
                        raw += usize::from(chunk.block_name(x, y, z) == "minecraft:end_stone");
                    }
                }
            }
            let kept: usize = columns(&chunk, &terrain.biome_map, "minecraft:the_end")
                .iter()
                .flat_map(|column| &column.spans)
                .filter(|span| {
                    assets.registry.state(span.state).unwrap().name == "minecraft:end_stone"
                })
                .map(|span| (span.max - span.min) as usize)
                .sum();
            assert_eq!(
                raw, kept,
                "far columns keep the real small island in {cx} {cz}"
            );
            return Ok(());
        }
        panic!(
            "no exact small end island among {} candidates",
            centers.len()
        );
    }
    /// Vanilla decoration places chorus plants in the End; the far columns must
    /// keep them even though they are not motion-blocking blocks.
    #[test]
    #[ignore = "daily"]
    fn end_far_columns_keep_real_chorus_plants() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::for_dimension(
            terrain_resources,
            1234,
            "minecraft:the_end",
        )?);
        let mut worker = terrain.generator.worker();
        let chorus = |state| {
            matches!(
                assets.registry.state(state).unwrap().name.as_str(),
                "minecraft:chorus_plant" | "minecraft:chorus_flower"
            )
        };
        let mut checked = 0;
        'search: for cx in (-160..=160).step_by(16) {
            for cz in (-160..=160).step_by(16) {
                let (x, z) = (cx * 16 + 8, cz * 16 + 8);
                let biome = worker.noise_biomes(&[[x >> 2, 16, z >> 2]]);
                if biome.first().and_then(|name| name.as_deref()) != Some("minecraft:end_highlands")
                {
                    continue;
                }
                if worker.surface_sample(x, z).is_none() {
                    continue;
                }
                checked += 1;
                if checked > 24 {
                    break 'search;
                }
                let Some(chunk) = decorated_region(&mut worker, (cx, cz), &AtomicBool::new(false))?
                else {
                    continue;
                };
                let min = chunk.terrain.min_y();
                let max = min + chunk.terrain.height();
                let mut raw = 0;
                for y in min..max {
                    for zz in 0..16 {
                        for xx in 0..16 {
                            raw += usize::from(chorus(chunk.block(xx, y, zz)));
                        }
                    }
                }
                if raw == 0 {
                    continue;
                }
                let kept: usize = columns(&chunk, &terrain.biome_map, "minecraft:the_end")
                    .iter()
                    .flat_map(|column| &column.spans)
                    .filter(|span| chorus(span.state))
                    .map(|span| (span.max - span.min) as usize)
                    .sum();
                assert_eq!(
                    raw, kept,
                    "far columns keep every real chorus block in {cx} {cz}"
                );
                return Ok(());
            }
        }
        panic!("no generated end_highlands chunk with chorus among {checked} candidates");
    }
}
