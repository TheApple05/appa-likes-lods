//! Far terrain sampling cost (`GeneratorWorker::lod_grid`): milliseconds per
//! far tile at each tile level, as the client's far terrain requests them
//! (16 x 16 columns), with checksums of what they hold.
//!
//! lod_grid_bench <client resource dir> [--seed S] [--tiles N] [--levels 0,2,4,6] [--dump PATH]
//!     [--approximate] [--profile] [--dimension minecraft:the_end]
//!
//! `--approximate` samples as Reduced far detail does.
use horizon_world::worldgen::generator::{GeneratorData, OverworldGenerator};
use std::{path::PathBuf, time::Instant};

type Error = Box<dyn std::error::Error + Send + Sync>;

fn main() -> Result<(), Error> {
    let mut args = std::env::args().skip(1);
    let resources = PathBuf::from(args.next().ok_or("usage: lod_grid_bench <resources>")?);
    let (mut seed, mut tiles) = (0i64, 25);
    let mut levels = vec![0u8, 2, 4, 6];
    let mut dump: Option<std::fs::File> = None;
    let mut approximate = false;
    let mut profile = false;
    let mut dimension = String::from("minecraft:overworld");
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => seed = args.next().ok_or("--seed S")?.parse()?,
            "--approximate" => approximate = true,
            "--profile" => profile = true,
            "--dimension" => dimension = args.next().ok_or("--dimension ID")?,
            "--tiles" => tiles = args.next().ok_or("--tiles N")?.parse()?,
            "--dump" => dump = Some(std::fs::File::create(args.next().ok_or("--dump PATH")?)?),
            "--levels" => {
                levels = args
                    .next()
                    .ok_or("--levels 0,2,4")?
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<_, _>>()?
            }
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    if tiles <= 0 || levels.iter().any(|&level| level > 22) {
        return Err("expected positive --tiles and levels in 0..=22".into());
    }
    let registry = Box::leak(Box::new(horizon_world::level::data::load_registry(
        &resources,
    )?));
    let start = Instant::now();
    let data = GeneratorData::load(&resources.join("worldgen"), registry)?;
    let generator = OverworldGenerator::for_dimension(data, seed, "minecraft:normal", &dimension)?;
    let mut worker = generator.worker();
    println!(
        "seed {seed}, generator ready in {:.1}s",
        start.elapsed().as_secs_f64()
    );
    // Warm the worker's caches once.
    worker.lod_grid(0, 0, 16, 16, approximate)?;
    for level in levels {
        worker.profile_lod(profile);
        let size = 16i32 << level;
        let width = size / 16;
        let mut samples = Vec::new();
        let mut spans = 0;
        // How many spans each column holds, which is what the client's
        // `Spans` inline capacity has to cover: a mean alone hides whether
        // most columns fit inline or nearly all of them spill to the heap.
        let mut histogram = [0usize; 33];
        // Everything the tiles hold: an exact speedup keeps it.
        let mut hash = std::hash::DefaultHasher::new();
        // The terrain's shape alone (surface and water heights): an
        // approximation of materials or biomes keeps this one.
        let mut heights = std::hash::DefaultHasher::new();
        for i in 0..tiles {
            // Tiles around the origin, as a view would request them.
            let (tx, tz) = (i % 5 - 2, i / 5 - 2);
            let center = |t: i32| t.checked_mul(size).and_then(|v| v.checked_add(width / 2));
            let x = center(tx).ok_or("tile x outside i32 range")?;
            let z = center(tz).ok_or("tile z outside i32 range")?;
            // Only time generation. Formatting the output oracle or dumping it
            // can take longer than sampling the terrain on a warm worker.
            let start = Instant::now();
            let grid = worker.lod_grid(x, z, width, 16, approximate)?;
            samples.push(start.elapsed().as_secs_f64() * 1000.);
            spans += grid.iter().map(|(_, s)| s.len()).sum::<usize>();
            for (_, column) in &grid {
                histogram[column.len().min(histogram.len() - 1)] += 1;
            }
            std::hash::Hash::hash(&format!("{grid:?}"), &mut hash);
            for (surface, _) in &grid {
                let shape = surface.as_ref().map(|s| (s.height, s.water.map(|w| w.0)));
                std::hash::Hash::hash(&shape, &mut heights);
                if let Some(file) = &mut dump {
                    use std::io::Write;
                    let s = surface.as_ref();
                    writeln!(
                        file,
                        "{level} {:?} {:?} {:?}",
                        s.map(|s| s.height),
                        s.map(|s| s.state.0),
                        s.map(|s| s.biome.0)
                    )?;
                }
            }
        }
        samples.sort_unstable_by(f64::total_cmp);
        let ms = samples.iter().sum::<f64>() / samples.len() as f64;
        let percentile = |p: usize| samples[(samples.len() - 1) * p / 100];
        println!(
            "level {level} ({size} blocks, stride {width}): {ms:.4} ms/tile, {:.1} spans/column, output {:016x}, heights {:016x}, p50 {:.4} ms, p95 {:.4} ms",
            spans as f64 / (tiles * 256) as f64,
            std::hash::Hasher::finish(&hash),
            std::hash::Hasher::finish(&heights),
            percentile(50),
            percentile(95)
        );
        let columns: usize = histogram.iter().sum();
        let mut cumulative = 0;
        let mut line = String::new();
        for (count, &n) in histogram.iter().enumerate() {
            if n == 0 {
                continue;
            }
            cumulative += n;
            let last = count == histogram.len() - 1;
            line += &format!(
                "  {count}{}: {:.1}% (<={:.1}%)",
                if last { "+" } else { "" },
                100. * n as f64 / columns as f64,
                100. * cumulative as f64 / columns as f64
            );
        }
        println!("  spans per column:{line}");
        if let Some(t) = worker.profile_lod(false) {
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1000. / f64::from(tiles);
            println!(
                "  stage ms/tile: density {:.3}, steep {:.3} ({} probes), scan {:.3}, biomes {:.3}, material {:.3}",
                ms(t.density),
                ms(t.steep),
                t.steep_columns,
                ms(t.columns.saturating_sub(t.steep)),
                ms(t.biomes),
                ms(t.material),
            );
        }
    }
    Ok(())
}
