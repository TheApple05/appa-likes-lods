//! Saved chunks for far readers: far terrain's sampling threads and a
//! player's far ring (`lan::far`).
//!
//! A far read stays out of the gameplay region cache: the far view spans
//! more region files than the cache keeps open, and would push the ones the
//! game plays in out of it. It opened the region file for each chunk
//! instead, which reads the file's 8 KiB header for a record about as long
//! (#6386: tens of gigabytes read under a far view). The header is kept
//! here, one a region. A small pool of read-only handles serves repeated
//! requests without reopening the file for every chunk.
//!
//! A kept header is only good until the region is written: a write moves the
//! chunk and frees its old sectors, which the next chunk written can take
//! (`RegionFile::write`). So each region has a write stamp, in the cache the
//! writer goes through (`writing`), and a far read uses a kept header only
//! where the stamp says that nothing was written since it was read.
use super::*;
use horizon_world::region::{RegionHeader, RegionReader};
use std::time::{Duration, Instant};

/// How long a far read trusts a kept header that this process did not write
/// under: what another program saved shows in the far view this long after.
const HEADER_TTL: Duration = Duration::from_secs(10);
/// Maximum kept headers (8 KiB each), including recently absent regions.
const KEPT_HEADERS: usize = 256;
/// Each active read also owns one handle until its record is fetched,
/// before any inflation or decoding.
const IDLE_READERS: usize = 32;

/// A region file's header, `None` without the file, as of `checked` and read
/// while the region's write stamp was `written`.
struct FarRegion {
    checked: Instant,
    written: u64,
    header: Arc<std::sync::OnceLock<Option<Arc<RegionHeader>>>>,
}

#[derive(Default)]
pub(super) struct FarRegions {
    headers: Mutex<crate::fast_hash::FxHashMap<(i32, i32), FarRegion>>,
    idle: Mutex<std::collections::VecDeque<RegionReader>>,
}

/// The writer at work on a region, from `writing` until it is dropped.
pub(super) struct Writing<'a>(&'a RegionCache, (i32, i32));

/// Count a step of the writer on a region: once before it writes the region's
/// chunks and once when it is done with them, also when a write failed. The
/// stamp is odd while they are being written, and never comes back to a value
/// it had: a header read under one stamp is right for as long as the stamp
/// stays.
fn mark_written(cache: &RegionCache, region: (i32, i32)) {
    if let Ok(mut cache) = cache.lock() {
        *cache.written.entry(region).or_default() += 1;
    }
}
pub(super) fn writing(cache: &RegionCache, region: (i32, i32)) -> Writing<'_> {
    mark_written(cache, region);
    Writing(cache, region)
}
impl Drop for Writing<'_> {
    fn drop(&mut self) {
        mark_written(self.0, self.1);
    }
}

impl FarRegions {
    /// Drops all kept 8 KiB region headers and shrinks backing storage.
    pub(super) fn clear(&self) {
        if let Ok(mut regions) = self.headers.lock() {
            regions.clear();
            regions.shrink_to_fit();
        }
        if let Ok(mut idle) = self.idle.lock() {
            idle.clear();
        }
    }

    /// The chunk's record at the place the region's kept header gives it. The
    /// header is read from `path` where none is kept, or the kept one is
    /// older than `HEADER_TTL` or was read under another stamp than `written`.
    fn read(
        &self,
        chunk: ChunkPos,
        written: u64,
        path: impl FnOnce() -> PathBuf,
    ) -> Option<ChunkRecord> {
        let region = (chunk.x >> 5, chunk.z >> 5);
        let header = self.header(region, written, path)?;
        header.timestamp(chunk)?;
        let reader = {
            let mut idle = self.idle.lock().ok()?;
            idle.iter()
                .position(|reader| reader.matches(&header))
                .and_then(|i| idle.remove(i))
        };
        // Concurrent readers may work on the same region using independent
        // file positions. Do not hold the pool lock over disk access.
        let mut reader = reader.or_else(|| RegionReader::open(&header).ok())?;
        let result = reader.read_chunk(chunk).ok()?;
        let evicted = {
            // A concurrent clear or replacement retires the snapshot.
            // Never put its last open reader back after that point.
            let headers = self.headers.lock().ok()?;
            if !headers
                .get(&region)
                .and_then(|kept| kept.header.get())
                .and_then(Option::as_ref)
                .is_some_and(|current| reader.matches(current))
            {
                return result;
            }
            let mut idle = self.idle.lock().ok()?;
            idle.push_front(reader);
            if idle.len() > IDLE_READERS {
                idle.pop_back()
            } else {
                None
            }
        };
        drop(evicted);
        result
    }

    /// The region's kept header, read again as `read` says.
    fn header(
        &self,
        region: (i32, i32),
        written: u64,
        path: impl FnOnce() -> PathBuf,
    ) -> Option<Arc<RegionHeader>> {
        let slot = {
            let mut regions = self.headers.lock().unwrap();
            match regions.get(&region) {
                Some(kept) if kept.written == written && kept.checked.elapsed() < HEADER_TTL => {
                    kept.header.clone()
                }
                _ => {
                    if regions.len() >= KEPT_HEADERS {
                        regions.retain(|_, kept| kept.checked.elapsed() < HEADER_TTL);
                        if regions.len() >= KEPT_HEADERS
                            && !regions.contains_key(&region)
                            && let Some(&oldest) = regions
                                .iter()
                                .min_by_key(|(_, kept)| kept.checked)
                                .map(|(key, _)| key)
                        {
                            regions.remove(&oldest);
                        }
                    }
                    let header = Arc::new(std::sync::OnceLock::new());
                    let kept = FarRegion {
                        checked: Instant::now(),
                        written,
                        header: header.clone(),
                    };
                    regions.insert(region, kept);
                    header
                }
            }
        };
        // Opening an unrelated region on a slow disk must not serialize
        // the whole sampling pool. A new write stamp gets its own slot,
        // so an old reader can never fill the replacement slot.
        slot.get_or_init(|| RegionHeader::read(path()).ok().map(Arc::new))
            .clone()
    }
}

impl SaveDir {
    /// A quadrant of one header, read under a single write stamp. Zero
    /// means unknown, including pending changes and undated records.
    pub(super) fn far_footprint(&self, x: i32, z: i32) -> Option<[u32; 256]> {
        if self.backend.is_some() || (x | z) & 15 != 0 {
            return None;
        }
        let region = (x >> 5, z >> 5);
        let stamp = || {
            let cache = self.regions.lock().ok()?;
            Some(cache.written.get(&region).copied().unwrap_or(0))
        };
        let before = stamp()?;
        if before & 1 == 1 {
            return None;
        }
        let header = self.far_regions.header(region, before, || {
            self.region_path("region", region.0, region.1)
        })?;
        let mut revisions = std::array::from_fn(|i| {
            header
                .timestamp(ChunkPos::new(x + i as i32 % 16, z + i as i32 / 16))
                .unwrap_or(0)
        });
        {
            let pending = self.pending.lock().ok()?;
            if !pending.is_empty() {
                for (i, revision) in revisions.iter_mut().enumerate() {
                    if pending.contains_key(&(Folder::Region, x + i as i32 % 16, z + i as i32 / 16))
                    {
                        *revision = 0;
                    }
                }
            }
        }
        (stamp()? == before).then_some(revisions)
    }

    /// One bit per saved chunk under a region-aligned far tile. A coarse
    /// tile can cover 256 absent chunks. Check the header and write stamps
    /// once for the tile instead of taking the save locks for every cell.
    /// On a racing write, or for a custom backend, use the normal readers.
    pub(super) fn far_presence(&self, x: i32, z: i32, side: i32) -> Option<[u16; 16]> {
        if self.backend.is_some()
            || !(1..=16).contains(&side)
            || (x & 31) + side > 32
            || (z & 31) + side > 32
        {
            return None;
        }
        let region = (x >> 5, z >> 5);
        let stamp = || {
            let cache = self.regions.lock().ok()?;
            Some(cache.written.get(&region).copied().unwrap_or(0))
        };
        let before = stamp()?;
        if before & 1 == 1 {
            return None;
        }
        let header = self.far_regions.header(region, before, || {
            self.region_path("region", region.0, region.1)
        });
        let mut rows = [0; 16];
        if let Some(header) = header {
            for dz in 0..side {
                for dx in 0..side {
                    if header.timestamp(ChunkPos::new(x + dx, z + dz)).is_some() {
                        rows[dz as usize] |= 1 << dx;
                    }
                }
            }
        }
        // A pending change is visible even if the file has no header yet.
        // A delete still needs the normal reader to prefer the pending value.
        {
            let pending = self.pending.lock().ok()?;
            if !pending.is_empty() {
                for dz in 0..side {
                    for dx in 0..side {
                        if pending.contains_key(&(Folder::Region, x + dx, z + dz)) {
                            rows[dz as usize] |= 1 << dx;
                        }
                    }
                }
            }
        }
        (stamp()? == before).then_some(rows)
    }

    /// The saved chunk `x z` for a far reader, brought to the current
    /// version: its queued write, else its record in the region file. `None`
    /// for a chunk not saved, without opening a file where there is none.
    pub(super) fn far_record(&self, x: i32, z: i32) -> Option<NamedTag> {
        let pending = self
            .pending
            .lock()
            .ok()?
            .get(&(Folder::Region, x, z))
            .map(|(_, record)| record.clone());
        if let Some(record) = pending {
            return record.tag().map(|tag| (*tag).clone());
        }
        let mut root = self.far_region_record(x, z)?;
        self.upgrade_record(Folder::Region, &mut root).ok()?;
        Some(root)
    }

    /// When chunk `x z`'s region record was written, as a far read finds it;
    /// None while its region is being written, or for a chunk not saved.
    pub(super) fn far_timestamp(&self, x: i32, z: i32) -> Option<u32> {
        let region = (x >> 5, z >> 5);
        let stamp = || {
            let cache = self.regions.lock().ok()?;
            Some(cache.written.get(&region).copied().unwrap_or(0))
        };
        let before = stamp()?;
        if before & 1 == 1 {
            return None;
        }
        let path = || self.region_path("region", region.0, region.1);
        let timestamp = self
            .far_regions
            .header(region, before, path)?
            .timestamp(ChunkPos::new(x, z));
        (stamp()? == before).then_some(timestamp).flatten()
    }

    fn far_region_record(&self, x: i32, z: i32) -> Option<NamedTag> {
        if let Some(backend) = &self.backend {
            return backend.read_tag("region", x, z).ok()?;
        }
        let region = (x >> 5, z >> 5);
        let stamp = || {
            let cache = self.regions.lock().ok()?;
            Some(cache.written.get(&region).copied().unwrap_or(0))
        };
        let before = stamp()?;
        if before & 1 == 0 {
            let path = || self.region_path("region", region.0, region.1);
            let record = self.far_regions.read(ChunkPos::new(x, z), before, path);
            // The same stamp after the read: no write began since the header
            // was read, so the chunk was where the header says all along.
            if stamp()? == before {
                return record?.nbt(Limits::default()).ok();
            }
        }
        // The region is being written, or was a moment ago. The writer's own
        // open file is in the gameplay cache, and exact under its lock.
        read_region_record(&self.root, &self.regions, None, "region", x, z).ok()?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_dir(name: &str) -> (PathBuf, SaveDir) {
        let dir = std::env::temp_dir().join(format!("horizon-far-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        (dir.clone(), SaveDir::new(dir, LevelShape::OVERWORLD))
    }
    /// A current record that says which chunk it is and which of its saves.
    fn record((x, z): (i32, i32), version: i32) -> Record {
        Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
                ("xPos", Tag::Int(x)),
                ("zPos", Tag::Int(z)),
                ("version", Tag::Int(version)),
            ]),
        }))
    }
    fn write(save: &SaveDir, records: &[((i32, i32), &Record)]) {
        write_region_records(&save.root, &save.regions, "region", None, records).unwrap();
    }
    /// What a far read finds for the chunk: `(xPos, zPos, version)`.
    fn far(save: &SaveDir, (x, z): (i32, i32)) -> Option<(i64, i64, i64)> {
        let root = save.far_record(x, z)?;
        let field = |name| number(root.tag.get(name)).unwrap();
        Some((field("xPos"), field("zPos"), field("version")))
    }

    #[test]
    fn presence_tracks_negative_regions_writes_and_deletes() {
        let (dir, save) = save_dir("presence");
        let read = || save.far_presence(-16, -32, 16);
        assert_eq!(read(), Some([0; 16]));
        let (a, b) = ((-16, -32), (-1, -17));
        write(&save, &[(a, &record(a, 1)), (b, &record(b, 2))]);
        let mut expected = [0; 16];
        expected[0] = 1;
        expected[15] = 1 << 15;
        assert_eq!(read(), Some(expected));
        assert!(save.far_presence(-15, -32, 16).is_none());
        {
            let _writing = writing(&save.regions, (-1, -1));
            assert!(read().is_none());
        }
        write(&save, &[(b, &Record::Delete)]);
        expected[15] = 0;
        assert_eq!(read(), Some(expected));
        drop(save);
        let _ = fs::remove_dir_all(dir);
    }

    /// The writer puts a chunk in the first free sectors and then frees its
    /// old ones: the header kept from before names a place that now holds
    /// another chunk.
    #[test]
    fn a_far_read_finds_a_chunk_where_the_writer_moved_it() {
        let (dir, save) = save_dir("moved");
        let (a, b, c) = ((3, 5), (4, 5), (5, 5));
        assert_eq!(far(&save, a), None);
        // The region's first chunk: the sector after the header.
        write(&save, &[(a, &record(a, 1))]);
        assert_eq!(far(&save, a), Some((3, 5, 1)), "saved since the last read");
        assert_eq!(far(&save, b), None);
        // `a` moves to the next free sector, and `b` takes the one it left.
        write(&save, &[(a, &record(a, 2)), (b, &record(b, 1))]);
        assert_eq!(far(&save, a), Some((3, 5, 2)));
        assert_eq!(far(&save, b), Some((4, 5, 1)));
        // `a` is gone, and `c` takes its sector.
        write(&save, &[(a, &Record::Delete), (c, &record(c, 1))]);
        assert_eq!(far(&save, a), None);
        assert_eq!(far(&save, c), Some((5, 5, 1)));
        assert_eq!(far(&save, b), Some((4, 5, 1)));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A record the NBT writer refuses (nested past its depth bound) is
    /// reported, and the valid chunks of its batch are still written.
    #[test]
    fn a_record_that_cannot_be_encoded_does_not_drop_its_batch() {
        let (dir, save) = save_dir("unencodable");
        let (good, bad, other) = ((3, 5), (4, 5), (5, 5));
        let mut deep = Tag::compound([("bottom", Tag::Int(1))]);
        for _ in 0..Limits::saved().max_depth {
            deep = Tag::compound([("nested", deep)]);
        }
        let bad_record = Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
                ("xPos", Tag::Int(bad.0)),
                ("zPos", Tag::Int(bad.1)),
                ("version", Tag::Int(1)),
                ("block_entities", Tag::List(vec![deep])),
            ]),
        }));
        let batch = [
            (good, &record(good, 1)),
            (bad, &bad_record),
            (other, &record(other, 1)),
        ];
        let result = write_region_records(&save.root, &save.regions, "region", None, &batch);
        let message = result.unwrap_err().to_string();
        assert!(message.contains("4,5"), "{message}");
        assert_eq!(far(&save, good), Some((3, 5, 1)));
        assert_eq!(far(&save, other), Some((5, 5, 1)));
        assert_eq!(far(&save, bad), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// #6386: each far read opened the region file, and so read its 8 KiB
    /// header again, for a record that is about as long.
    #[cfg(target_os = "linux")]
    #[test]
    fn far_reads_of_a_region_read_its_header_once() {
        // The bytes this thread asked the system for (`man 5 proc_pid_io`).
        let read_so_far = || -> Option<u64> {
            let io = fs::read_to_string("/proc/thread-self/io").ok()?;
            let line = io.lines().find_map(|line| line.strip_prefix("rchar:"))?;
            line.trim().parse().ok()
        };
        if read_so_far().is_none() {
            return;
        }
        let (dir, save) = save_dir("bytes");
        let chunks: Vec<(i32, i32)> = (0..64).map(|i| (-32 + i % 8, 64 + i / 8)).collect();
        let records: Vec<Record> = chunks.iter().map(|&at| record(at, 1)).collect();
        let batch: Vec<_> = chunks.iter().copied().zip(&records).collect();
        write(&save, &batch);
        let file = fs::metadata(save.region_path("region", -1, 2))
            .unwrap()
            .len();
        assert!(
            file >= 8192 + 64 * 4096,
            "a sector a chunk after the header"
        );

        let before = read_so_far().unwrap();
        for &(x, z) in &chunks {
            assert_eq!(far(&save, (x, z)), Some((x.into(), z.into(), 1)));
        }
        let read = read_so_far().unwrap() - before;
        // The header and 64 records of under a sector each. A header a chunk
        // is 64 * 8 KiB before the first record: twice the file.
        assert!(
            read <= file,
            "64 far reads took {read} bytes from a region file of {file}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Two chunks that the writer keeps moving into each other's old sectors,
    /// read meanwhile: a far read may find either save of a chunk, never the
    /// other chunk.
    #[test]
    fn far_reads_meet_no_other_chunk_while_the_writer_moves_them() {
        let (dir, save) = save_dir("moving");
        let save = Arc::new(save);
        let (a, b) = ((-7, 40), (-6, 40));
        write(&save, &[(a, &record(a, 0)), (b, &record(b, 0))]);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let (save, done) = (save.clone(), done.clone());
                std::thread::spawn(move || {
                    let mut reads = 0u32;
                    while !done.load(Ordering::Relaxed) {
                        for at in [a, b] {
                            let (x, z, _) = far(&save, at).expect("a saved chunk");
                            assert_eq!((x, z), (at.0.into(), at.1.into()));
                            reads += 1;
                        }
                    }
                    reads
                })
            })
            .collect();
        for version in 1..=200 {
            write(&save, &[(a, &record(a, version)), (b, &record(b, version))]);
        }
        done.store(true, Ordering::Relaxed);
        for reader in readers {
            assert!(reader.join().expect("a far read met another chunk") > 0);
        }
        assert_eq!(far(&save, a), Some((-7, 40, 200)));
        assert_eq!(far(&save, b), Some((-6, 40, 200)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn far_readers_follow_replaced_regions_and_are_released_on_clear() {
        let (dir, save) = save_dir("replace-reader");
        let at = (6, -20);
        let path = save.region_path("region", 0, -1);
        write(&save, &[(at, &record(at, 17))]);
        assert_eq!(far(&save, at), Some((6, -20, 17)));
        let (other, replacement) = save_dir("new-reader");
        write(&replacement, &[(at, &record(at, 29))]);
        let new_path = replacement.region_path("region", 0, -1);
        drop(replacement);
        // Simulate a replaced file without relying on timestamp resolution.
        // Use an isolated reader because a live gameplay writer owns its file.
        let read = FarRegions::default();
        let pos = ChunkPos::new(at.0, at.1);
        let version = |stamp, path: &Path| {
            let record = read.read(pos, stamp, || path.to_owned()).unwrap();
            let tag = record.nbt(Limits::default()).unwrap();
            number(tag.tag.get("version"))
        };
        assert_eq!(version(0, &path), Some(17));
        drop(save);
        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::rename(&new_path, &path).unwrap();
        assert_eq!(version(2, &path), Some(29));
        read.clear();
        assert!(read.idle.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&other);
    }

    #[test]
    fn header_io_is_independent_and_each_write_stamp_gets_a_fresh_slot() {
        let regions = FarRegions::default();
        let path = || {
            assert!(regions.headers.try_lock().is_ok());
            PathBuf::new()
        };
        assert!(regions.header((0, 0), 0, path).is_none());
        assert!(
            regions
                .header((0, 0), 0, || panic!("reopened missing header"))
                .is_none()
        );
        let mut refreshed = false;
        assert!(
            regions
                .header((0, 0), 2, || {
                    refreshed = true;
                    path()
                })
                .is_none()
        );
        assert!(refreshed);
        for i in 1..=(KEPT_HEADERS * 2) {
            assert!(regions.header((-(i as i32), 17), 0, path).is_none());
        }
        assert!(regions.headers.lock().unwrap().len() <= KEPT_HEADERS);
    }

    #[test]
    fn clear_empties_and_shrinks_kept_headers() {
        let regions = FarRegions::default();
        {
            let mut guard = regions.headers.lock().unwrap();
            for i in 0..64 {
                guard.insert(
                    (i, 0),
                    FarRegion {
                        checked: Instant::now(),
                        written: 0,
                        header: Default::default(),
                    },
                );
            }
            assert!(guard.capacity() >= 64);
        }
        regions.clear();
        let guard = regions.headers.lock().unwrap();
        assert!(guard.is_empty());
        assert_eq!(guard.capacity(), 0);
    }
}
