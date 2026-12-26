//! Derived detail and saved summaries use separate folders, with the same
//! append-only layout. A record takes its actual encoded length, even in a
//! sparsely explored region. A torn tail is discarded on the next open.
//! Source chunks and multiplayer observations never use this store.
use super::{Column, budget::Budget, record};
use crate::fast_hash::{FxBuild, FxHashMap};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    hash::{BuildHasher, Hash},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

const MAGIC: &[u8; 4] = b"HLOD";
const FORMAT: u32 = 4;
const HEADER: u64 = 16;

fn supported(header: &[u8]) -> bool {
    header.get(..4) == Some(MAGIC.as_slice())
        && header
            .get(4..8)
            .and_then(|v| v.try_into().ok())
            .map(u32::from_le_bytes)
            .is_some_and(|v| (1..=FORMAT).contains(&v))
}

/// Only known disposable formats may be removed under space pressure.
pub(super) fn known_region(file: &mut File) -> bool {
    let mut header = [0; 8];
    file.read_exact(&mut header).is_ok() && supported(&header)
}
/// Chunk x, z, source revision and compressed length, all little endian.
const RECORD: u64 = 16;
const SHARDS: usize = 16;
const PER_SHARD: usize = 4;
// A scan keeps the ordinary four handles. Repeated Windows reopens can
// instead keep up to four more regions locked, trading closed indexes for
// open ones. Leave descriptor budgets on other platforms unchanged.
const HOT_PER_SHARD: usize = if cfg!(windows) { 8 } else { PER_SHARD };
/// A dense view can easily straddle more files than we want open. Retain
/// only the offset maps of recently closed files, with no locks or handles.
const CLOSED_PER_SHARD: usize = 12;
/// Avoid rewriting a whole file for a handful of changed chunks.
const COMPACT_SLOP: u64 = 64 << 10;
type Columns = Arc<[Column; 256]>;
type Pos = (i32, i32);

/// On a newly created store, reject impossible reads before they join a
/// queue behind a writer. This fixed 64 KiB bitset only gains bits. A
/// collision, eviction or failed append can cost a lookup, never a hit.
/// A pre-existing store always follows its ordinary checked read path.
pub(super) struct ColdIndex(Option<Box<[AtomicU64]>>);

impl ColdIndex {
    pub(super) fn new(empty: bool) -> Self {
        Self(empty.then(|| (0..8192).map(|_| AtomicU64::new(0)).collect()))
    }

    fn bit(&self, key: impl Hash) -> Option<(&AtomicU64, u64)> {
        let words = self.0.as_ref()?;
        let hash = FxBuild::default().hash_one(key);
        let index = hash as usize % words.len();
        Some((&words[index], 1 << (hash >> 58)))
    }

    pub(super) fn possible(&self, key: impl Hash) -> bool {
        self.bit(key)
            .is_none_or(|(word, mask)| word.load(Ordering::Acquire) & mask != 0)
    }

    pub(super) fn mark(&self, key: impl Hash) {
        if let Some((word, mask)) = self.bit(key) {
            word.fetch_or(mask, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Entry {
    offset: u64,
    len: u32,
    revision: u32,
}

struct Region {
    file: File,
    read_only: bool,
    index: FxHashMap<Pos, Entry>,
    live: u64,
}

struct Closed {
    index: FxHashMap<Pos, Entry>,
    live: u64,
    len: u64,
    modified: std::time::SystemTime,
}

#[derive(Default)]
struct Shard {
    open: VecDeque<(Pos, Option<Region>)>,
    closed: VecDeque<(Pos, Closed)>,
}

impl Shard {
    fn make_room(&mut self, returning: bool) {
        let limit = if returning { HOT_PER_SHARD } else { PER_SHARD };
        while self.open.len() >= limit {
            self.close_one();
        }
        // One more open region will be inserted by the caller.
        self.closed
            .truncate(CLOSED_PER_SHARD.min(PER_SHARD + CLOSED_PER_SHARD - self.open.len() - 1));
    }

    fn close_one(&mut self) {
        let Some((pos, Some(region))) = self.open.pop_back() else {
            return;
        };
        // A read-only scan may have ignored an incomplete tail. A later
        // writer must reopen and repair it before extending the file.
        if region.read_only {
            return;
        }
        let Ok(meta) = region.file.metadata() else {
            return;
        };
        let Ok(modified) = meta.modified() else {
            return;
        };
        self.closed.push_front((
            pos,
            Closed {
                index: region.index,
                live: region.live,
                len: meta.len(),
                modified,
            },
        ));
    }
}

struct Records {
    dir: PathBuf,
    key: u64,
    cold: ColdIndex,
    regions: [Mutex<Shard>; SHARDS],
    budget: OnceLock<Arc<Budget>>,
}

static OPEN: Mutex<Vec<Weak<Records>>> = Mutex::new(Vec::new());

pub(super) fn release_idle(budget: &Budget) {
    let Ok(open) = OPEN.try_lock() else { return };
    for store in open.iter().filter_map(Weak::upgrade) {
        if store
            .budget
            .get()
            .is_some_and(|b| std::ptr::eq(b.as_ref(), budget))
        {
            for shard in &store.regions {
                if let Ok(mut shard) = shard.try_lock() {
                    shard.open.clear();
                    shard.closed.clear();
                }
            }
        }
    }
}

impl Records {
    /// Concurrent samplers of the same dimension share one index and writer.
    fn open(dir: PathBuf, key: u64) -> Arc<Self> {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|weak| weak.strong_count() > 0);
        if let Some(records) = open
            .iter()
            .filter_map(Weak::upgrade)
            .find(|records| records.dir == dir && records.key == key)
        {
            return records;
        }
        let records = Arc::new(Self {
            cold: ColdIndex::new(matches!(dir.try_exists(), Ok(false))),
            dir,
            key,
            regions: std::array::from_fn(|_| Mutex::default()),
            budget: OnceLock::new(),
        });
        open.push(Arc::downgrade(&records));
        records
    }

    /// At most 64 handles on fresh scans, 128 on Windows revisits. Cache
    /// absent regions too, so a cold read takes one filesystem lookup per
    /// region without creating empty files.
    fn region<T>(
        &self,
        x: i32,
        z: i32,
        create: bool,
        f: impl FnOnce(&mut Region) -> io::Result<T>,
    ) -> Option<T> {
        let pos = (x >> 5, z >> 5);
        let slot = (pos.0 as usize)
            .wrapping_mul(7)
            .wrapping_add(pos.1 as usize)
            % SHARDS;
        let mut shard = self.regions[slot].lock().ok()?;
        let found = shard.open.iter().position(|(at, _)| *at == pos);
        let mut region = found.and_then(|index| shard.open.remove(index)?.1);
        if create && region.as_ref().is_some_and(|r| r.read_only) {
            // Recheck permissions under the file lock. No write or repair
            // is attempted through a read-only handle.
            region = None;
        }
        if region.is_none() && (found.is_none() || create) {
            let closed = shard
                .closed
                .iter()
                .position(|(at, _)| *at == pos)
                .and_then(|i| shard.closed.remove(i))
                .map(|(_, index)| index);
            shard.make_room(closed.is_some());
            region = Region::open(&self.path(pos), pos, self.key, create, closed).ok();
        }
        shard.open.push_front((pos, region));
        match f(shard.open.front_mut()?.1.as_mut()?) {
            Ok(result) => Some(result),
            Err(error) => {
                // A partial append must be recovered before any later write.
                shard.open.pop_front();
                log::debug!("Horizon: far cache region {pos:?}: {error}");
                None
            }
        }
    }

    fn path(&self, (rx, rz): Pos) -> PathBuf {
        self.dir.join(format!("r.{rx}.{rz}.hlod"))
    }

    fn read<T>(
        &self,
        x: i32,
        z: i32,
        revision: u32,
        decode: impl FnOnce(&[u8], &[u8]) -> Option<T>,
    ) -> Option<T> {
        if !self.cold.possible((x, z)) {
            return None;
        }
        let (entry, bytes) = self.region(x, z, false, |region| {
            let Some(entry) = region
                .index
                .get(&(x, z))
                .copied()
                .filter(|e| e.revision == revision)
            else {
                return Ok(None);
            };
            Ok(Some((entry, region.read(entry)?)))
        })??;
        // Never hold a region lock while inflating or parsing a record.
        let result = decode(&identity(x, z, revision), &bytes);
        if result.is_none() {
            self.region(x, z, false, |region| {
                // Do not forget a concurrent repair at a different offset.
                if region.index.get(&(x, z)) == Some(&entry) {
                    region.forget((x, z));
                }
                Ok(())
            });
        }
        result
    }

    fn put(&self, x: i32, z: i32, revision: u32, encode: impl FnOnce(&[u8]) -> Option<Vec<u8>>) {
        let at = (x, z);
        let current = |r: &Region| r.index.get(&at).is_some_and(|e| e.revision == revision);
        if self.cold.possible(at) && self.region(x, z, false, |r| Ok(current(r))) == Some(true) {
            return;
        }
        let Some(bytes) = encode(&identity(x, z, revision)) else {
            return;
        };
        let _permit = match self.budget.get() {
            Some(budget) => {
                let Some(permit) = budget.reserve(HEADER + RECORD + bytes.len() as u64, false)
                else {
                    return;
                };
                Some(permit)
            }
            None => None,
        };
        self.region(x, z, true, |r| {
            // Publish under the same lock as the record. Once a bit is
            // observed the reader must still obtain this region's lock.
            self.cold.mark(at);
            if !current(r) {
                let size = r.append(at, revision, &bytes)?;
                if size > COMPACT_SLOP + 2 * r.live {
                    let path = self.path((x >> 5, z >> 5));
                    let _scratch = match self.budget.get() {
                        Some(budget) => {
                            let Some(permit) = budget.reserve(HEADER + r.live, true) else {
                                return Ok(());
                            };
                            Some(permit)
                        }
                        None => None,
                    };
                    r.compact(&path, self.key)?;
                }
            }
            Ok(())
        });
    }
}

impl Region {
    fn open(
        path: &Path,
        pos: Pos,
        key: u64,
        create: bool,
        closed: Option<Closed>,
    ) -> io::Result<Self> {
        if path.is_symlink() || path.parent().is_some_and(Path::is_symlink) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if create && let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let (mut file, read_only) = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(path)
        {
            Ok(file) => {
                file.try_lock()?;
                (file, false)
            }
            Err(e)
                if !create
                    && matches!(
                        e.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
                    ) =>
            {
                let file = File::open(path)?;
                file.try_lock_shared()?;
                (file, true)
            }
            Err(e) => return Err(e),
        };
        let mut header = [0; HEADER as usize];
        let meta = file.metadata()?;
        let read_only = read_only || meta.permissions().readonly();
        if read_only {
            if create {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        } else {
            // Only the exclusive writer may clean up an interrupted compaction.
            Self::discard_scratch(path);
        }
        let size = meta.len();
        if size != 0 {
            let len = size.min(HEADER) as usize;
            file.read_exact(&mut header[..len])?;
            if !supported(&header[..len]) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        if size < HEADER || header[4..8] != FORMAT.to_le_bytes() || header[8..] != key.to_le_bytes()
        {
            // An incompatible file is left untouched until there is data to write.
            if !create {
                return Err(io::ErrorKind::NotFound.into());
            }
            return Self::empty(file, key);
        }
        // Required even on a hit: the lock, header/key check above and
        // per-record identity + checksum verification on every read.
        if let Some(index) = closed
            && size == index.len
            && meta.modified().ok() == Some(index.modified)
        {
            return Ok(Self {
                file,
                read_only,
                index: index.index,
                live: index.live,
            });
        }
        let mut index = FxHashMap::default();
        let mut at = HEADER;
        let mut scan = BufReader::with_capacity(32 << 10, &mut file);
        let mut record = [0; RECORD as usize];
        while at + RECORD <= size {
            scan.read_exact(&mut record)?;
            let field = |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().unwrap());
            let len = field(12);
            let offset = at + RECORD;
            if !(4..=record::MAX_RECORD).contains(&(len as usize)) || offset + u64::from(len) > size
            {
                break;
            }
            let (x, z) = (field(0) as i32, field(4) as i32);
            if (x >> 5, z >> 5) == pos {
                index.insert(
                    (x, z),
                    Entry {
                        offset,
                        len,
                        revision: field(8),
                    },
                );
            }
            scan.seek_relative(i64::from(len))?;
            at = offset + u64::from(len);
        }
        if at != size && !read_only {
            file.set_len(at)?;
        }
        let live = index.values().map(|e| RECORD + u64::from(e.len)).sum();
        Ok(Self {
            file,
            read_only,
            index,
            live,
        })
    }

    fn empty(mut file: File, key: u64) -> io::Result<Self> {
        file.set_len(0)?;
        file.rewind()?;
        let mut header = Vec::with_capacity(HEADER as usize);
        header.extend_from_slice(MAGIC);
        header.extend_from_slice(&FORMAT.to_le_bytes());
        header.extend_from_slice(&key.to_le_bytes());
        file.write_all(&header)?;
        Ok(Self {
            file,
            read_only: false,
            index: FxHashMap::default(),
            live: 0,
        })
    }

    fn read(&mut self, entry: Entry) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; entry.len as usize];
        self.file.seek(SeekFrom::Start(entry.offset))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn forget(&mut self, at: Pos) {
        if let Some(e) = self.index.remove(&at) {
            self.live -= RECORD + u64::from(e.len);
        }
    }

    fn append(&mut self, at: Pos, revision: u32, bytes: &[u8]) -> io::Result<u64> {
        let len = bytes.len() as u32;
        let mut record = Vec::with_capacity(RECORD as usize + bytes.len());
        record.extend_from_slice(&identity(at.0, at.1, revision));
        record.extend_from_slice(&len.to_le_bytes());
        record.extend_from_slice(bytes);
        let end = self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(&record)?;
        self.forget(at);
        let offset = end + RECORD;
        self.index.insert(
            at,
            Entry {
                offset,
                len,
                revision,
            },
        );
        self.live += RECORD + u64::from(len);
        Ok(offset + u64::from(len))
    }

    fn discard_scratch(path: &Path) {
        let temp = path.with_extension("hlod.new");
        if !temp.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return;
        }
        let Ok(mut old) = OpenOptions::new().read(true).write(true).open(&temp) else {
            return;
        };
        let mut header = [0; 8];
        if old.try_lock().is_ok()
            && old.read_exact(&mut header).is_ok()
            && &header[..4] == MAGIC
            && header[4..] == FORMAT.to_le_bytes()
        {
            let _ = fs::remove_file(temp);
        }
    }

    /// Check the file on disk before the atomic replacement. Read in file
    /// order and reuse one scratch buffer. Never inflate on the shard lock.
    fn publish_compaction(&mut self, temp: &Path, path: &Path, key: u64) -> io::Result<()> {
        self.file.sync_all()?;
        if self.file.metadata()?.len() != HEADER + self.live {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.file.rewind()?;
        let mut scan = BufReader::with_capacity(32 << 10, &mut self.file);
        let mut header = [0; HEADER as usize];
        scan.read_exact(&mut header)?;
        if &header[..4] != MAGIC
            || header[4..8] != FORMAT.to_le_bytes()
            || header[8..] != key.to_le_bytes()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut offset = HEADER;
        let mut record = [0; RECORD as usize];
        let mut bytes = Vec::new();
        for _ in 0..self.index.len() {
            scan.read_exact(&mut record)?;
            let field = |at: usize| u32::from_le_bytes(record[at..at + 4].try_into().unwrap());
            let pos = (field(0) as i32, field(4) as i32);
            let length = field(12);
            let expected = Entry {
                offset: offset + RECORD,
                len: length,
                revision: field(8),
            };
            if self.index.get(&pos) != Some(&expected) || length as usize > record::MAX_RECORD {
                return Err(io::ErrorKind::InvalidData.into());
            }
            bytes.resize(length as usize, 0);
            scan.read_exact(&mut bytes)?;
            if record::checked_body(&record[..12], &bytes).is_none() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            offset = expected.offset + u64::from(length);
        }
        if offset != HEADER + self.live {
            return Err(io::ErrorKind::InvalidData.into());
        }
        fs::rename(temp, path)
    }

    fn compact(&mut self, path: &Path, key: u64) -> io::Result<()> {
        // A single replace is the commit point. Never truncate the only good
        // copy while rewriting, and never include sidecars in the index.
        let temp = path.with_extension("hlod.new");
        let file = match OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&temp)
        {
            Ok(file) => file,
            // A locked or unrecognised sidecar must not turn a successful
            // append into a failure, nor be replaced.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
            Err(e) => return Err(e),
        };
        let replace = || -> io::Result<Self> {
            file.try_lock()?;
            let mut new = Self::empty(file, key)?;
            let mut entries: Vec<_> = self.index.iter().map(|(&k, &e)| (k, e)).collect();
            entries.sort_unstable_by_key(|(_, e)| e.offset);
            for (at, entry) in entries {
                new.append(at, entry.revision, &self.read(entry)?)?;
            }
            new.publish_compaction(&temp, path, key)?;
            Ok(new)
        };
        match replace() {
            Ok(new) => {
                *self = new;
                Ok(())
            }
            Err(error) => {
                let _ = fs::remove_file(temp);
                Err(error)
            }
        }
    }
}

fn identity(x: i32, z: i32, revision: u32) -> [u8; 12] {
    let mut key = [0; 12];
    key[..8].copy_from_slice(&position(x, z));
    key[8..].copy_from_slice(&revision.to_le_bytes());
    key
}

pub struct DiskCache(Option<Arc<Records>>);

impl DiskCache {
    pub fn set_budget(&self, budget: &Arc<Budget>) {
        if let Some(records) = &self.0 {
            let _ = records.budget.set(budget.clone());
        }
    }

    pub fn generated(dir: PathBuf, fingerprint: Option<&str>) -> Self {
        use sha2::Digest;
        let Some(fingerprint) = fingerprint else {
            return Self(None);
        };
        let key = sha2::Sha256::digest(fingerprint.as_bytes());
        Self::new(dir, u64::from_le_bytes(key[..8].try_into().unwrap()))
    }
    pub fn new(dir: PathBuf, key: u64) -> Self {
        Self(Some(Records::open(dir, key)))
    }

    pub fn get(&self, x: i32, z: i32) -> Option<Columns> {
        Some(Arc::new(self.read_columns(x, z)?.try_into().ok()?))
    }

    // A complete tile can consume the decoded vector directly. Only the
    // incremental path needs a shared array for an individual chunk.
    fn read_columns(&self, x: i32, z: i32) -> Option<Vec<Column>> {
        self.0
            .as_ref()?
            .read(x, z, 0, |key, bytes| record::unpack(key, bytes, 256))
    }

    /// Read a complete aligned detail tile on a sampling worker. Probe the
    /// single region index before reading any payloads. Incomplete tiles
    /// keep the fast preview and incremental refinement path.
    pub fn detail_tile(
        &self,
        x: i32,
        z: i32,
        stride: i32,
        stopped: impl Fn() -> bool,
    ) -> Option<Vec<Column>> {
        self.detail_tile_with(&Default::default(), x, z, stride, stopped)
    }

    pub fn detail_tile_with(
        &self,
        hanging: &super::HangingStates,
        x: i32,
        z: i32,
        stride: i32,
        stopped: impl Fn() -> bool,
    ) -> Option<Vec<Column>> {
        if stopped() {
            return None;
        }
        if stride == 1 {
            return self.read_columns(x, z);
        }
        if !matches!(stride, 2 | 4) || (x | z) & (stride - 1) != 0 {
            return None;
        }
        let records = self.0.as_ref()?;
        if !records.cold.possible((x, z)) {
            return None;
        }
        let full = records.region(x, z, false, |region| {
            Ok((0..stride).all(|dz| {
                (0..stride).all(|dx| {
                    region
                        .index
                        .get(&(x + dx, z + dz))
                        .is_some_and(|e| e.revision == 0)
                })
            }))
        })?;
        if !full {
            return None;
        }
        let width = stride as usize;
        let side = 16 / width;
        let mut tile = vec![Column::default(); 256];
        let mut events = Vec::new();
        let mut votes = Vec::new();
        let mut coverage = Vec::new();
        for dz in 0..width {
            for dx in 0..width {
                // Recheck the index and validate each record outside the
                // initial probe. Eviction or corruption is a cache miss.
                if stopped() {
                    return None;
                }
                let chunk = self.read_columns(x + dx as i32, z + dz as i32)?;
                for j in 0..side {
                    let offset = (dz * side + j) * 16 + dx * side;
                    for i in 0..side {
                        super::reduce_spans_into(
                            hanging,
                            |u, v| chunk[v * 16 + u].terrain_spans(hanging),
                            i * width,
                            j * width,
                            width,
                            &mut events,
                            &mut votes,
                            &mut coverage,
                            &mut tile[offset + i].spans,
                        );
                    }
                }
            }
        }
        Some(tile)
    }

    pub fn put(&self, x: i32, z: i32, columns: &[Column; 256]) {
        let Some(records) = &self.0 else { return };
        records.put(x, z, 0, |key| {
            record::pack(key, columns, flate2::Compression::default())
        });
    }
}

/// Compressed, revision-checked reduced columns. The caller supplies a
/// format/registry key and the canonical chunk's settled timestamp.
pub struct SummaryCache(Arc<Records>);

impl SummaryCache {
    /// Use the checked column layout inside a summary with its own revision
    /// and registry metadata. The outer cache compresses the whole payload.
    pub fn encode_columns(columns: &[Column]) -> Option<Vec<u8>> {
        record::encode(columns)
    }

    pub fn decode_columns(bytes: &[u8], count: usize) -> Option<Vec<Column>> {
        record::decode(bytes, count)
    }

    /// Locate a sparse parent before touching the canonical region header.
    /// This tag identifies the record, not the freshness of its children.
    /// A reader must still compare the stored source revisions individually.
    pub fn revision(&self, x: i32, z: i32) -> Option<u32> {
        if !self.0.cold.possible((x, z)) {
            return None;
        }
        self.0.region(x, z, false, |region| {
            Ok(region.index.get(&(x, z)).map(|entry| entry.revision))
        })?
    }

    pub fn set_budget(&self, budget: &Arc<Budget>) {
        let _ = self.0.budget.set(budget.clone());
    }

    pub fn new(dir: PathBuf, key: u64) -> Self {
        Self(Records::open(dir, key))
    }

    pub fn read<T>(
        &self,
        x: i32,
        z: i32,
        revision: u32,
        parse: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Option<T> {
        self.0.read(x, z, revision, |key, bytes| {
            parse(&record::unpack_raw(key, bytes, 8 << 20)?)
        })
    }

    pub fn write(&self, x: i32, z: i32, revision: u32, raw: &[u8]) {
        if raw.len() <= 8 << 20 {
            self.0.put(x, z, revision, |key| {
                record::pack_raw(key, raw, flate2::Compression::default())
            });
        }
    }
}

/// What cached columns depend on: this build (its commit, or for a local
/// build the executable's own time, so a rebuilt generator starts afresh),
/// the block states and the biomes.
pub fn build_key(states: usize, biomes: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    FORMAT.hash(&mut hasher);
    env!("CARGO_PKG_VERSION").hash(&mut hasher);
    match option_env!("HORIZON_COMMIT") {
        Some(commit) => commit.hash(&mut hasher),
        None => std::env::current_exe()
            .and_then(|exe| exe.metadata()?.modified())
            .ok()
            .hash(&mut hasher),
    }
    states.hash(&mut hasher);
    biomes.hash(&mut hasher);
    hasher.finish()
}

fn position(x: i32, z: i32) -> [u8; 8] {
    let mut key = [0; 8];
    key[..4].copy_from_slice(&x.to_le_bytes());
    key[4..].copy_from_slice(&z.to_le_bytes());
    key
}

#[cfg(test)]
mod tests {
    use super::super::{Span, Surface};
    use super::*;
    use horizon_world::registry::BlockStateId;

    fn columns(seed: u32) -> [Column; 256] {
        std::array::from_fn(|i| {
            let i = i as u32 + seed;
            Column {
                surface: (!i.is_multiple_of(3)).then(|| Surface {
                    height: 60 + (i % 7) as i32,
                    state: BlockStateId(i),
                    water: (i.is_multiple_of(2)).then_some((63, BlockStateId(9))),
                    biome: (i % 5) as u16,
                }),
                spans: (0..i % 4)
                    .map(|n| Span {
                        min: (n * 10) as i16 - 64,
                        max: (n * 10 + 4) as i16 - 64,
                        state: BlockStateId(n + i),
                        biome: 2,
                        light: 240,
                    })
                    .collect(),
            }
        })
    }

    #[test]
    fn a_saved_flower_is_visible_on_rejoin_without_inflating_its_footprint() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-bloom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 42);
        let ground = Column::from_surface(Some(Surface {
            state: BlockStateId(1),
            height: 71,
            water: None,
            biome: 5,
        }));
        let mut field = std::array::from_fn(|_| ground.clone());
        for column in &mut field {
            column.add_surface_plant(BlockStateId(2), Some(BlockStateId(3)));
        }
        for x in 0..4 {
            for z in 0..4 {
                cache.put(x, z, &field);
            }
        }
        drop(cache);
        let cache = DiskCache::new(dir.clone(), 42);
        assert_eq!(
            cache.detail_tile(0, 0, 1, || false).unwrap(),
            field.as_slice()
        );
        for width in [2, 4] {
            let tile = cache.detail_tile(0, 0, width, || false).unwrap();
            assert!(tile.iter().all(|column| column.spans == ground.spans));
        }
        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn complete_detail_tiles_match_per_chunk_reduction_and_reject_a_bad_record() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-tile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        assert!(cache.detail_tile(-4, 28, 4, || false).is_none());
        assert!(!dir.exists());
        for i in 0..16 {
            assert!(cache.detail_tile(-4, 28, 4, || false).is_none());
            cache.put(-4 + i % 4, 28 + i / 4, &columns(i as u32));
        }
        assert!(cache.detail_tile(-3, 28, 4, || false).is_none());
        assert!(cache.detail_tile(-4, 28, 8, || false).is_none());
        drop(cache);
        let cache = DiskCache::new(dir.clone(), 7);
        // A world transfer interrupted a multi-chunk read. It cannot send
        // a partial grid or damage the reusable complete records.
        let progress = std::cell::Cell::new(0);
        let partial = cache.detail_tile(-4, 28, 4, || {
            progress.set(progress.get() + 1);
            progress.get() == 6
        });
        assert!(partial.is_none());
        for width in [1, 2, 4] {
            let tile = cache.detail_tile(-4, 28, width as i32, || false).unwrap();
            let side = 16 / width;
            for (i, column) in tile.iter().enumerate() {
                let (x, z) = (i % 16, i / 16);
                let chunk = columns((x / side + z / side * 4) as u32);
                let expected = Column::reduced(&chunk, x % side * width, z % side * width, width);
                assert_eq!(*column, expected, "cell {x},{z} at width {width}");
            }
        }
        drop(cache);
        let path = dir.join("r.-1.0.hlod");
        let mut bytes = fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 0x80;
        fs::write(path, bytes).unwrap();
        let cache = DiskCache::new(dir.clone(), 7);
        assert!(cache.detail_tile(-4, 28, 4, || false).is_none());
        assert!(cache.detail_tile(-4, 28, 2, || false).is_some());
        cache.put(-1, 31, &columns(15));
        assert!(cache.detail_tile(-4, 28, 4, || false).is_some());
        drop(cache);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_short_write_on_a_full_disk_cannot_hide_subsequent_records() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 17);
        cache.put(-4, 5, &columns(1));
        let records = cache.0.as_ref().unwrap();
        let path = records.path((-1, 0));
        let before = fs::metadata(&path).unwrap().len();
        // Simulate the actual on-disk prefix, followed by ENOSPC under
        // the writer lock. Do not fill the volume running the game.
        let at = (-3, 5);
        let identity = identity(at.0, at.1, 0);
        let body = record::pack(&identity, &columns(2), flate2::Compression::default()).unwrap();
        let partial: Option<()> = records.region(at.0, at.1, true, |region| {
            records.cold.mark(at);
            region.file.seek(SeekFrom::End(0))?;
            region.file.write_all(&identity)?;
            region.file.write_all(&(body.len() as u32).to_le_bytes())?;
            region.file.write_all(&body[..body.len() - 1])?;
            Err(io::ErrorKind::StorageFull.into())
        });
        assert!(partial.is_none());
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            before + RECORD + body.len() as u64 - 1
        );
        // A new append must first repair the failed one, even in this
        // process. Reopen independently to catch a stale in-memory index.
        cache.put(-2, 5, &columns(3));
        drop(cache);
        let cache = DiskCache::new(dir.clone(), 17);
        assert_eq!(*cache.get(-4, 5).unwrap(), columns(1));
        assert!(cache.get(-3, 5).is_none());
        assert_eq!(*cache.get(-2, 5).unwrap(), columns(3));
        cache.put(-3, 5, &columns(2));
        drop(cache);
        let cache = DiskCache::new(dir.clone(), 17);
        assert_eq!(*cache.get(-3, 5).unwrap(), columns(2));
        assert_eq!(*cache.get(-2, 5).unwrap(), columns(3));
        drop(cache);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn chunks_survive_reopening_and_a_torn_last_record() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        assert!(cache.get(3, -40).is_none(), "nothing cached yet");
        cache.put(3, -40, &columns(0));
        cache.put(4, -40, &columns(1));
        let path = dir.join("r.0.-2.hlod");
        let size = std::fs::metadata(&path).unwrap().len();
        // A chunk cached already is not appended again.
        cache.put(3, -40, &columns(2));
        assert_eq!(*cache.get(3, -40).unwrap(), columns(0));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        drop(cache);

        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(size + 7).unwrap();
        drop(file);
        let cache = DiskCache::new(dir.clone(), 7);
        assert_eq!(*cache.get(3, -40).unwrap(), columns(0));
        assert_eq!(*cache.get(4, -40).unwrap(), columns(1));
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            size,
            "torn tail cut"
        );
        drop(cache);

        // Another build's files are cleared, not read.
        let cache = DiskCache::new(dir.clone(), 8);
        assert!(cache.get(3, -40).is_none());
        cache.put(5, -40, &columns(3));
        assert!(cache.get(4, -40).is_none());
        assert_eq!(*cache.get(5, -40).unwrap(), columns(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn summary_revisions_survive_reopening_compaction_and_repair() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-summary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || SummaryCache::new(dir.clone(), 42);
        let data: Vec<u8> = (1..=8192_u32)
            .map(|i| i.wrapping_mul(0x9e3779b9).rotate_left(i % 31) as u8)
            .collect();
        let path = dir.join("r.-1.0.hlod");
        {
            let a = open();
            let b = open();
            b.write(-4, 3, 19, b"neighbour");
            for rev in 0..64 {
                a.write(-1, 3, rev, &data);
                assert!(b.read(-1, 3, rev + 1, |x| Some(x.to_vec())).is_none());
                assert_eq!(b.read(-1, 3, rev, |x| Some(x.to_vec())).unwrap(), data);
            }
            assert!(path.metadata().unwrap().len() < COMPACT_SLOP * 2);
        }
        let mut bytes = fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&path, bytes).unwrap();
        {
            let c = open();
            assert!(c.read(-1, 3, 63, |x| Some(x.to_vec())).is_none());
            c.write(-1, 3, 63, b"restored");
        }
        let cache = open();
        assert_eq!(
            cache.read(-1, 3, 63, |x| Some(x.to_vec())).unwrap(),
            b"restored"
        );
        assert_eq!(
            cache.read(-4, 3, 19, |x| Some(x.to_vec())).unwrap(),
            b"neighbour"
        );
        drop(cache);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_only_cache_can_supply_complete_records_but_never_repairs_a_tail() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-locked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("r.0.0.hlod");
        let open = || SummaryCache::new(dir.clone(), 19);
        open().write(2, 3, 1, b"available");
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"torn tail");
        fs::write(&path, &bytes).unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        fs::set_permissions(&path, locked).unwrap();
        let cache = open();
        let read = cache.read(2, 3, 1, |b| Some(b.to_vec()));
        cache.write(4, 5, 1, b"later");
        drop(cache);
        fs::set_permissions(&path, original).unwrap();
        assert_eq!(read.unwrap(), b"available");
        assert_eq!(fs::read(&path).unwrap(), bytes);
        open().write(4, 5, 1, b"later");
        assert_eq!(
            open().read(2, 3, 1, |b| Some(b.to_vec())).unwrap(),
            b"available"
        );
        assert_eq!(
            open().read(4, 5, 1, |b| Some(b.to_vec())).unwrap(),
            b"later"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn replacement_checks_the_file_header_index_and_body_before_commit() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-verify-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("r.0.0.hlod");
        let temp = path.with_extension("hlod.new");
        let cache = || SummaryCache::new(dir.clone(), 42);
        cache().write(3, 4, 2, b"committed");
        cache().write(5, 2, 3, b"neighbour");
        let committed = fs::read(&path).unwrap();
        for off in [0, 8, HEADER, HEADER + 8, HEADER + 12, HEADER + RECORD] {
            let file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&temp)
                .unwrap();
            let mut replacement = Region::empty(file, 42).unwrap();
            let body = record::pack_raw(
                &identity(3, 4, 3),
                b"replacement",
                flate2::Compression::fast(),
            )
            .unwrap();
            replacement.append((3, 4), 3, &body).unwrap();
            replacement.file.seek(SeekFrom::Start(off)).unwrap();
            let mut byte = [0];
            replacement.file.read_exact(&mut byte).unwrap();
            replacement.file.seek(SeekFrom::Start(off)).unwrap();
            replacement.file.write_all(&[byte[0] ^ 1]).unwrap();
            assert!(replacement.publish_compaction(&temp, &path, 42).is_err());
            assert_eq!(fs::read(&path).unwrap(), committed);
            drop(replacement);
            fs::remove_file(&temp).unwrap();
        }
        assert_eq!(
            cache().read(3, 4, 2, |b| Some(b.to_vec())).unwrap(),
            b"committed"
        );
        assert_eq!(
            cache().read(5, 2, 3, |b| Some(b.to_vec())).unwrap(),
            b"neighbour"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_compaction_keeps_the_committed_file_and_foreign_sidecars() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-scratch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("r.0.-1.hlod");
        let temp = path.with_extension("hlod.new");
        let open = || SummaryCache::new(dir.clone(), 7);
        open().write(0, -1, 9, b"committed");
        let read = || open().read(0, -1, 9, |x| Some(x.to_vec())).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&temp, &bytes[..bytes.len() - 3]).unwrap();
        let locked = fs::File::options()
            .read(true)
            .write(true)
            .open(&temp)
            .unwrap();
        locked.try_lock().unwrap();
        assert_eq!(read(), b"committed");
        assert!(temp.exists());
        drop(locked);
        assert_eq!(read(), b"committed");
        assert!(!temp.exists());
        fs::write(&temp, b"not cache data").unwrap();
        assert_eq!(read(), b"committed");
        assert_eq!(fs::read(&temp).unwrap(), b"not cache data");
        assert_eq!(fs::read(path).unwrap(), bytes);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_store_reads_can_pass_an_unrelated_writer_and_see_shared_appends() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-cold-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let writer = DiskCache::new(dir.clone(), 91);
        let reader = DiskCache::new(dir.clone(), 91);
        let guard = writer.0.as_ref().unwrap().regions[0].lock().unwrap();
        std::thread::scope(|s| {
            let (signal, ready) = std::sync::mpsc::channel();
            let reader = &reader;
            s.spawn(move || {
                assert!(reader.get(0, 0).is_none());
                signal.send(()).unwrap();
            });
            let result = ready.recv_timeout(std::time::Duration::from_secs(5));
            drop(guard);
            result.unwrap();
        });
        let data = columns(11);
        writer.put(0, 0, &data);
        assert_eq!(reader.get(0, 0).as_deref(), Some(&data));
        drop((writer, reader));
        assert_eq!(
            DiskCache::new(dir.clone(), 91).get(0, 0).as_deref(),
            Some(&data)
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sparse_reads_and_writes_keep_a_bounded_region_set() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-handles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = SummaryCache::new(dir.clone(), 1);
        for x in -150..150 {
            assert!(c.read(x * 32, 0, 0, |_| Some(())).is_none());
        }
        assert!(!dir.exists());
        for x in 0..100 {
            c.write(x * 32, 0, 1, &i32::to_le_bytes(x));
        }
        for shard in &c.0.regions {
            assert!(shard.lock().unwrap().open.len() <= PER_SHARD);
        }
        for x in 0..100 {
            assert_eq!(
                c.read(x * 32, 0, 1, |b| Some(b.to_vec())).unwrap(),
                i32::to_le_bytes(x)
            );
        }
        for shard in &c.0.regions {
            let shard = shard.lock().unwrap();
            assert!(shard.open.len() <= HOT_PER_SHARD);
            assert!(shard.open.len() + shard.closed.len() <= PER_SHARD + CLOSED_PER_SHARD);
            assert!(shard.closed.len() <= CLOSED_PER_SHARD);
        }
        drop(c);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_closed_index_never_hides_an_append_or_a_torn_tail() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-closed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let c = SummaryCache::new(dir.clone(), 1);
        c.write(0, 0, 1, b"first");
        // These positions all belong to shard zero.
        for n in 1..=PER_SHARD {
            c.write((n * SHARDS * 32) as i32, 0, 1, b"other");
        }
        assert_eq!(c.0.regions[0].lock().unwrap().closed.len(), 1);
        let path = c.0.path((0, 0));
        let len = {
            let mut other = Region::open(&path, (0, 0), 1, false, None).unwrap();
            let bytes = record::pack_raw(
                &identity(0, 0, 2),
                b"second",
                flate2::Compression::default(),
            )
            .unwrap();
            let size = other.append((0, 0), 2, &bytes).unwrap();
            other.file.write_all(b"torn").unwrap();
            size
        };
        assert_eq!(c.read(0, 0, 2, |b| Some(b.to_vec())).unwrap(), b"second");
        assert!(c.read(0, 0, 1, |_| Some(())).is_none());
        assert_eq!(File::open(&path).unwrap().metadata().unwrap().len(), len);
        drop(c);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damaged_records_read_as_missing() {
        let key = position(3, -40);
        let bytes = record::pack(&key, &columns(0), flate2::Compression::default()).unwrap();
        assert_eq!(record::unpack(&key, &bytes, 256).unwrap(), columns(0));
        assert!(record::unpack(&key, &bytes[..bytes.len() / 2], 256).is_none());
        assert!(record::unpack(&key, b"not deflate", 256).is_none());
        assert!(record::unpack(&position(4, -40), &bytes, 256).is_none());
    }

    #[test]
    fn a_corrupt_chunk_can_be_repaired_without_losing_its_neighbour() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-repair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || DiskCache::new(dir.clone(), 7);
        {
            let cache = open();
            cache.put(3, -40, &columns(0));
            cache.put(4, -40, &columns(1));
        }
        let path = dir.join("r.0.-2.hlod");
        let mut data = std::fs::read(&path).unwrap();
        data[(HEADER + RECORD) as usize] ^= 1;
        std::fs::write(&path, data).unwrap();
        {
            let cache = open();
            assert!(cache.get(3, -40).is_none());
            assert_eq!(*cache.get(4, -40).unwrap(), columns(1));
            cache.put(3, -40, &columns(2));
        }
        assert_eq!(*open().get(3, -40).unwrap(), columns(2));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
