//! Reuse a tile's inner faces when another tile changes at its border.
//! A neighbouring column can open a cave through the whole tile. Compare
//! all columns *after* gap filling, including light and the outermost ring.
//! The reusable rectangle excludes the reach of corner shading and tint. Reconstruct
//! the original row order before the ordinary material sort and merge.
use super::{CELLS, FaceOrder, Faces, FilledSpans, Rect, Span, TileKey};
use std::{collections::VecDeque, sync::Mutex};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Style {
    pub smooth: bool,
    pub cutout: bool,
    pub inside: bool,
    pub blend: u8,
}

const SHARDS: usize = 16;
const BUDGET: usize = (32 << 20) / SHARDS;
const MAX_ENTRY: usize = BUDGET / 4;
const MIN_FACES: usize = 256;

type Face<L> = ((FaceOrder, L), Rect);

pub(super) struct Rows<L> {
    key: TileKey,
    style: Style,
    columns: Box<[Span]>,
    lengths: [u16; CELLS * CELLS],
    tint_sources: Box<[(u8, Span)]>,
    faces: Box<[Face<L>]>,
    ends: [usize; CELLS],
}

// Tint reads the original columns. A closed air pocket and a solid
// column can produce identical geometry but different biome samples.
// Only changed columns need a second record, tagged by cell index.
fn tint_sources<'a>(
    filled: &'a [FilledSpans<'_>],
    style: Style,
) -> impl Iterator<Item = (u8, Span)> + 'a {
    let sources = if style.blend == 0 { &[][..] } else { filled };
    sources.iter().enumerate().flat_map(move |(i, column)| {
        let raw = match column {
            FilledSpans::Owned(_, raw) => *raw,
            _ => &[],
        };
        raw.iter().map(move |&span| (i as u8, span))
    })
}

impl<L> Rows<L> {
    fn matches(&self, filled: &[FilledSpans<'_>], style: Style) -> bool {
        if self.style != style {
            return false;
        }
        let mut rest = self.columns.as_ref();
        for (v, len) in filled.iter().zip(&self.lengths) {
            let column = v.as_slice();
            if column.len() != usize::from(*len) || !rest.starts_with(column) {
                return false;
            }
            rest = &rest[column.len()..];
        }
        rest.is_empty() && tint_sources(filled, style).eq(self.tint_sources.iter().copied())
    }
    pub(super) fn row(&self, z: usize) -> &[Face<L>] {
        &self.faces[self.ends[z - 1]..self.ends[z]]
    }
    pub(super) fn len(&self) -> usize {
        self.faces.len()
    }
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + size_of_val(&*self.faces)
            + size_of_val(&*self.columns)
            + size_of_val(&*self.tint_sources)
            + 128
    }
}

struct Bucket<L> {
    bytes: usize,
    rows: VecDeque<Box<Rows<L>>>,
}

impl<L> Default for Bucket<L> {
    fn default() -> Self {
        Self {
            bytes: 0,
            rows: VecDeque::new(),
        }
    }
}

// One per immutable worker context, never shared across worlds, model
// reloads or mesh pools. Only the plain (no looks or shader pack) path.
pub struct Cache<L> {
    buckets: [Mutex<Bucket<L>>; SHARDS],
}

impl<L> Default for Cache<L> {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| Mutex::default()),
        }
    }
}

impl<L: Copy> Cache<L> {
    fn bucket(&self, k: TileKey) -> &Mutex<Bucket<L>> {
        let i =
            (k.x as usize).wrapping_mul(5) ^ (k.z as usize).wrapping_mul(11) ^ usize::from(k.level);
        &self.buckets[i & (SHARDS - 1)]
    }

    pub(in crate::lod) fn clear(&self) {
        for b in &self.buckets {
            if let Ok(mut bucket) = b.try_lock() {
                let old = std::mem::take(&mut *bucket);
                drop(bucket);
                drop(old);
            }
        }
    }

    pub(super) fn take(
        &self,
        key: TileKey,
        filled: &[FilledSpans<'_>],
        style: Style,
    ) -> Option<Box<Rows<L>>> {
        let mut bucket = self.bucket(key).try_lock().ok()?;
        let i = bucket.rows.iter().position(|r| r.key == key)?;
        let old = bucket.rows.remove(i)?;
        bucket.bytes -= old.bytes();
        drop(bucket);
        old.matches(filled, style).then_some(old)
    }

    pub(super) fn put(&self, rows: Box<Rows<L>>) {
        let Ok(mut bucket) = self.bucket(rows.key).try_lock() else {
            return;
        };
        bucket.bytes += rows.bytes();
        bucket.rows.push_back(rows);
        while bucket.bytes > BUDGET {
            let evicted = bucket.rows.pop_front().unwrap();
            bucket.bytes -= evicted.bytes();
        }
    }

    pub(super) fn remember(
        &self,
        key: TileKey,
        style: Style,
        filled: &[FilledSpans<'_>],
        faces: &Faces<L>,
        ranges: &[(usize, usize); CELLS],
    ) {
        let count = ranges.iter().map(|&(a, b)| b - a).sum::<usize>();
        if count < MIN_FACES || count > MAX_ENTRY / size_of::<Face<L>>() {
            return;
        }
        let spans: usize = filled.iter().map(|s| s.as_slice().len()).sum();
        let tint_bytes = tint_sources(filled, style).count() * size_of::<(u8, Span)>();
        if spans > usize::from(u16::MAX)
            || tint_bytes
                + count * size_of::<Face<L>>()
                + spans * size_of::<Span>()
                + size_of::<Rows<L>>()
                + 128
                > MAX_ENTRY
        {
            return;
        }
        let mut selected = Vec::with_capacity(count);
        let ends = std::array::from_fn(|i| {
            let (a, b) = ranges[i];
            selected.extend_from_slice(&faces[a..b]);
            selected.len()
        });
        let mut columns = Vec::with_capacity(spans);
        let lengths = std::array::from_fn(|i| {
            let c = filled[i].as_slice();
            columns.extend_from_slice(c);
            c.len() as u16
        });
        self.put(Box::new(Rows {
            key,
            style,
            lengths,
            tint_sources: tint_sources(filled, style).collect(),
            ends,
            columns: columns.into_boxed_slice(),
            faces: selected.into_boxed_slice(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::registry::BlockStateId;

    #[test]
    fn identical_filled_geometry_needs_the_original_biome_samples_for_reuse() {
        let stone = Span {
            state: BlockStateId(1),
            biome: 2,
            light: 0,
            min: 0,
            max: 12,
        };
        let raw = [Span { max: 4, ..stone }, Span { min: 8, ..stone }];
        let solid = [stone];
        let mut columns: Vec<_> = (0..CELLS * CELLS)
            .map(|_| FilledSpans::Borrowed(&solid))
            .collect();
        let i = 8 * CELLS + 10;
        columns[i] = FilledSpans::Owned(vec![stone].into(), &raw);
        for blend in [0, 2] {
            let style = Style {
                blend,
                ..Style::default()
            };
            let rows = Rows::<()> {
                key: TileKey {
                    x: 0,
                    z: 0,
                    level: 0,
                },
                style,
                columns: vec![stone; CELLS * CELLS].into_boxed_slice(),
                lengths: [1; CELLS * CELLS],
                tint_sources: tint_sources(&columns, style).collect(),
                faces: Box::default(),
                ends: [0; CELLS],
            };
            assert!(rows.matches(&columns, style));
            columns[i] = FilledSpans::Borrowed(&solid);
            assert_eq!(rows.matches(&columns, style), blend == 0);
            columns[i] = FilledSpans::Owned(vec![stone].into(), &raw);
        }
    }
}
