//! An allowance shared by the regenerable stores of a single world. This is
//! independent of the per-dimension bake limit. No multiplayer observation,
//! vanilla chunk, or other data file is a reclamation candidate.
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant, SystemTime},
};

pub const DEFAULT_TOTAL: u64 = 1 << 30;
const RECHECK: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(5);
static OPEN: Mutex<Vec<Weak<Budget>>> = Mutex::new(Vec::new());

/// The engine's caller supplies the existing world-save free-space check.
pub struct Budget {
    root: PathBuf,
    limit: u64,
    free: fn(&Path) -> u64,
    floor: u64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    used: Option<u64>,
    reserved: u64,
    remaining: u64,
    checked: Option<Instant>,
    blocked: Option<Instant>,
}

/// Keep in-flight appends and the second copy during compaction inside the
/// budget even when unrelated workers finish out of order.
pub(super) struct Permit<'a> {
    budget: &'a Budget,
    bytes: u64,
    temporary: bool,
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.budget.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved -= self.bytes;
        if !self.temporary
            && let Some(used) = &mut state.used
        {
            *used = used.saturating_add(self.bytes);
        }
    }
}

impl Budget {
    pub fn open(dimension: &Path, limit: u64, free: fn(&Path) -> u64, floor: u64) -> Arc<Self> {
        let root = dimension
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == "dimensions"))
            .unwrap_or(dimension);
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|weak| weak.strong_count() != 0);
        if let Some(b) = open
            .iter()
            .filter_map(Weak::upgrade)
            .find(|b| b.root == root)
        {
            return b;
        }
        let budget = Arc::new(Self {
            root,
            limit,
            free,
            floor,
            state: Mutex::default(),
        });
        open.push(Arc::downgrade(&budget));
        budget
    }

    pub(super) fn reserve(&self, bytes: u64, temporary: bool) -> Option<Permit<'_>> {
        if bytes > self.limit {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        let now = Instant::now();
        if state.blocked.is_some_and(|until| now < until) {
            return None;
        }
        if state
            .checked
            .is_none_or(|checked| now.duration_since(checked) >= RECHECK)
            || state.remaining < bytes
        {
            state.remaining = (self.free)(&self.root)
                .saturating_sub(self.floor)
                .saturating_sub(state.reserved);
            state.checked = Some(now);
        }
        if state.remaining < bytes {
            state.blocked = Some(now + RETRY);
            return None;
        }
        let pending = state.reserved.saturating_add(bytes);
        if state
            .used
            .is_none_or(|used| used.saturating_add(pending) > self.limit)
        {
            // Rare slow path on a far worker, never on a frame. Recounting
            // also credits independent compactions and per-level evictions.
            state.used = self.reclaim(pending).ok();
            if state
                .used
                .is_none_or(|used| used.saturating_add(pending) > self.limit)
            {
                state.blocked = Some(now + RETRY);
                return None;
            }
        }
        state.remaining -= bytes;
        state.reserved = pending;
        Some(Permit {
            budget: self,
            bytes,
            temporary,
        })
    }

    fn reclaim(&self, pending: u64) -> io::Result<u64> {
        let mut files = Vec::new();
        let mut used = inventory(&self.root, &mut files)?;
        if used.saturating_add(pending) <= self.limit {
            return Ok(used);
        }
        super::bake::release_idle(self);
        super::cache::release_idle(self);
        // Prefer keeping recent work and baked skyline grids on ties.
        files.sort_unstable_by_key(|f| (f.modified, f.grid));
        let target = (self.limit - self.limit / 10).min(self.limit.saturating_sub(pending));
        for item in files {
            if used <= target {
                break;
            }
            // An open or concurrently changed file stays. A failed deletion
            // is never counted as recovered space.
            let Ok(mut file) = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&item.path)
            else {
                continue;
            };
            if file.try_lock().is_ok()
                && file.metadata().is_ok_and(|m| {
                    m.len() == item.bytes && m.modified().ok() == Some(item.modified)
                })
                && (if item.grid {
                    super::bake::known_bucket(&mut file, &item.path)
                } else {
                    super::cache::known_region(&mut file)
                })
                && fs::remove_file(item.path).is_ok()
            {
                used = used.saturating_sub(item.bytes);
            }
        }
        Ok(used)
    }
}

struct Item {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
    grid: bool,
}

/// Walk dimension names, including multi-component names. Never walk chunk
/// directories, datapacks or links. Count legacy files but do not delete them.
fn inventory(root: &Path, files: &mut Vec<Item>) -> io::Result<u64> {
    let mut bytes = 0u64;
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if name == "horizon_lod" {
                bytes = bytes.saturating_add(collect(&entry.path(), true, files)?);
            } else if name == "data" {
                for sub in [
                    "horizon_far_summaries",
                    "horizon_far_terrain",
                    "horizon_far_footprints",
                ] {
                    let path = entry.path().join(sub);
                    if path.try_exists()? && !path.is_symlink() {
                        bytes = bytes.saturating_add(collect(&path, false, files)?);
                    }
                }
            } else if root.file_name().is_some_and(|n| n == "dimensions")
                && !matches!(
                    name.to_str(),
                    Some("region" | "poi" | "entities" | "server-terrain")
                )
            {
                stack.push(entry.path());
            }
        }
    }
    Ok(bytes)
}

fn collect(dir: &Path, grid: bool, files: &mut Vec<Item>) -> io::Result<u64> {
    let mut bytes = 0u64;
    let supported = !grid || matches!(super::bake::read_marker(dir), Ok(Some(_)));
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let recognized = if grid {
            super::bake::is_bucket(name)
        } else {
            name.strip_prefix("r.")
                .and_then(|s| s.strip_suffix(".hlod"))
                .and_then(|s| s.split_once('.'))
                .is_some_and(|(x, z)| x.parse::<i32>().is_ok() && z.parse::<i32>().is_ok())
        };
        if !recognized
            && !name.ends_with(".mca")
            && !name.ends_with(".hlod.new")
            && name != "fingerprint.txt"
        {
            continue;
        }
        // Windows directory entries can still report zero until an open
        // writer closes. Ask the handle for the current length and time.
        let meta = fs::File::open(entry.path())?.metadata()?;
        if recognized && supported {
            files.push(Item {
                path: entry.path(),
                bytes: meta.len(),
                modified: meta.modified()?,
                grid,
            });
        }
        bytes = bytes.saturating_add(meta.len());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::super::cache::SummaryCache;
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("lod-budget-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("dimensions/minecraft/overworld")).unwrap();
        root
    }

    #[test]
    fn competing_dimensions_keep_source_chunks_and_remote_history() {
        let root = fixture("many");
        let a = root.join("dimensions/minecraft/overworld");
        let b = root.join("dimensions/custom/system/planet");
        let dir = "data/horizon_far_summaries";
        let untouched = [
            a.join("region/r.1.2.mca"),
            a.join("server-terrain/r.1.2.hlod"),
            b.join(dir).join("r.3.4.mca"),
            b.join("horizon_lod/other.bin"),
        ];
        for path in &untouched {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"retain").unwrap();
        }
        let cap = 800;
        let first = Budget::open(&a, cap, |_| u64::MAX, 0);
        let second = Budget::open(&b, cap, |_| u64::MAX, 0);
        assert!(Arc::ptr_eq(&first, &second));
        let caches = [
            SummaryCache::new(a.join(dir), 1),
            SummaryCache::new(b.join(dir), 1),
        ];
        for c in &caches {
            c.set_budget(&first);
        }
        for i in 0_i32..48 {
            let cache = &caches[i as usize % 2];
            cache.write(i * 32, 0, 1, &i.to_le_bytes());
            assert_eq!(
                cache.read(i * 32, 0, 1, |b| Some(b.to_vec())).unwrap(),
                i.to_le_bytes()
            );
        }
        assert!(inventory(&first.root, &mut Vec::new()).unwrap() <= cap);
        assert!(caches[0].read(0, 0, 1, |_| Some(())).is_none());
        for path in untouched {
            assert_eq!(fs::read(path).unwrap(), b"retain");
        }
        drop(caches);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pressure_does_not_reclaim_foreign_or_future_records() {
        let root = fixture("foreign");
        let dim = root.join("dimensions/minecraft/overworld");
        let dir = dim.join("data/horizon_far_summaries");
        fs::create_dir_all(&dir).unwrap();
        let samples: [&[u8]; 3] = [
            b"unrelated content",
            b"HLOD\xff\xff\xff\xfffuture version",
            b"note",
        ];
        let store = SummaryCache::new(dir.clone(), 14);
        for (i, bytes) in samples.iter().enumerate() {
            fs::write(dir.join(format!("r.{i}.0.hlod")), bytes).unwrap();
            store.write(i as i32 * 32, 0, 1, b"current version");
        }
        drop(store);
        let budget = Budget::open(&dim, 1, |_| u64::MAX, 0);
        assert!(budget.reserve(1, false).is_none());
        for (i, bytes) in samples.iter().enumerate() {
            assert_eq!(fs::read(dir.join(format!("r.{i}.0.hlod"))).unwrap(), *bytes);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn blocked_and_in_flight_writes_preserve_save_headroom() {
        let root = fixture("space");
        let dim = root.join("dimensions/minecraft/overworld");
        let budget = Budget::open(&dim, 2000, |_| 1100, 1000);
        let temporary = budget.reserve(80, true).unwrap();
        assert!(budget.reserve(21, false).is_none());
        drop(temporary);
        assert!(budget.reserve(1, false).is_none(), "back off on low space");
        assert_eq!(budget.state.lock().unwrap().reserved, 0);
        assert_eq!(budget.state.lock().unwrap().used, Some(0));
        drop(budget);
        let disabled = Budget::open(&dim, 0, |_| u64::MAX, 0);
        let cache = SummaryCache::new(dim.join("data/horizon_far_summaries"), 0);
        cache.set_budget(&disabled);
        cache.write(0, 0, 40, b"data");
        assert!(!dim.join("data").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
