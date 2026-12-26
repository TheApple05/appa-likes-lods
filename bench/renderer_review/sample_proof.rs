// For the replay wrapper: fixed observation camera [16., 96., 304.], yaw 0,
// pitch 90, vertical FOV 61. Only the planning camera moves. The sampled
// square is [0,32) x [288,320) with its top at Y=64.
fn sample_probe(
    root: &std::path::Path,
    assets: Arc<Assets>,
    render: Arc<RenderAssets>,
    renderer: &mut Renderer,
    shot: impl Fn(&mut Renderer, &str) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    use horizon_client_render::{
        biome::Biomes,
        blocks::BlockFacts,
        light::LightTables,
        lod::{Column, Lod, Span, Surface, TileKey},
        mesher::MeshTables,
        models,
        streaming::{LodSampler, LodSource, WorkerContext},
    };
    use std::{
        collections::BTreeSet,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };

    const PARENT: TileKey = TileKey {
        x: 0,
        z: 9,
        level: 1,
    };
    const LIMIT: Duration = Duration::from_secs(30);
    const SETTLE: Duration = Duration::from_millis(720);
    fn child(key: TileKey) -> bool {
        key.level == 0 && (0..2).contains(&key.x) && (18..20).contains(&key.z)
    }

    struct Source {
        tiles: [Column; 5],
        children: AtomicUsize,
        requests: AtomicUsize,
        returned: AtomicBool,
        resume: Mutex<mpsc::Receiver<()>>,
    }
    impl Source {
        fn at(&self, x: i32, z: i32) -> Option<&Column> {
            if !(0..32).contains(&x) || !(288..320).contains(&z) {
                return None;
            }
            // A continuous stone-brick border around four materials. Its
            // edges are even, so both sample widths see the same surface.
            let z = z - 288;
            let index = if !(2..30).contains(&x) || !(2..30).contains(&z) {
                4
            } else {
                (x / 16 + 2 * (z / 16)) as usize
            };
            Some(&self.tiles[index])
        }
    }
    struct Sampler(Arc<Source>);
    impl LodSource for Source {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            Box::new(Sampler(self))
        }
    }
    impl LodSampler for Sampler {
        fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
            self.0.at(x, z).and_then(|c| c.surface)
        }
        fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<Column> {
            if (x, z, stride, side) == (0, 288, 2, 16) {
                // No retries, fake ready entries or synthetic removals. Only
                // the first parent request waits, with a bounded fail-safe.
                if self.0.requests.fetch_add(1, Ordering::SeqCst) == 0
                    && self.0.resume.lock().unwrap().recv_timeout(LIMIT).is_err()
                {
                    return Vec::new();
                }
                self.0.returned.store(true, Ordering::SeqCst);
            } else if stride == 1 && side == 16 && self.0.at(x, z).is_some() {
                let bit = x / 16 + 2 * (z / 16 - 18);
                self.0.children.fetch_or(1 << bit, Ordering::SeqCst);
            }
            if x >= 32
                || z >= 320
                || x + stride * side as i32 <= 0
                || z + stride * side as i32 <= 288
            {
                return vec![Column::default(); side * side];
            }
            (0..side * side)
                .map(|i| {
                    self.0
                        .at(
                            x + (i % side) as i32 * stride,
                            z + (i / side) as i32 * stride,
                        )
                        .cloned()
                        .unwrap_or_default()
                })
                .collect()
        }
    }

    let registry = assets.registry;
    let facts = BlockFacts::load(root, registry)?;
    let resources = horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf());
    let biomes = Arc::new(Biomes::load(&resources)?);
    let biome = biomes.id("minecraft:plains");
    let tables = Arc::new(MeshTables::new(
        &assets,
        &render,
        &facts,
        models::load_visibility(root, registry)?,
        None,
    )?);
    let light = Arc::new(LightTables::load(root, registry, &facts)?);
    let context = Arc::new(WorkerContext {
        assets,
        render,
        tables,
        biomes,
        light,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let tiles = [
        "grass_block",
        "sand",
        "red_sand",
        "oak_planks",
        "stone_bricks",
    ]
    .map(|name| {
        let state = registry
            .default_state(&format!("minecraft:{name}"))
            .expect("fixture block");
        let mut c = Column::default();
        c.push(Span {
            min: 62,
            max: 64,
            state,
            biome,
            light: 240,
        });
        c.surface = Some(Surface {
            height: 64,
            state,
            water: None,
            biome,
        });
        c
    });
    let (send, resume) = mpsc::channel();
    let source = Arc::new(Source {
        tiles,
        children: AtomicUsize::new(0),
        requests: AtomicUsize::new(0),
        returned: AtomicBool::new(false),
        resume: Mutex::new(resume),
    });
    let mut lod = Lod::new(source.clone(), context);
    // Drop the sender before Lod on early exit so a blocked sampler wakes.
    let mut release = Some(send);
    lod.set_reduced_detail(true);
    let mut live = BTreeSet::new();
    let mut early = 0usize;
    let mut released = 0usize;
    let mut published = false;
    shot(renderer, "empty")?;
    let start = Instant::now();
    for (name, z) in [("from", 17.), ("first", 0.), ("settled", 0.)] {
        if name == "settled" {
            println!("sample: release parent after {early} early child removals");
            release.take().unwrap().send(())?;
        }
        let phase = Instant::now();
        let mut stable = None;
        loop {
            let mut draws = lod.update([16., 100., z], 16, 64, Some(Default::default()), None);
            let mut removed = lod.removed();
            draws.retain(|(k, _)| *k == PARENT || child(*k));
            removed.retain(|k| *k == PARENT || child(*k));
            if !draws.is_empty() || !removed.is_empty() {
                stable = None;
                println!(
                    "sample {name} +{} ms: mesh {:?}, remove {:?}",
                    start.elapsed().as_millis(),
                    draws
                        .iter()
                        .map(|(k, m)| (*k, m.solid.len() / 4))
                        .collect::<Vec<_>>(),
                    removed
                );
            }
            for (key, mesh) in &draws {
                if mesh.solid.is_empty() {
                    return Err(format!("empty target mesh {key:?}").into());
                }
                live.insert(*key);
                published |= *key == PARENT;
            }
            for key in &removed {
                if live.remove(key) && child(*key) {
                    released += 1;
                    early += usize::from(!published);
                }
            }
            renderer.queue_lods(draws, removed, lod.take_cutout());
            renderer.upload_lods(LIMIT);
            let requests = source.requests.load(Ordering::SeqCst);
            let returned = source.returned.load(Ordering::SeqCst);
            let mask = source.children.load(Ordering::SeqCst);
            let fine = live.iter().filter(|&&key| child(key)).count();
            if (name == "from" && requests != 0)
                || (name != "settled" && (returned || published))
                || requests > 1
            {
                return Err(format!("invalid {name} control: requests={requests}, returned={returned}, published={published}").into());
            }
            let ready = match name {
                "from" => fine == 4 && mask == 15 && released == 0,
                "first" => requests == 1,
                _ => returned && published && live.contains(&PARENT) && fine == 0 && released == 4,
            };
            if ready && stable.get_or_insert_with(Instant::now).elapsed() >= SETTLE {
                println!(
                    "sample {name}: camera=[16,100,{z}] detail=16 distance=64 reduced=true aim=None sampled_children={mask:04b} live_children={fine} parent_requests={requests} returned={returned} published={published} removed_before_parent={early} total_removed={released} phase_ms={}",
                    phase.elapsed().as_millis()
                );
                shot(renderer, name)?;
                break;
            }
            if phase.elapsed() >= LIMIT {
                return Err(format!("timeout {name}: active={live:?} sampled={mask:04b} requests={requests} returned={returned} published={published} removed={released}").into());
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    Ok(())
}
