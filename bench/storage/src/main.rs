//! Replay compressed summary bodies at fixed keys. No game or test world writes.
//! Pass a summary directory, or "-" for synthetic payload sizes.
use horizon_chunk_store::{
    Key, RecordStore,
    sector::{SectorOptions, SectorStore},
    vfs::{RealVfs, SyncMode},
};
use std::{collections::BTreeSet, env, fs, io, path::Path, sync::Arc, time::Instant};

fn bodies(src: &str) -> io::Result<Vec<Vec<u8>>> {
    if src == "-" {
        // Contents are opaque and unchanged. Only lengths matter for these stores.
        return Ok((0..1024)
            .map(|i: u32| vec![i as u8; (160 + (i * 1664525 % 640)) as usize])
            .collect());
    }
    let mut result = Vec::new();
    let paths = fs::read_dir(src)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<BTreeSet<_>>>()?;
    for path in paths {
        if !path.extension().is_some_and(|ext| ext == "mca") {
            continue;
        }
        let bytes = fs::read(path)?;
        for slot in 0..1024 {
            let int = |i| u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
            let sector = int(4 * slot) >> 8;
            if sector == 0 {
                continue;
            }
            let off = sector * 4096;
            let size = int(off);
            if size < 1 || bytes[off + 4] != 2 || off + 4 + size > bytes.len() {
                return Err(io::Error::other("unexpected record"));
            }
            let stamp = 4096 + 4 * slot;
            let mut record = bytes[stamp..stamp + 4].to_vec();
            record.extend_from_slice(&bytes[off + 5..off + 4 + size]);
            result.push(record);
        }
    }
    if result.is_empty() {
        return Err(io::Error::other("no input records"));
    }
    Ok(result)
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    let input = bodies(&args[1])?;
    let root = Path::new(&args[2]);
    fs::create_dir(root)?;
    let count: usize = args[3].parse().unwrap();
    let batch: usize = args[4].parse().unwrap();
    let sync = if args.get(5).is_some_and(|s| s == "durable") {
        SyncMode::Full
    } else {
        SyncMode::None
    };
    for sparse in [false, true] {
        let keys: Vec<Key> = (0..count as i32)
            .map(|i| {
                if sparse {
                    Key::chunk(i, -13)
                } else {
                    Key::chunk(i % 256 - 128, i / 256 - 32)
                }
            })
            .collect();
        let regions = keys
            .iter()
            .map(|k| k.region())
            .collect::<BTreeSet<_>>()
            .len();
        let payload = |i: usize| input[(i * 563) % input.len()].as_slice();
        let total: usize = (0..count).map(|i| payload(i).len()).sum();
        let floor: usize = (0..count)
            .map(|i| (payload(i).len() + 1).div_ceil(4096) * 4096)
            .sum::<usize>()
            + regions * 8192;
        let label = if sparse { "sparse" } else { "dense" };
        println!(
            "fixture={label} input={} count={count} regions={regions} payload={total} mca_minimum={floor}",
            input.len()
        );
        for shift in [8, 10, 12] {
            let path = root.join(format!("{label}-{shift}"));
            let fs = Arc::new(RealVfs::new(sync));
            let open = || {
                SectorStore::open(
                    fs.clone(),
                    &path,
                    SectorOptions {
                        unit_shift: shift,
                        max_open_regions: 64,
                        ..Default::default()
                    },
                )
            };
            let timer = Instant::now();
            {
                let store = open()?;
                for (i, keys) in keys.chunks(batch).enumerate() {
                    let entries = keys
                        .iter()
                        .enumerate()
                        .map(|(j, &k)| (k, Some(payload(i * batch + j))))
                        .collect::<Vec<_>>();
                    store.write(&entries)?;
                    if (i + 1) * batch % 1024 == 0 {
                        store.sync()?;
                    }
                }
                store.sync()?;
            }
            let write = timer.elapsed();
            let written = fs.counters.snapshot().written_bytes;
            let timer = Instant::now();
            let store = open()?;
            let open_time = timer.elapsed();
            let size = store.stats()?.file_bytes;
            let mut reads = Vec::new();
            let mut order: Vec<usize> = (0..count).collect();
            let mut rng = 1234u32;
            for i in 0..count {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                order.swap(i, i + rng as usize % (count - i));
            }
            for i in order {
                let timer = Instant::now();
                let read = store.read(keys[i])?;
                reads.push(timer.elapsed());
                assert_eq!(read.as_deref(), Some(payload(i)));
            }
            reads.sort_unstable();
            let timer = Instant::now();
            for (i, &key) in keys.iter().enumerate().step_by(17) {
                store.write(&[(key, Some(payload(i + 1)))])?;
            }
            store.sync()?;
            let update = timer.elapsed();
            let after = store.stats()?.file_bytes;
            drop(store);
            let store = open()?;
            for (i, &key) in keys.iter().enumerate().step_by(17) {
                assert_eq!(store.read(key)?.as_deref(), Some(payload(i + 1)));
            }
            println!(
                "{label} unit={} batch={batch} bytes={size} updated={after} written={written} write_ms={:.2} open_ms={:.2} update_ms={:.2} read_p50_us={:.2} read_p99_us={:.2} verified={count}",
                1 << shift,
                write.as_secs_f64() * 1e3,
                open_time.as_secs_f64() * 1e3,
                update.as_secs_f64() * 1e3,
                reads[count / 2].as_secs_f64() * 1e6,
                reads[count * 99 / 100].as_secs_f64() * 1e6
            );
        }
    }
    Ok(())
}
