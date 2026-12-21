fn decorated_batch(
    worker: &mut GeneratorWorker,
    origin: (i32, i32),
    size: i32,
    shaper: Option<&dyn horizon_core::chunk_shape::ChunkShaper>,
    halo: Option<&Halo>,
    stop: &AtomicBool,
    mut emit: impl FnMut(&ProtoChunk),
) -> Result<Vec<Option<ProtoChunk>>, GeneratorError> {
    // Each region starts afresh; flags from a previous speculative structure
    // placement must not suppress blocks in this region.
    worker.forget_structure_starts();
    let halo = halo.filter(|_| shaper.is_none() && size == BATCH);
    // Dense square with a two-chunk margin. A slot is temporarily empty
    // while the worker borrows the corresponding chunk for a feature.
    let side = (size + 4) as usize;
    let index = |x: i32, z: i32| (x - origin.0 + 2) as usize + (z - origin.1 + 2) as usize * side;
    let mut chunks: Vec<Option<ProtoChunk>> = (0..side * side).map(|_| None).collect();
    let mut remaining = vec![0u8; side * side];
    for x in origin.0..origin.0 + size {
        for z in origin.1..origin.1 + size {
            remaining[index(x, z)] = 9;
        }
    }
    // Keep the original order for custom shapers and individual targets.
    if halo.is_none() {
        for dx in -2..size + 2 {
            for dz in -2..size + 2 {
                if stop.load(Ordering::Relaxed) {
                    return Ok(Vec::new());
                }
                let (x, z) = (origin.0 + dx, origin.1 + dz);
                let mut chunk = worker.generate_proto(ChunkPos::new(x, z))?;
                if let Some(shaper) = shaper {
                    chunk.shape(shaper);
                }
                chunks[index(x, z)] = Some(chunk);
            }
        }
    }
    let center = (origin.0 + size / 2, origin.1 + size / 2);
    for (x, z) in vanilla_order(center, size / 2)
        .into_iter()
        .filter(|&(x, z)| {
            x >= origin.0 - 1 && x <= origin.0 + size && z >= origin.1 - 1 && z <= origin.1 + size
        })
    {
        if stop.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        // A feature sees precisely its 3x3 neighbourhood. Generate the
        // terrain when that neighbourhood first needs it, keeping the
        // feature order and all nine writes to every target unchanged.
        // This lets the centre appear before all 144 protos are ready.
        let base = index(x - 1, z - 1);
        let slots: [usize; 9] = std::array::from_fn(|i| base + i % 3 + (i / 3) * side);
        if let Some(halo) = halo {
            for (i, slot) in slots.iter().copied().enumerate() {
                if chunks[slot].is_none() {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(Vec::new());
                    }
                    let key = (x + i as i32 % 3 - 1, z + i as i32 / 3 - 1);
                    chunks[slot] = Some(halo.terrain(worker, key)?);
                }
            }
        }
        let mut region = slots.map(|slot| chunks[slot].take().expect("generated neighborhood"));
        worker.decorate(&mut region)?;
        for (slot, chunk) in slots.into_iter().zip(region) {
            chunks[slot] = Some(chunk);
        }
        // Emit in the same x-major order as the eager batch.
        for i in [0, 3, 6, 1, 4, 7, 2, 5, 8] {
            let slot = slots[i];
            if remaining[slot] != 0 {
                remaining[slot] -= 1;
                if remaining[slot] == 0 {
                    let chunk = chunks[slot].as_mut().expect("generated target");
                    if let Some(shaper) = shaper {
                        chunk.shape(shaper);
                    }
                    emit(chunk);
                }
            }
        }
    }
    assert!(
        remaining.iter().all(|&left| left == 0),
        "incomplete far decoration halo"
    );
    Ok(chunks)
}

