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
        let key = |i: usize| (x + i as i32 % 3 - 1, z + i as i32 / 3 - 1);
        let mut neighbors: [_; 9] = std::array::from_fn(|i| chunks.remove(&key(i)));
        if let Some(halo) = halo {
            for (i, chunk) in neighbors.iter_mut().enumerate() {
                if chunk.is_none() {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(FxHashMap::default());
                    }
                    *chunk = Some(halo.terrain(worker, key(i))?);
                }
            }
        }
        let mut region = neighbors.map(|chunk| chunk.expect("generated neighborhood"));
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

