//! Baked far terrain: the generator's far samples (`LodSampler::grid`), kept
//! in the dimension's folder (`horizon_lod/`) so the next session draws them
//! without sampling the noise again. The detail chunks' columns are kept by
//! `lod::cache`. A server's far tiles (`lod_net`) are sampled from it after a
//! restart: the generator is most of what a tile costs.
//!
//! Only generator output is baked: saved chunks still override it
//! (`save::SavedLodSampler`), so edits show as before and nothing here ever
//! depends on them. A fingerprint of the game build, the world's data packs,
//! the world's seed and settings, the block and biome registries and the
//! level's shape guards the folder; when any of them changes it is emptied.
//! Reduced far detail's approximate samples are kept apart from full ones.
//!
//! One [`LodBake`] serves a folder for as long as any user holds it: the
//! server's sampling threads, each with a sampler of its own, share it (two
//! instances appending to the same file overwrite each other's records). The
//! folder is held to a size: past it the bucket files written longest ago go.
//! A record that can't be read is forgotten, so the sample that replaces it is
//! kept.
use super::{Column, budget::Budget, cache::ColdIndex, record};
use crate::{
    chunk::LevelShape,
    fast_hash::{FxBuild, FxHashMap},
};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs,
    hash::BuildHasher,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

const FORMAT: u32 = 8;
const FOLDER: &str = "horizon_lod";
const FINGERPRINT: &str = "fingerprint.txt";
/// Group nearby grids without keeping an entire level under one file lock.
const GRID_BUCKET: i32 = 32;
const OLD_BUCKET: i32 = 8;
/// The key written before each record: kind, x, z, stride, side.
const KEY_BYTES: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// `LodSampler::grid(x, z, stride, side)`, sampled approximately or not.
    Grid {
        approximate: bool,
        x: i32,
        z: i32,
        stride: i32,
        side: u16,
    },
}
impl Key {
    fn file(self) -> String {
        self.file_for(GRID_BUCKET)
    }
    fn file_for(self, width: i32) -> String {
        match self {
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side,
            } => {
                let span = i64::from(stride) * i64::from(side) * i64::from(width);
                format!(
                    "{}{stride}x{side}.{}.{}.bin",
                    if approximate { "a" } else { "g" },
                    i64::from(x).div_euclid(span),
                    i64::from(z).div_euclid(span)
                )
            }
        }
    }
    fn bytes(self) -> [u8; KEY_BYTES] {
        let (kind, x, z, stride, side) = match self {
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side,
            } => (u8::from(approximate), x, z, stride, side),
        };
        let mut out = [0; KEY_BYTES];
        out[0] = kind;
        out[1..5].copy_from_slice(&x.to_le_bytes());
        out[5..9].copy_from_slice(&z.to_le_bytes());
        out[9..13].copy_from_slice(&stride.to_le_bytes());
        out[13..15].copy_from_slice(&side.to_le_bytes());
        out
    }
    fn from_bytes(b: &[u8; KEY_BYTES]) -> Option<Self> {
        let int = |at: usize| i32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        match b[0] {
            kind @ (0 | 1) => Some(Key::Grid {
                approximate: kind == 1,
                x: int(1),
                z: int(5),
                stride: int(9),
                side: u16::from_le_bytes([b[13], b[14]]),
            }),
            _ => None,
        }
    }

    fn matches_file(self, path: &Path, width: i32) -> bool {
        let Self::Grid { stride, side, .. } = self;
        stride > 0
            && (1..=64).contains(&side)
            && path
                .file_name()
                .is_some_and(|name| name == self.file_for(width).as_str())
    }
}

/// Check the stored grid coordinates against the bucket name before
/// eviction. A lookalike file must never be removed or repaired in place.
pub(super) fn known_bucket(file: &mut fs::File, path: &Path) -> bool {
    valid_bucket(file, path, true)
}

fn valid_bucket(file: &mut fs::File, path: &Path, legacy: bool) -> bool {
    let mut head = [0; 4 + KEY_BYTES];
    if file.read_exact(&mut head).is_err() {
        return false;
    }
    let (size, key) = head.split_first_chunk::<4>().unwrap();
    u32::from_le_bytes(*size) >= KEY_BYTES as u32
        && Key::from_bytes(key.try_into().unwrap()).is_some_and(|k| {
            k.matches_file(path, GRID_BUCKET) || (legacy && k.matches_file(path, OLD_BUCKET))
        })
}

fn remove_bucket(path: &Path) -> std::io::Result<bool> {
    let mut file = fs::File::options().read(true).write(true).open(path)?;
    file.try_lock()?;
    if !known_bucket(&mut file, path) {
        return Ok(false);
    }
    fs::remove_file(path)?;
    Ok(true)
}

/// A missing marker can follow an interrupted reset. Preserve unrecognised
/// markers and versions from newer builds, even under a lower disk budget.
pub(super) fn read_marker(dir: &Path) -> std::io::Result<Option<String>> {
    let path = dir.join(FINGERPRINT);
    if path.is_symlink() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    file.take(4097).read_to_string(&mut text)?;
    let version = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("horizon-lod-bake "))
        .and_then(|v| v.parse::<u32>().ok());
    if text.len() > 4096 || !version.is_some_and(|v| (1..=FORMAT).contains(&v)) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(Some(text))
}

/// One append-only file of records: `[u32 length][key][checked columns]`.
struct Bucket {
    file: fs::File,
    /// Each record's compressed columns: offset and length.
    index: FxHashMap<Key, (u64, u32)>,
    end: u64,
}
impl Bucket {
    fn open(path: &Path, create: bool) -> std::io::Result<Self> {
        if path.is_symlink() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(path)?;
        file.try_lock()?;
        let mut index = FxHashMap::default();
        let mut end = 0u64;
        let len = file.metadata()?.len();
        {
            let mut reader = BufReader::new(&mut file);
            while end + 4 + KEY_BYTES as u64 <= len {
                let mut length = [0; 4];
                reader.read_exact(&mut length)?;
                let length = u32::from_le_bytes(length);
                let mut key = [0; KEY_BYTES];
                reader.read_exact(&mut key)?;
                if (length as usize) < KEY_BYTES {
                    break;
                }
                let Some(key) = Key::from_bytes(&key) else {
                    break;
                };
                if end == 0 && !key.matches_file(path, GRID_BUCKET) {
                    break;
                }
                let body = length - KEY_BYTES as u32;
                let start = end + 4 + KEY_BYTES as u64;
                // A record cut short by a crash ends the file there.
                if start + u64::from(body) > len {
                    break;
                }
                reader.seek_relative(i64::from(body))?;
                if body as usize <= record::MAX_RECORD {
                    index.insert(key, (start, body));
                }
                end = start + u64::from(body);
            }
        }
        if end == 0 && len > 0 {
            file.rewind()?;
            if !valid_bucket(&mut file, path, false) {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
        }
        if len != end {
            file.set_len(end)?;
        }
        Ok(Self { file, index, end })
    }
    /// Forgets `key` only while the index still points at the record that was read:
    /// a fresher sample may have replaced it since, and that one must stay.
    fn forget_if(&mut self, key: Key, offset: u64, length: u32) {
        if self.index.get(&key) == Some(&(offset, length)) {
            self.index.remove(&key);
        }
    }
    fn read(&mut self, key: Key) -> Option<(u64, u32, Vec<u8>)> {
        let &(offset, length) = self.index.get(&key)?;
        if length as usize > record::MAX_RECORD {
            return None;
        }
        let mut body = vec![0; length as usize];
        self.file.seek(SeekFrom::Start(offset)).ok()?;
        self.file.read_exact(&mut body).ok()?;
        Some((offset, length, body))
    }
    fn append(&mut self, key: Key, body: &[u8]) -> std::io::Result<()> {
        let length = (KEY_BYTES + body.len()) as u32;
        let mut record = Vec::with_capacity(4 + length as usize);
        record.extend_from_slice(&length.to_le_bytes());
        record.extend_from_slice(&key.bytes());
        record.extend_from_slice(body);
        self.file.seek(SeekFrom::Start(self.end))?;
        self.file.write_all(&record)?;
        let start = self.end + 4 + KEY_BYTES as u64;
        self.index.insert(key, (start, body.len() as u32));
        self.end = start + body.len() as u64;
        Ok(())
    }
}

/// The folders baked in this process, so that a second `open` of one (another sampler of the same
/// level) gets the instance already appending to its files.
static OPEN: Mutex<Vec<(PathBuf, Weak<LodBake>)>> = Mutex::new(Vec::new());
/// What a folder keeps by default, in bytes, per dimension.
pub const DEFAULT_LIMIT: u64 = 512 << 20;
/// Past its limit a folder is brought down to this share of it, so that it isn't swept at every record.
const SWEEP_TO: u64 = 90;

const SHARDS: usize = 16;
const PER_SHARD: usize = 8;
type Buckets = VecDeque<(String, Option<Bucket>)>;

/// A dimension's baked far terrain, shared by the far sampling threads.
pub struct LodBake {
    dir: PathBuf,
    cold: ColdIndex,
    /// Independent regions can be read concurrently. Each shard holds a
    /// bounded list of recently used handles and known misses.
    buckets: [Mutex<Buckets>; SHARDS],
    /// Bytes of bucket files in the folder, and what it is held to.
    size: AtomicU64,
    limit: AtomicU64,
    budget: std::sync::OnceLock<Arc<Budget>>,
    /// The fingerprint the folder was emptied to at open; a second open whose
    /// arguments make a different one must not be served this instance's records.
    fingerprint: String,
}
pub(super) fn release_idle(budget: &Budget) {
    let Ok(open) = OPEN.try_lock() else { return };
    for bake in open.iter().filter_map(|(_, b)| b.upgrade()) {
        if bake
            .budget
            .get()
            .is_some_and(|b| std::ptr::eq(b.as_ref(), budget))
        {
            for shard in &bake.buckets {
                if let Ok(mut shard) = shard.try_lock() {
                    shard.clear();
                }
            }
        }
    }
}

impl LodBake {
    pub fn set_budget(&self, budget: &Arc<Budget>) {
        let _ = self.budget.set(budget.clone());
    }

    /// Opens `dimension/horizon_lod`, emptying it when its fingerprint is not
    /// this build's, world's (`world` makes what the generator takes from the world's
    /// settings, as its seed), level's and registries'. The folder is held to `limit` bytes.
    /// `None` (no baking) on an error, or when `limit` is 0. A folder open already is returned
    /// only when its fingerprint is this call's too (its limit becomes this call's); while the
    /// old holders live, a changed fingerprint gets `None` — the folder cannot be emptied
    /// under them, and their records are not this call's to serve.
    pub fn open(
        dimension: &Path,
        shape: LevelShape,
        block_states: usize,
        biomes: usize,
        world: impl FnOnce() -> String,
        limit: u64,
    ) -> Option<Arc<Self>> {
        if limit == 0 {
            return None;
        }
        let fingerprint = fingerprint(dimension, shape, block_states, biomes, &world())?;
        Self::open_for(dimension, fingerprint, limit)
    }

    /// Both generated stores must agree about the world and its data.
    pub fn open_for(dimension: &Path, fingerprint: String, limit: u64) -> Option<Arc<Self>> {
        if limit == 0 {
            return None;
        }
        // The same folder spelled two ways (a symlink, a `./`) is one folder.
        let key_dir = fs::canonicalize(dimension).unwrap_or_else(|_| dimension.to_path_buf());
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|(_, bake)| bake.strong_count() > 0);
        if let Some(bake) = open
            .iter()
            .find(|(dir, _)| dir.as_path() == key_dir.as_path())
            .and_then(|(_, b)| b.upgrade())
        {
            if bake.fingerprint != fingerprint {
                return None;
            }
            bake.limit.store(limit, Ordering::Relaxed);
            drop(open);
            bake.sweep();
            return Some(bake);
        }
        let dir = dimension.join(FOLDER);
        if dir.is_symlink() || dir.join(FINGERPRINT).is_symlink() {
            return None;
        }
        let current = read_marker(&dir).ok()?;
        let reset_needed = current.as_deref() != Some(fingerprint.as_str());
        if reset_needed {
            if current.is_some() {
                log::info!("Horizon: baked far terrain is out of date; baking it again");
            }
            let reset = || -> std::io::Result<()> {
                fs::create_dir_all(&dir)?;
                // A user's other files do not belong to the cache. Replace
                // only our named records and publish the marker last.
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    if is_bucket(&entry.file_name().to_string_lossy())
                        && entry.file_type()?.is_file()
                    {
                        remove_bucket(&entry.path())?;
                    }
                }
                let marker = dir.join(FINGERPRINT);
                let scratch = dir.join(format!("{FINGERPRINT}.{}.new", std::process::id()));
                let mut output = fs::File::create_new(&scratch)?;
                let publish = || {
                    output.write_all(fingerprint.as_bytes())?;
                    output.sync_all()?;
                    drop(output);
                    fs::rename(&scratch, &marker)
                };
                let result = publish();
                if result.is_err() {
                    let _ = fs::remove_file(scratch);
                }
                result
            };
            if let Err(e) = reset() {
                log::warn!(
                    "Horizon: far terrain will not be baked ({}): {e}",
                    dir.display()
                );
                return None;
            }
        }
        let size = bucket_files(&dir).iter().map(|(_, _, len)| len).sum();
        let bake = Arc::new(Self {
            dir,
            cold: ColdIndex::new(reset_needed),
            buckets: std::array::from_fn(|_| Mutex::default()),
            size: AtomicU64::new(size),
            limit: AtomicU64::new(limit),
            budget: std::sync::OnceLock::new(),
            fingerprint,
        });
        open.push((key_dir, Arc::downgrade(&bake)));
        drop(open);
        bake.sweep();
        Some(bake)
    }
    /// Drop the oldest files until under the low-water mark. Keep the
    /// newest one if it fits, including after a user lowers the limit.
    fn sweep(&self) {
        let limit = self.limit.load(Ordering::Relaxed);
        if self.size.load(Ordering::Relaxed) <= limit {
            return;
        }
        let mut buckets = self
            .buckets
            .each_ref()
            .map(|b| b.lock().unwrap_or_else(|e| e.into_inner()));
        let mut files = bucket_files(&self.dir);
        files.sort_by_key(|(modified, ..)| *modified);
        let mut size: u64 = files.iter().map(|(_, _, len)| len).sum();
        let target = limit / 100 * SWEEP_TO;
        for (i, (_, name, len)) in files.iter().enumerate() {
            if size <= target || (i + 1 == files.len() && *len <= limit) {
                break;
            }
            // Its handle first (a file can't go while it is open on some systems).
            buckets[shard(name)].retain(|(file, _)| file != name);
            match remove_bucket(&self.dir.join(name)) {
                Ok(true) => size -= len,
                Ok(false) => {}
                Err(e) => log::warn!("Horizon: baked far terrain {name}: {e}"),
            }
        }
        self.size.store(size, Ordering::Relaxed);
    }
    fn with_bucket<T>(
        &self,
        key: Key,
        create: bool,
        f: impl FnOnce(&mut Bucket) -> Option<T>,
    ) -> Option<T> {
        let name = key.file();
        let mut buckets = self.buckets[shard(&name)].lock().ok()?;
        let found = buckets.iter().position(|(file, _)| file == &name);
        let mut bucket = found.and_then(|i| buckets.remove(i)?.1);
        if bucket.is_none() && (create || found.is_none()) {
            if buckets.len() == PER_SHARD {
                buckets.pop_back();
            }
            match Bucket::open(&self.dir.join(&name), create) {
                Ok(b) => bucket = Some(b),
                Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    log::debug!("Horizon: baked far terrain {name}: {e}");
                    return None;
                }
            }
        }
        buckets.push_front((name, bucket));
        f(buckets.front_mut()?.1.as_mut()?)
    }
    fn get(&self, key: Key, count: usize) -> Option<Vec<Column>> {
        if !self.cold.possible(key) {
            return None;
        }
        let (offset, length, body) = self.with_bucket(key, false, |bucket| bucket.read(key))?;
        let columns = record::unpack(&key.bytes(), &body, count);
        if columns.is_none() {
            // A damaged key or payload is sampled again and the new
            // sample is kept in its place. Only the record that was read is forgotten, so a
            // fresher sample kept meanwhile stays.
            self.with_bucket(key, false, |bucket| {
                bucket.forget_if(key, offset, length);
                Some(())
            });
        }
        columns
    }
    fn put(&self, key: Key, columns: &[Column]) {
        if self.cold.possible(key)
            && self.with_bucket(key, false, |bucket| Some(bucket.index.contains_key(&key)))
                == Some(true)
        {
            return;
        }
        let Some(body) = record::pack(&key.bytes(), columns, flate2::Compression::default()) else {
            return;
        };
        let bytes = (4 + KEY_BYTES + body.len()) as u64;
        if bytes > self.limit.load(Ordering::Relaxed) {
            return;
        }
        let _permit = match self.budget.get() {
            Some(budget) => {
                let Some(permit) = budget.reserve(bytes, false) else {
                    return;
                };
                Some(permit)
            }
            None => None,
        };
        self.with_bucket(key, true, |bucket| {
            self.cold.mark(key);
            if !bucket.index.contains_key(&key)
                && bucket.end.saturating_add(bytes) <= self.limit.load(Ordering::Relaxed)
            {
                match bucket.append(key, &body) {
                    Ok(()) => {
                        self.size.fetch_add(bytes, Ordering::Relaxed);
                    }
                    Err(e) => log::warn!("Horizon: baking far terrain: {e}"),
                }
            }
            Some(())
        });
        if self.size.load(Ordering::Relaxed) > self.limit.load(Ordering::Relaxed) {
            self.sweep();
        }
    }
    /// The baked `LodSampler::grid` result, if any.
    pub fn grid(
        &self,
        approximate: bool,
        [x, z]: [i32; 2],
        stride: i32,
        side: usize,
    ) -> Option<Vec<Column>> {
        if side == 0 || side > 64 || stride <= 0 {
            return None;
        }
        let side16 = side as u16;
        self.get(
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side: side16,
            },
            side * side,
        )
    }
    pub fn put_grid(
        &self,
        approximate: bool,
        [x, z]: [i32; 2],
        stride: i32,
        side: usize,
        columns: &[Column],
    ) {
        // A short result means retry. Complete tiles of air are valid, and
        // sampling the same void again on each visit is expensive.
        let Ok(side) = u16::try_from(side) else {
            return;
        };
        if side == 0 || side > 64 || stride <= 0 || columns.len() != usize::from(side).pow(2) {
            return;
        }
        self.put(
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side,
            },
            columns,
        );
    }
}

fn shard(name: &str) -> usize {
    FxBuild::default().hash_one(name) as usize % SHARDS
}

pub(super) fn is_bucket(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".bin") else {
        return false;
    };
    let Some(stem) = stem.strip_prefix(['g', 'a']) else {
        return false;
    };
    let mut parts = stem.split('.');
    let Some((stride, side)) = parts.next().and_then(|s| s.split_once('x')) else {
        return false;
    };
    matches!(stride.parse::<i32>(), Ok(1..))
        && matches!(side.parse::<u16>(), Ok(1..=64))
        && (0..2).all(|_| parts.next().is_some_and(|p| p.parse::<i64>().is_ok()))
        && parts.next().is_none()
}

/// The bucket files of a folder: when each was last written, its name and size.
fn bucket_files(dir: &Path) -> Vec<(std::time::SystemTime, String, u64)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !is_bucket(&name) || !entry.file_type().ok()?.is_file() {
                return None;
            }
            let meta = fs::File::open(entry.path()).ok()?.metadata().ok()?;
            Some((
                meta.modified().unwrap_or(std::time::UNIX_EPOCH),
                name,
                meta.len(),
            ))
        })
        .collect()
}

/// What baked columns depend on: the game build, the level, the registries, the world's data packs
/// and `world`, what else the generator takes from the world (its seed and settings).
pub fn fingerprint(
    dimension: &Path,
    shape: LevelShape,
    block_states: usize,
    biomes: usize,
    world: &str,
) -> Option<String> {
    let build = super::cache::build_key(block_states, biomes);
    let dimensions = dimension
        .ancestors()
        .find(|at| at.file_name().is_some_and(|n| n == "dimensions"));
    let mut hash = Sha256::new();
    hash.update(world.as_bytes());
    if let Some(root) = dimensions {
        hash.update(
            dimension
                .strip_prefix(root)
                .ok()?
                .as_os_str()
                .as_encoded_bytes(),
        );
        hash.update(files_digest(&root.parent()?.join("datapacks"))?);
    }
    Some(format!(
        "horizon-lod-bake {FORMAT}\nbuild {build:016x}\nlevel {} {}\ninputs {:x}\n",
        shape.min_y,
        shape.height,
        hash.finalize()
    ))
}

/// Detect same-size replacements even if a pack manager preserved mtimes.
/// On unreadable or linked content, skip reuse rather than guessing a key.
fn files_digest(root: &Path) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    if root.is_symlink() {
        return None;
    }
    if !root.try_exists().ok()? {
        return Some(hash.finalize().into());
    }
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            } else {
                return None;
            }
        }
    }
    files.sort_unstable();
    let mut buffer = [0u8; 32 << 10];
    for path in files {
        let name = path.strip_prefix(root).ok()?.as_os_str().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        let mut file = fs::File::open(path).ok()?;
        let mut content = Sha256::new();
        loop {
            let n = file.read(&mut buffer).ok()?;
            if n == 0 {
                break;
            }
            content.update(&buffer[..n]);
        }
        hash.update(content.finalize());
    }
    Some(hash.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::super::{Span, Surface};
    use super::*;
    use horizon_world::registry::BlockStateId;
    fn sample(seed: i32) -> Column {
        Column {
            surface: Some(Surface {
                height: 70 + seed,
                state: BlockStateId(9),
                water: (seed % 2 == 0).then_some((80, BlockStateId(86))),
                biome: 3,
            }),
            spans: vec![
                Span {
                    min: -64,
                    max: (70 + seed) as i16,
                    state: BlockStateId(1),
                    biome: 3,
                    light: 0,
                },
                Span {
                    min: (70 + seed) as i16,
                    max: (80 + seed) as i16,
                    state: BlockStateId(86),
                    biome: 3,
                    light: 240,
                },
            ]
            .into(),
        }
    }
    #[test]
    fn columns_round_trip_and_survive_reopening() {
        let world = std::env::temp_dir().join(format!("horizon-lod-bake-{}", std::process::id()));
        let _ = fs::remove_dir_all(&world);
        let dimension = world.join("dimensions").join("minecraft").join("overworld");
        fs::create_dir_all(&dimension).unwrap();
        let grid: Vec<Column> = (0..256).map(sample).collect();
        let other: Vec<Column> = (1..257).map(sample).collect();
        let shape = LevelShape::OVERWORLD;
        {
            let bake =
                LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
            assert_eq!(bake.grid(false, [-64, 32], 4, 16), None);
            bake.put_grid(false, [-64, 32], 4, 16, &grid);
            // A second put of the same key is ignored, not appended.
            bake.put_grid(false, [-64, 32], 4, 16, &[sample(-1)]);
            assert_eq!(
                bake.grid(false, [-64, 32], 4, 16).as_deref(),
                Some(&grid[..])
            );
            // Reduced far detail's samples are kept apart from full ones.
            assert_eq!(bake.grid(true, [-64, 32], 4, 16), None);
            bake.put_grid(true, [-64, 32], 4, 16, &other);
            assert_eq!(
                bake.grid(true, [-64, 32], 4, 16).as_deref(),
                Some(&other[..])
            );
        }
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(
            bake.grid(false, [-64, 32], 4, 16).as_deref(),
            Some(&grid[..])
        );
        assert_eq!(bake.grid(false, [-64, 48], 4, 16), None);
        drop(bake);
        // A cut-off record (a crash mid-write) is dropped, the rest is kept:
        // (-128, 32) shares (-64, 32)'s bucket file.
        let key = Key::Grid {
            approximate: false,
            x: -64,
            z: 32,
            stride: 4,
            side: 16,
        };
        let file = dimension.join(FOLDER).join(key.file());
        let full = fs::metadata(&file).unwrap().len();
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        bake.put_grid(false, [-128, 32], 4, 16, &other);
        drop(bake);
        let f = fs::OpenOptions::new().write(true).open(&file).unwrap();
        f.set_len(fs::metadata(&file).unwrap().len() - 5).unwrap();
        drop(f);
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(bake.grid(false, [-128, 32], 4, 16), None);
        assert_eq!(
            bake.grid(false, [-64, 32], 4, 16).as_deref(),
            Some(&grid[..])
        );
        assert_eq!(fs::metadata(&file).unwrap().len(), full);
        drop(bake);
        // Another registry (or data pack, build or level shape) empties the folder.
        let bake = LodBake::open(&dimension, shape, 101, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(bake.grid(false, [-64, 32], 4, 16), None);
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }
    fn world(name: &str) -> (PathBuf, PathBuf) {
        let world = std::env::temp_dir().join(format!("horizon-lod-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&world);
        let dimension = world.join("dimensions").join("minecraft").join("overworld");
        fs::create_dir_all(&dimension).unwrap();
        (world, dimension)
    }

    #[test]
    fn misses_do_not_create_buckets_and_same_size_pack_edits_expire_both_caches() {
        let (world, _) = world("inputs");
        let dimension = world.join("dimensions/example/outer/islands");
        fs::create_dir_all(&dimension).unwrap();
        let pack = world.join("datapacks/pack.zip");
        fs::create_dir_all(pack.parent().unwrap()).unwrap();
        fs::write(&pack, b"aaaa").unwrap();
        let modified = pack.metadata().unwrap().modified().unwrap();
        let key = || fingerprint(&dimension, LevelShape::OVERWORLD, 100, 10, "settings").unwrap();
        let old = key();
        let input = (0..256).map(sample).collect::<Vec<Column>>();
        let dir = dimension.join(FOLDER);
        {
            let bake = LodBake::open_for(&dimension, old.clone(), DEFAULT_LIMIT).unwrap();
            for x in 0..300 {
                assert!(bake.grid(false, [x * 4096, 0], 32, 16).is_none());
            }
            assert!(bucket_files(&dir).is_empty());
            bake.put_grid(false, [0, 0], 32, 16, &input);
            let cache =
                super::super::cache::DiskCache::generated(dimension.join("detail"), Some(&old));
            cache.put(1, 1, input.as_slice().try_into().unwrap());
            assert!(cache.get(1, 1).is_some());
        }
        fs::write(dir.join("notes.bin"), b"unrelated").unwrap();
        fs::write(&pack, b"bbbb").unwrap();
        fs::File::options()
            .write(true)
            .open(pack)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let new = key();
        assert_ne!(new, old);
        let bake = LodBake::open_for(&dimension, new.clone(), DEFAULT_LIMIT).unwrap();
        let cache = super::super::cache::DiskCache::generated(dimension.join("detail"), Some(&new));
        assert!(bake.grid(false, [0, 0], 32, 16).is_none());
        assert!(cache.get(1, 1).is_none());
        assert_eq!(fs::read(dir.join("notes.bin")).unwrap(), b"unrelated");
        drop(bake);
        drop(cache);
        fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn threads_sharing_a_folder_do_not_overwrite_each_others_records() {
        let (world, dimension) = world("shared");
        let shape = LevelShape::OVERWORLD;
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        // The same folder asked for again (another sampler of the level) is the same instance.
        let again = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert!(Arc::ptr_eq(&bake, &again));
        // Tiles of one bucket file (neighbours), baked by several threads at once.
        let tiles: Vec<(i32, Vec<Column>)> = (0..64)
            .map(|n| (n * 16, (n..n + 256).map(sample).collect()))
            .collect();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let (bake, tiles) = (&bake, &tiles);
                scope.spawn(move || {
                    for (x, grid) in tiles.iter().skip(thread).step_by(4) {
                        bake.put_grid(false, [*x, 0], 1, 16, grid);
                    }
                });
            }
        });
        drop((bake, again));
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        for (x, grid) in &tiles {
            assert_eq!(
                bake.grid(false, [*x, 0], 1, 16).as_deref(),
                Some(&grid[..]),
                "tile {x}"
            );
        }
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn a_damaged_record_is_forgotten_and_the_sample_that_replaces_it_is_kept() {
        let (world, dimension) = world("damaged");
        let shape = LevelShape::OVERWORLD;
        let grid: Vec<Column> = (0..256).map(sample).collect();
        let newer: Vec<Column> = (5..261).map(sample).collect();
        let key = Key::Grid {
            approximate: false,
            x: 0,
            z: 0,
            stride: 1,
            side: 16,
        };
        let file = dimension.join(FOLDER).join(key.file());
        {
            let bake =
                LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
            bake.put_grid(false, [0, 0], 1, 16, &grid);
        }
        // A byte in the middle of the deflated columns changes.
        let mut bytes = fs::read(&file).unwrap();
        let at = 4 + KEY_BYTES + (bytes.len() - 4 - KEY_BYTES) / 2;
        bytes[at] ^= 0x5a;
        fs::write(&file, bytes).unwrap();
        {
            let bake =
                LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
            assert_eq!(bake.grid(false, [0, 0], 1, 16), None);
            bake.put_grid(false, [0, 0], 1, 16, &newer);
            assert_eq!(bake.grid(false, [0, 0], 1, 16).as_deref(), Some(&newer[..]));
        }
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(bake.grid(false, [0, 0], 1, 16).as_deref(), Some(&newer[..]));
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn older_bucket_coordinates_are_retired_without_serving_them_as_current() {
        let (world, dimension) = world("old-width");
        let dir = dimension.join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(FINGERPRINT), b"horizon-lod-bake 7\n").unwrap();
        // Tile x=-9 was in bucket -2 for the original layout.
        let legacy = dir.join("g1x16.-2.0.bin");
        let key = Key::Grid {
            approximate: false,
            x: -144,
            z: 0,
            stride: 1,
            side: 16,
        };
        let grid: Vec<_> = (0..256).map(sample).collect();
        let mut file = fs::File::create(&legacy).unwrap();
        let bytes = record::pack(&key.bytes(), &grid, flate2::Compression::default()).unwrap();
        file.write_all(&(bytes.len() as u32 + 15).to_le_bytes())
            .unwrap();
        file.write_all(&key.bytes()).unwrap();
        file.write_all(&bytes).unwrap();
        drop(file);
        let bake = LodBake::open(
            &dimension,
            LevelShape::OVERWORLD,
            1,
            1,
            String::new,
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert!(!legacy.exists());
        assert!(bake.grid(false, [-144, 0], 1, 16).is_none());
        bake.put_grid(false, [-144, 0], 1, 16, &grid);
        assert_eq!(bake.grid(false, [-144, 0], 1, 16).as_ref(), Some(&grid));
        drop(bake);
        fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn unknown_marker_or_unrelated_named_bucket_is_left_intact() {
        let (world, dimension) = world("unknown-marker");
        let dir = dimension.join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join(FINGERPRINT);
        let foreign = dir.join("g1x16.0.0.bin");
        let open =
            |limit| LodBake::open(&dimension, LevelShape::OVERWORLD, 1, 1, String::new, limit);
        let future = format!("horizon-lod-bake {}\n", FORMAT + 1);
        fs::write(&marker, &future).unwrap();
        fs::write(&foreign, b"an unrelated file with a bucket name").unwrap();
        assert!(open(DEFAULT_LIMIT).is_none());
        assert_eq!(fs::read_to_string(&marker).unwrap(), future);
        fs::remove_file(marker).unwrap();
        let active = open(DEFAULT_LIMIT).unwrap();
        let grid: Vec<_> = (0..256).map(sample).collect();
        active.put_grid(false, [0, 0], 1, 16, &grid);
        assert!(active.grid(false, [0, 0], 1, 16).is_none());
        drop(open(1));
        assert_eq!(
            fs::read(foreign).unwrap(),
            b"an unrelated file with a bucket name"
        );
        drop(active);
        fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn one_bucket_cannot_exceed_a_tiny_limit() {
        let (world, dimension) = world("one-bucket");
        let open = |limit| {
            LodBake::open(&dimension, LevelShape::OVERWORLD, 4, 10, String::new, limit).unwrap()
        };
        let grid: Vec<_> = (0..256).map(sample).collect();
        let bake = open(u64::MAX);
        bake.put_grid(false, [0, 0], 32, 16, &grid);
        let current = bake.size.load(Ordering::Relaxed);
        assert!(current > 1);
        let limited = open(current);
        limited.put_grid(false, [512, 0], 32, 16, &grid);
        let bytes = || {
            bucket_files(&dimension.join(FOLDER))
                .iter()
                .map(|x| x.2)
                .sum::<u64>()
        };
        assert_eq!(bytes(), current);
        assert_eq!(limited.grid(false, [0, 0], 32, 16).unwrap(), grid);
        let _smaller = open(current - 1);
        assert_eq!(bytes(), 0);
        let _ = fs::remove_dir_all(world);
    }

    #[test]
    fn past_its_limit_the_bucket_files_written_longest_ago_go() {
        let (world, dimension) = world("limit");
        let shape = LevelShape::OVERWORLD;
        let folder = dimension.join(FOLDER);
        let one = |n: i32| -> Vec<Column> { (n..n + 256).map(sample).collect() };
        // Each sample is in a separate bucket.
        let x = |n: i32| n * 32 * 16 * GRID_BUCKET;
        // What a file of one tile weighs.
        let tile_bytes = {
            let bake = LodBake::open(&dimension, shape, 100, 10, String::new, u64::MAX).unwrap();
            bake.put_grid(false, [x(0), 0], 32, 16, &one(0));
            fs::metadata(
                folder.join(
                    Key::Grid {
                        approximate: false,
                        x: x(0),
                        z: 0,
                        stride: 32,
                        side: 16,
                    }
                    .file(),
                ),
            )
            .unwrap()
            .len()
        };
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, tile_bytes * 4).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
        let first = Key::Grid {
            approximate: false,
            x: x(0),
            z: 0,
            stride: 32,
            side: 16,
        };
        fs::File::options()
            .write(true)
            .open(folder.join(first.file()))
            .unwrap()
            .set_modified(old - std::time::Duration::from_secs(100))
            .unwrap();
        for n in 1..8 {
            bake.put_grid(false, [x(n), 0], 32, 16, &one(n));
            // Written longest ago first: file n a while before file n + 1.
            let key = Key::Grid {
                approximate: false,
                x: x(n),
                z: 0,
                stride: 32,
                side: 16,
            };
            let when = old + std::time::Duration::from_secs(n as u64 * 100);
            let _ = fs::File::options()
                .write(true)
                .open(folder.join(key.file()))
                .unwrap()
                .set_modified(when);
        }
        // The newest is the one that was written last, whatever the clock says of the others.
        bake.put_grid(false, [x(8), 0], 32, 16, &one(8));
        let weight: u64 = bucket_files(&folder).iter().map(|(_, _, len)| len).sum();
        assert!(
            weight <= tile_bytes * 4,
            "{weight} bytes held to {}",
            tile_bytes * 4
        );
        assert_eq!(
            bake.grid(false, [x(8), 0], 32, 16).as_deref(),
            Some(&one(8)[..])
        );
        assert_eq!(bake.grid(false, [x(0), 0], 32, 16), None);
        assert_eq!(bake.grid(false, [x(1), 0], 32, 16), None);
        // Gone, and baked again when asked for again.
        bake.put_grid(false, [x(0), 0], 32, 16, &one(0));
        assert_eq!(
            bake.grid(false, [x(0), 0], 32, 16).as_deref(),
            Some(&one(0)[..])
        );
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn a_limit_of_nothing_bakes_nothing() {
        let (world, dimension) = world("none");
        assert!(LodBake::open(&dimension, LevelShape::OVERWORLD, 1, 1, String::new, 0).is_none());
        assert!(!dimension.join(FOLDER).exists());
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn another_seed_or_world_setting_empties_the_folder() {
        let (world, dimension) = world("seed");
        let shape = LevelShape::OVERWORLD;
        let grid: Vec<Column> = (0..256).map(sample).collect();
        {
            let bake = LodBake::open(
                &dimension,
                shape,
                100,
                10,
                || "seed 1".into(),
                DEFAULT_LIMIT,
            )
            .unwrap();
            bake.put_grid(false, [0, 0], 4, 16, &grid);
        }
        {
            let bake = LodBake::open(
                &dimension,
                shape,
                100,
                10,
                || "seed 1".into(),
                DEFAULT_LIMIT,
            )
            .unwrap();
            assert_eq!(bake.grid(false, [0, 0], 4, 16).as_deref(), Some(&grid[..]));
        }
        let bake = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 2".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert_eq!(bake.grid(false, [0, 0], 4, 16), None);
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn a_live_folder_is_not_served_to_a_changed_fingerprint() {
        let (world, dimension) = world("overlap");
        let shape = LevelShape::OVERWORLD;
        let grid: Vec<Column> = (0..256).map(sample).collect();
        let bake = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 1".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        bake.put_grid(false, [0, 0], 4, 16, &grid);
        // While the first holders live, a changed seed gets no bake of the old one's
        // records instead of the shared instance (and the folder is not emptied under them).
        let changed = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 2".into(),
            DEFAULT_LIMIT,
        );
        assert!(changed.is_none());
        let again = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 1".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert!(Arc::ptr_eq(&bake, &again));
        drop((bake, again));
        // Once no holder is left, the new fingerprint empties the folder as usual.
        let bake = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 2".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert_eq!(bake.grid(false, [0, 0], 4, 16), None);
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn failed_samples_are_not_baked_but_a_complete_void_tile_survives_restart() {
        let world = std::env::temp_dir().join(format!("horizon-lod-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&world);
        let dimension = world.join("dimensions").join("minecraft").join("overworld");
        fs::create_dir_all(&dimension).unwrap();
        let bake = LodBake::open(
            &dimension,
            LevelShape::OVERWORLD,
            1,
            1,
            String::new,
            DEFAULT_LIMIT,
        )
        .unwrap();
        bake.put_grid(false, [0, 0], 16, 16, &[]);
        bake.put_grid(false, [0, 0], 16, 16, &vec![sample(1); 255]);
        assert_eq!(bake.grid(false, [0, 0], 16, 16), None);
        let void = vec![Column::default(); 256];
        bake.put_grid(false, [0, 0], 16, 16, &void);
        drop(bake);
        let bake = LodBake::open(
            &dimension,
            LevelShape::OVERWORLD,
            1,
            1,
            String::new,
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert_eq!(bake.grid(false, [0, 0], 16, 16), Some(void));
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }
}
