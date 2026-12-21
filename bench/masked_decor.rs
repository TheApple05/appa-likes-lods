fn decorated_batch(
    worker: &mut GeneratorWorker,
    origin: (i32, i32),
    size: i32,
    shaper: Option<&dyn horizon_core::chunk_shape::ChunkShaper>,
    halo: Option<&Halo>,
    stop: &AtomicBool,
    mut emit: impl FnMut(&ProtoChunk),
) -> Result<FxHashMap<(i32, i32), ProtoChunk>, GeneratorError> {
    // Each region starts afresh; flags from a previous speculative structure
    // placement must not suppress blocks in this region.
    worker.forget_structure_starts();
    let halo = halo.filter(|_| shaper.is_none() && size == BATCH);
    let mut chunks = FxHashMap::default();
    chunks.reserve(((size + 4) * (size + 4)) as usize);
    let mut populated = [0u16; BATCH as usize + 4];
    // Preserve the original order for shapers and individual requests.
    if halo.is_none() {
        for dx in -2..size + 2 {
            for dz in -2..size + 2 {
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
    let mut remaining: FxHashMap<_, u8> = (0..size)
        .flat_map(|x| (0..size).map(move |z| ((origin.0 + x, origin.1 + z), 9)))
        .collect();
    let center = (origin.0 + size / 2, origin.1 + size / 2);
    for (x, z) in vanilla_order(center, size / 2)
        .into_iter()
        .filter(|&(x, z)| {
            x >= origin.0 - 1 && x <= origin.0 + size && z >= origin.1 - 1 && z <= origin.1 + size
        })
    {
        if stop.load(Ordering::Relaxed) {
            return Ok(FxHashMap::default());
        }
        // A feature sees precisely its 3x3 neighbourhood. Generate the
        // terrain when that neighbourhood first needs it, keeping the
        // feature order and all nine writes to every target unchanged.
        // This lets the centre appear before all 144 protos are ready.
        if let Some(halo) = halo {
            let rows = 0b111u16 << (z + 1 - origin.1);
            for cx in x - 1..=x + 1 {
                let have = &mut populated[(cx + 2 - origin.0) as usize];
                let mut missing = rows & !*have;
                while missing != 0 {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(FxHashMap::default());
                    }
                    let key = (cx, origin.1 - 2 + missing.trailing_zeros() as i32);
                    chunks.insert(key, halo.terrain(worker, key)?);
                    missing &= missing - 1;
                }
                *have |= rows;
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
                        let chunk = chunks.get_mut(&key).expect("generated target");
                        if let Some(shaper) = shaper {
                            chunk.shape(shaper);
                        }
                        emit(chunk);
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

