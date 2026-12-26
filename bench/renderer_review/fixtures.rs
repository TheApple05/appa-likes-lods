fn fixtures(
    root: &std::path::Path,
    assets: std::sync::Arc<horizon_client_render::assets::Assets>,
    render: std::sync::Arc<horizon_client_render::assets::RenderAssets>,
    mode: &str,
) -> Vec<(
    horizon_client_render::lod::TileKey,
    horizon_client_render::mesher::SectionMesh,
)> {
    use horizon_client_render::{
        biome::Biomes,
        blocks::BlockFacts,
        graphics::LeafCullingMode,
        light::LightTables,
        lod::{Column, Lod, Span, Surface, TileKey},
        mesher::MeshTables,
        models,
        streaming::{LodDetail, LodSampler, LodSource, WorkerContext},
    };
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    struct Source(Arc<[Column; 256]>);
    struct Samples {
        columns: Arc<[Column; 256]>,
        details: Vec<LodDetail>,
    }
    impl LodSource for Source {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            Box::new(Samples {
                columns: self.0.clone(),
                details: Vec::new(),
            })
        }
    }
    impl LodSampler for Samples {
        fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
            self.column(x, z).surface
        }
        fn column(&mut self, x: i32, z: i32) -> Column {
            if (0..16).contains(&x) && (0..16).contains(&z) {
                self.columns[(z * 16 + x) as usize].clone()
            } else {
                Column::default()
            }
        }
        fn request_detail(&mut self, chunks: &[(i32, i32)], _center: [i32; 2]) {
            let empty = Arc::new(std::array::from_fn(|_| Column::default()));
            for &key in chunks {
                self.details.push((
                    key,
                    if key == (0, 0) {
                        self.columns.clone()
                    } else {
                        empty.clone()
                    },
                ));
            }
        }
        fn drain_details(&mut self) -> Vec<LodDetail> {
            std::mem::take(&mut self.details)
        }
    }
    // The inherent method wins on branches with configurable leaf faces.
    #[allow(dead_code)]
    trait LeafFallback {
        fn set_leaf_faces(&self, _cutouts: bool, _mode: LeafCullingMode) {}
    }
    impl LeafFallback for Lod {}
    #[allow(dead_code)]
    trait TintFallback {
        fn set_biome_blend(&self, _radius: i32) {}
    }
    impl TintFallback for Lod {}
    assert!(matches!(mode, "water" | "leaves" | "leaves-opaque" | "leaves-hidden" | "tint" | "tint-off"));
    let registry = assets.registry;
    let facts = BlockFacts::load(root, registry).unwrap();
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.to_path_buf(),
        ))
        .unwrap(),
    );
    let biome = biomes.id("minecraft:plains");
    let tables = Arc::new(
        MeshTables::new(
            &assets,
            &render,
            &facts,
            models::load_visibility(root, registry).unwrap(),
            None,
        )
        .unwrap(),
    );
    let light = Arc::new(LightTables::load(root, registry, &facts).unwrap());
    let block = |name: &str| registry.default_state(name).unwrap();
    let water = block("minecraft:water");
    let levels = [0, 2, 4, 7].map(|level| {
        let mut state = registry.state(water).unwrap().clone();
        state
            .properties
            .insert("level".into(), level.to_string().into());
        registry.id(&state).unwrap()
    });
    let base = block("minecraft:sandstone");
    let ground = block(if mode == "water" {
        "minecraft:sand"
    } else {
        "minecraft:grass_block"
    });
    let oak = block("minecraft:oak_leaves");
    let birch = block("minecraft:birch_leaves");
    let trunk = block("minecraft:oak_log");
    let columns = Arc::new(std::array::from_fn(|i| {
        let (x, z) = ((i % 16) as i32, (i / 16) as i32);
        let biome = if mode.starts_with("tint") {
            biomes.id(if x < 8 { "minecraft:badlands" } else { "minecraft:jungle" })
        } else {
            biome
        };
        let mut c = Column::default();
        if !(1..15).contains(&x) || !(1..15).contains(&z) {
            return c;
        }
        let mut add = |min, max, state| {
            c.push(Span {
                min,
                max,
                state,
                biome,
                light: 240,
            })
        };
        add(60, 63, base);
        let wet = mode == "water" && (2..14).contains(&x) && (3..14).contains(&z);
        let floor = if wet && z >= 9 { 65 } else { 64 };
        add(63, floor, ground);
        let mut surface = Surface {
            height: i32::from(floor),
            state: ground,
            water: None,
            biome,
        };
        if wet {
            let falling = z >= 12 && (4..10).contains(&x);
            let top = if falling { 68 } else { floor + 1 };
            let state = if falling {
                water
            } else {
                levels[((x - 2) / 3) as usize]
            };
            add(floor, top, state);
            surface.water = Some((i32::from(top), state));
        } else if mode.starts_with("leaves") {
            for (cx, cz, y, leaf) in [(4, 5, 68, oak), (11, 7, 69, birch), (6, 12, 70, oak)] {
                let (dx, dz) = ((x - cx).abs(), (z - cz).abs());
                if dx.max(dz) > 3 || dx + dz > 5 {
                    continue;
                }
                if dx + dz == 0 {
                    add(floor, y, trunk);
                }
                let top = if dx.max(dz) <= 1 { y + 2 } else { y + 1 };
                add(y, top, leaf);
                surface.height = i32::from(top);
                surface.state = leaf;
                break;
            }
        }
        c.surface = Some(surface);
        c
    }));
    let context = Arc::new(WorkerContext {
        assets,
        render,
        tables,
        biomes,
        light,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let mut lod = Lod::new(Arc::new(Source(columns)), context);
    let culling = if mode == "leaves-hidden" {
        LeafCullingMode::Hidden
    } else {
        LeafCullingMode::Off
    };
    lod.set_leaf_faces(mode != "leaves-opaque", culling);
    if mode.starts_with("tint") {
        lod.set_biome_blend(if mode == "tint-off" { 0 } else { 3 });
    }
    let wanted = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let start = Instant::now();
    loop {
        for (key, mesh) in lod.update([8., 68., 8.], 1, 4, Some(Default::default()), None) {
            if key == wanted
                && !mesh.solid.is_empty()
                && (mode != "water" || !mesh.translucent.is_empty())
            {
                eprintln!(
                    "fixture {mode}: {} solid, {} translucent vertices",
                    mesh.solid.len(),
                    mesh.translucent.len()
                );
                return vec![(key, mesh)];
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "No L0 fixture mesh ({mode})"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
