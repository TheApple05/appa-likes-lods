//! The two generated column caches share one checked, bounded record.
//! The checksum covers both the lookup key and the compressed body, so
//! damaged coordinates cannot silently move a valid tile to another key.
use super::{Column, Span, Spans, Surface};
use flate2::{Compress, Compression, Crc, Decompress, FlushCompress, FlushDecompress, Status};
use horizon_world::registry::BlockStateId;
use std::cell::RefCell;

pub(super) const MAX_RECORD: usize = 4 << 20;
const MAX_RAW: usize = 16 << 20;
const MAX_SPANS: usize = 4096;

thread_local! {
    // Only the codec workspaces live across records. A large tile cannot
    // pin its uncompressed columns or a growing output buffer here.
    static INFLATER: RefCell<Decompress> = RefCell::new(Decompress::new(false));
    static DEFLATER: RefCell<Option<(Compression, Compress)>> = const { RefCell::new(None) };
}

fn checksum(key: &[u8], body: &[u8]) -> [u8; 4] {
    let mut crc = Crc::new();
    crc.update(key);
    crc.update(body);
    crc.sum().to_le_bytes()
}

pub(super) fn pack(key: &[u8], columns: &[Column], compression: Compression) -> Option<Vec<u8>> {
    pack_raw(key, &encode(columns)?, compression)
}

pub(super) fn pack_raw(key: &[u8], raw: &[u8], compression: Compression) -> Option<Vec<u8>> {
    if raw.len() > MAX_RAW {
        return None;
    }
    let mut body = Vec::with_capacity((raw.len() + 128).min(MAX_RECORD));
    DEFLATER.with_borrow_mut(|slot| {
        let encoder = match slot {
            Some((level, encoder)) if *level == compression => {
                encoder.reset();
                encoder
            }
            _ => {
                &mut slot
                    .insert((compression, Compress::new(compression, false)))
                    .1
            }
        };
        loop {
            let pos = encoder.total_in() as usize;
            let old = body.len();
            let status = encoder
                .compress_vec(&raw[pos..], &mut body, FlushCompress::Finish)
                .ok()?;
            if body.len() + 4 > MAX_RECORD {
                return None;
            }
            if status == Status::StreamEnd {
                return (encoder.total_in() as usize == raw.len()).then_some(());
            }
            if old == body.len() && pos == encoder.total_in() as usize {
                return None;
            }
            if body.len() == body.capacity() {
                body.reserve_exact(body.len().min(MAX_RECORD - body.len()));
            }
        }
    })?;
    let check = checksum(key, &body);
    body.extend_from_slice(&check);
    Some(body)
}

pub(super) fn unpack(key: &[u8], bytes: &[u8], count: usize) -> Option<Vec<Column>> {
    if count == 0 || count > 64 * 64 {
        return None;
    }
    let limit = (32 + count * (24 + 24 * MAX_SPANS)).min(MAX_RAW);
    decode(&unpack_raw(key, bytes, limit)?, count)
}

pub(super) fn checked_body<'a>(key: &[u8], bytes: &'a [u8]) -> Option<&'a [u8]> {
    if bytes.len() > MAX_RECORD {
        return None;
    }
    let (body, check) = bytes.split_last_chunk::<4>()?;
    (*check == checksum(key, body)).then_some(body)
}

pub(super) fn unpack_raw(key: &[u8], bytes: &[u8], limit: usize) -> Option<Vec<u8>> {
    if limit > MAX_RAW {
        return None;
    }
    let body = checked_body(key, bytes)?;
    let ceiling = limit + 1;
    let mut raw = Vec::with_capacity((body.len() * 4).clamp(256, 64 << 10).min(ceiling));
    INFLATER.with_borrow_mut(|decoder| {
        decoder.reset(false);
        loop {
            let pos = decoder.total_in() as usize;
            let old = raw.len();
            let status = decoder
                .decompress_vec(&body[pos..], &mut raw, FlushDecompress::None)
                .ok()?;
            if raw.len() > limit {
                return None;
            }
            // A valid checksum alone cannot make a truncated stream or
            // a stream followed by unrelated bytes a complete record.
            if status == Status::StreamEnd {
                return (decoder.total_in() as usize == body.len()).then_some(raw);
            }
            if old == raw.len() && pos == decoder.total_in() as usize {
                return None;
            }
            if raw.len() == raw.capacity() {
                raw.reserve_exact(raw.len().min(ceiling - raw.len()));
            }
        }
    })
}

const MAX_MATERIALS: usize = 1 << 16;
const MAX_RUNS: usize = MAX_RAW / 12;

fn write(out: &mut Vec<u8>, mut n: u32) {
    while n >= 128 {
        out.push((n as u8) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn signed(out: &mut Vec<u8>, n: i32) {
    write(out, ((n << 1) ^ (n >> 31)) as u32);
}

#[inline]
fn read(raw: &mut &[u8]) -> Option<u32> {
    let (&first, rest) = raw.split_first()?;
    *raw = rest;
    if first < 128 {
        return Some(u32::from(first));
    }
    read_tail(raw, u32::from(first & 127))
}

#[inline(never)]
fn read_tail(raw: &mut &[u8], mut n: u32) -> Option<u32> {
    for shift in (7..35).step_by(7) {
        let (&byte, tail) = raw.split_first()?;
        *raw = tail;
        if shift == 28 && byte > 15 {
            return None;
        }
        n |= u32::from(byte & 127) << shift;
        if byte < 128 {
            return Some(n);
        }
    }
    None
}
fn delta(raw: &mut &[u8]) -> Option<i32> {
    let n = read(raw)?;
    Some((n >> 1) as i32 ^ -((n & 1) as i32))
}

/// Keep material indices together, separate from height deltas. Most
/// surface samples are already present in a span. An index from the top
/// preserves them exactly, even with a crown above the ground. Explicit
/// values cover samples with no matching span and independent water faces.
pub(super) fn encode(columns: &[Column]) -> Option<Vec<u8>> {
    let count = columns.len();
    if !(1..=4096).contains(&count) {
        return None;
    }
    let mut runs = 0;
    for column in columns {
        let len = column.spans.len();
        if len > MAX_SPANS {
            return None;
        }
        runs += len;
    }
    if runs > MAX_RUNS {
        return None;
    }
    // Decorated terrain can have dozens of layers per column. A change
    // in light need not duplicate a material in the palette. Preserve
    // arbitrary light values on the original path when either channel
    // has sub-level precision.
    let separate = columns
        .iter()
        .flat_map(|c| &c.spans)
        .all(|s| s.light & 0x0f0f == 0);
    // One full chunk or its 8x8, 4x4, 2x2 and 1x1 reductions.
    if matches!(count, 256 | 85)
        && runs >= 4 * count
        && separate
        && let Some(bytes) = encode_columns::<true>(columns, runs, true)
    {
        return Some(bytes);
    }
    encode_columns::<false>(columns, runs, separate)
}

// Dense columns often change at the same heights as their neighbours.
// One byte per column records the ends in an eight-block band. Adjacent
// columns' bytes stay together. Index zero marks an air gap. A gap ends
// immediately before the first solid block, so no run count is required.
// Keep arbitrary dimensions, palettes and nonmonotone inputs lossless
// through the general layout when they do not fit the band representation.
const BAND_BOTTOM: i32 = -64;
const BAND_TOP: i32 = 320;
const BAND_ROWS: usize = ((BAND_TOP - BAND_BOTTOM) / 8) as usize;

fn encode_columns<const BANDS: bool>(
    columns: &[Column],
    runs: usize,
    separate: bool,
) -> Option<Vec<u8>> {
    use crate::fast_hash::FxHashMap;
    let count = columns.len();
    let mut out = Vec::with_capacity(count * 8 + runs * 3);
    write(&mut out, count as u32);
    if runs == 0 && columns.iter().all(|c| c.surface.is_none()) {
        out.push(0);
        return Some(out);
    }
    out.push(if BANDS {
        3
    } else if separate {
        2
    } else {
        1
    });
    let mut ids = FxHashMap::default();
    ids.reserve(runs.min(64));
    let mut materials = Vec::with_capacity(128);
    let stream = if separate { runs } else { 0 };
    let mut indices = Vec::with_capacity(if BANDS { runs + runs / 4 } else { stream });
    let mut lights = Vec::with_capacity(stream);
    let mut header = Vec::with_capacity(count * 2 + (runs - stream));
    let mut heights = if BANDS {
        vec![0u8; count * BAND_ROWS]
    } else {
        Vec::with_capacity(count * 3 + runs + runs / 4)
    };
    let mut highest = BAND_BOTTOM;
    let mut surfaces = Vec::with_capacity(count);
    let mut previous = 0_i32;
    for (column, col) in columns.iter().enumerate() {
        if !BANDS {
            write(&mut header, col.spans.len() as u32);
        }
        let tag = match col.surface {
            None => 0,
            Some(s) => {
                let index = col.spans.iter().rev().position(|v| {
                    i32::from(v.max) == s.height && v.state == s.state && v.biome == s.biome
                });
                let code = if let Some(i) = index {
                    2 + i as u32
                } else {
                    signed(&mut surfaces, s.height.wrapping_sub(previous));
                    write(&mut surfaces, s.state.0);
                    write(&mut surfaces, u32::from(s.biome));
                    1
                };
                previous = s.height;
                if let Some((y, state)) = s.water {
                    signed(&mut surfaces, y.wrapping_sub(s.height));
                    write(&mut surfaces, state.0);
                }
                (code << 1) | u32::from(s.water.is_some())
            }
        };
        write(&mut header, tag);
        let mut end = if BANDS { BAND_BOTTOM } else { 0 };
        for span in col.spans.iter() {
            if span.min >= span.max {
                return None;
            }
            let gap = i32::from(span.min) - end;
            if BANDS {
                if gap < 0 || i32::from(span.max) > BAND_TOP {
                    return None;
                }
                let mut mark = |y: i16| {
                    let bit = (i32::from(y) - BAND_BOTTOM - 1) as usize;
                    heights[(bit >> 3) * count + column] |= 1u8 << (bit & 7);
                };
                if gap != 0 {
                    mark(span.min);
                    indices.push(0);
                }
                mark(span.max);
            } else {
                // A positive length implies a contiguous run. Zero is the
                // escape for a signed gap (including the first Y) and length.
                if !separate || gap != 0 {
                    if separate {
                        heights.push(0);
                    }
                    signed(&mut heights, gap);
                }
                write(
                    &mut heights,
                    (i32::from(span.max) - i32::from(span.min)) as u32,
                );
            }
            end = i32::from(span.max);
            let key = u64::from(span.state.0)
                | (u64::from(span.biome) << 32)
                | (u64::from(if separate { 0 } else { span.light }) << 48);
            let next = ids.len() as u32;
            let id = *ids.entry(key).or_insert_with(|| {
                write(&mut materials, span.state.0);
                write(&mut materials, u32::from(span.biome));
                if !separate {
                    write(&mut materials, u32::from(span.light));
                }
                next
            });
            if id as usize >= MAX_MATERIALS {
                return None;
            }
            if separate {
                if BANDS {
                    indices.push(u8::try_from(id + 1).ok()?);
                } else {
                    write(&mut indices, id);
                }
                lights.push((span.light >> 8) as u8 | (span.light as u8 >> 4));
            } else {
                write(&mut header, id);
            }
        }
        highest = highest.max(end);
    }
    if BANDS {
        heights.truncate(((highest - BAND_BOTTOM) as usize).div_ceil(8) * count);
    }
    write(&mut out, ids.len() as u32);
    out.extend_from_slice(&materials);
    write(&mut out, header.len() as u32);
    write(&mut out, heights.len() as u32);
    if separate {
        write(&mut out, indices.len() as u32);
        write(&mut out, lights.len() as u32);
    }
    out.extend_from_slice(&header);
    out.extend_from_slice(&heights);
    out.extend_from_slice(&indices);
    out.extend_from_slice(&lights);
    out.extend_from_slice(&surfaces);
    Some(out)
}

/// The two formats get independent inner loops. Older records store
/// palette indices in the header and lights in the palette. For current
/// records each run consumes its own light byte.
fn decode_runs<const SEPARATE: bool>(
    len: usize,
    palette: &[(BlockStateId, u16, u16)],
    heights: &mut &[u8],
    indices: &mut &[u8],
    lights: &mut &[u8],
) -> Option<Spans> {
    let mut spans = Spans::with_capacity(len);
    let mut end = 0_i32;
    for _ in 0..len {
        let contiguous = if SEPARATE { read(heights)? } else { 0 };
        let (min, extent) = if contiguous == 0 {
            (end.checked_add(delta(heights)?)?, read(heights)?)
        } else {
            (end, contiguous)
        };
        if extent == 0 {
            return None;
        }
        end = min.checked_add(i32::try_from(extent).ok()?)?;
        let index = read(indices)?;
        let (state, biome, mut light) = *palette.get(index as usize)?;
        if SEPARATE {
            let (&levels, rest) = lights.split_first()?;
            *lights = rest;
            light = u16::from(levels & 0xf0) << 8 | u16::from(levels & 15) << 4;
        }
        spans.push(Span {
            min: i16::try_from(min).ok()?,
            max: i16::try_from(end).ok()?,
            state,
            biome,
            light,
        });
    }
    Some(spans)
}

fn decode_bands<const WIDTH: usize>(
    column: usize,
    palette: &[(BlockStateId, u16, u16)],
    heights: &[u8],
    indices: &mut &[u8],
    lights: &mut &[u8],
) -> Option<Spans> {
    // Gather eight adjacent bands per word. The final rows can be partial.
    if column >= WIDTH {
        return None;
    }
    let mut mask = [0u64; BAND_ROWS / 8];
    let rows = heights.as_chunks::<WIDTH>().0;
    let (words, tail) = rows.as_chunks::<8>();
    for (target, word) in mask.iter_mut().zip(words) {
        *target = u64::from_le_bytes(std::array::from_fn(|i| word[i][column]));
    }
    if !tail.is_empty() {
        mask[words.len()] = tail
            .iter()
            .rev()
            .fold(0, |word, row| (word << 8) | u64::from(row[column]));
    }
    let count = mask.iter().map(|b| b.count_ones()).sum::<u32>() as usize;
    let (symbols, rest) = indices.split_at_checked(count)?;
    *indices = rest;
    let mut symbols = symbols.iter();
    let mut spans = Spans::with_capacity(count);
    let mut end = BAND_BOTTOM;
    let mut gap = false;
    for (i, mut bits) in mask.into_iter().enumerate() {
        while bits != 0 {
            let min = end;
            end = BAND_BOTTOM + 1 + (i * 64) as i32 + bits.trailing_zeros() as i32;
            bits &= bits - 1;
            let index = *symbols.next()?;
            if index == 0 {
                if gap {
                    return None;
                }
                gap = true;
                continue;
            }
            gap = false;
            let (state, biome, _) = *palette.get(usize::from(index - 1))?;
            let (&levels, tail) = lights.split_first()?;
            *lights = tail;
            let light = u16::from(levels & 0xf0) << 8 | u16::from(levels & 15) << 4;
            spans.push(Span {
                min: min as i16,
                max: end as i16,
                state,
                biome,
                light,
            });
        }
    }
    (!gap).then_some(spans)
}

pub(super) fn decode(mut raw: &[u8], count: usize) -> Option<Vec<Column>> {
    if read(&mut raw)? as usize != count || !(1..=4096).contains(&count) {
        return None;
    }
    let (&kind, tail) = raw.split_first()?;
    match kind {
        0 if tail.is_empty() => return Some(vec![Column::default(); count]),
        1 | 2 => raw = tail,
        3 if matches!(count, 256 | 85) => raw = tail,
        _ => return None,
    }
    let separate = kind >= 2;
    let bands = kind == 3;
    let n = read(&mut raw)? as usize;
    if (bands && !(1..=255).contains(&n))
        || n > MAX_MATERIALS
        || n > raw.len() / if separate { 2 } else { 3 }
    {
        return None;
    }
    let mut palette = Vec::with_capacity(n);
    for _ in 0..n {
        palette.push((
            BlockStateId(read(&mut raw)?),
            u16::try_from(read(&mut raw)?).ok()?,
            if separate {
                0
            } else {
                u16::try_from(read(&mut raw)?).ok()?
            },
        ));
    }
    let h = read(&mut raw)? as usize;
    let v = read(&mut raw)? as usize;
    let (i, l) = if separate {
        (read(&mut raw)? as usize, read(&mut raw)? as usize)
    } else {
        (0, 0)
    };
    if l > MAX_RUNS
        || i < l
        || (bands
            && (v == 0 || !v.is_multiple_of(count) || v > count * BAND_ROWS || i > v * 8 || l == 0))
    {
        return None;
    }
    let (mut header, rest) = raw.split_at_checked(h)?;
    let (mut heights, rest) = rest.split_at_checked(v)?;
    if bands && heights[v - count..].iter().all(|&byte| byte == 0) {
        return None;
    }
    let (mut indices, rest) = rest.split_at_checked(i)?;
    let (mut lights, mut surfaces) = rest.split_at_checked(l)?;
    let mut previous = 0_i32;
    let mut runs = 0;
    let mut out = Vec::with_capacity(count);
    for column in 0..count {
        let len = if bands {
            0
        } else {
            read(&mut header)? as usize
        };
        let tag = read(&mut header)?;
        if len > MAX_SPANS
            || (separate && (len > lights.len() || len > indices.len() || len > heights.len()))
            || (!separate && (len > header.len() || len > heights.len() / 2))
        {
            return None;
        }
        runs += len;
        if runs > MAX_RUNS {
            return None;
        }
        let spans = if bands {
            if count == 256 {
                decode_bands::<256>(column, &palette, heights, &mut indices, &mut lights)?
            } else {
                decode_bands::<85>(column, &palette, heights, &mut indices, &mut lights)?
            }
        } else if separate {
            decode_runs::<true>(len, &palette, &mut heights, &mut indices, &mut lights)?
        } else {
            decode_runs::<false>(len, &palette, &mut heights, &mut header, &mut lights)?
        };
        let surface = if tag == 0 {
            None
        } else {
            let (height, state, biome) = match tag >> 1 {
                0 => return None,
                1 => (
                    previous.wrapping_add(delta(&mut surfaces)?),
                    BlockStateId(read(&mut surfaces)?),
                    u16::try_from(read(&mut surfaces)?).ok()?,
                ),
                i => {
                    let span = spans.get(spans.len().checked_sub((i - 1) as usize)?)?;
                    (i32::from(span.max), span.state, span.biome)
                }
            };
            previous = height;
            let water = if tag & 1 != 0 {
                Some((
                    height.wrapping_add(delta(&mut surfaces)?),
                    BlockStateId(read(&mut surfaces)?),
                ))
            } else {
                None
            };
            Some(Surface {
                height,
                state,
                water,
                biome,
            })
        };
        out.push(Column { surface, spans });
    }
    (header.is_empty()
        && (bands || heights.is_empty())
        && indices.is_empty()
        && lights.is_empty()
        && surfaces.is_empty())
    .then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_bands_retain_real_gaps_boundary_heights_and_sparse_exceptions() {
        let mut columns = vec![Column::default(); 256];
        for (x, column) in columns.iter_mut().enumerate().skip(1) {
            for i in 0..12 {
                let min = -64 + i * 32 + (x % 3) as i16;
                column.spans.push(Span {
                    min,
                    max: min + 1 + (i % 4),
                    state: BlockStateId((x % 19) as u32),
                    biome: 3,
                    light: (i as u16) << 4,
                });
            }
            let top = column.spans.last_mut().unwrap();
            top.max = 320;
            column.surface = Some(Surface {
                height: 320,
                state: top.state,
                biome: 3,
                water: (x % 4 == 0).then_some((321, BlockStateId(99))),
            });
        }
        let bytes = encode(&columns).unwrap();
        assert_eq!(bytes[2], 3);
        assert_eq!(decode(&bytes, 256).unwrap(), columns);
        let reduced = encode(&columns[..85]).unwrap();
        assert_eq!(reduced[1], 3);
        assert_eq!(decode(&reduced, 85).unwrap(), columns[..85]);
        assert!(decode(&reduced, 256).is_none());
        assert!(decode(&bytes, 85).is_none());
        assert!(decode(&reduced[..reduced.len() - 1], 85).is_none());
        // A prior layout remains independently readable.
        let runs = columns.iter().map(|c| c.spans.len()).sum();
        let general = encode_columns::<false>(&columns, runs, true).unwrap();
        assert_eq!(general[2], 2);
        assert_eq!(decode(&general, 256).unwrap(), columns);
        for n in [0, 3, 42, bytes.len() / 2, bytes.len() - 1] {
            assert!(decode(&bytes[..n], 256).is_none());
        }
        // A too-wide palette, unaligned light, an overlapping interval
        // or a tall custom world never goes through the bitmap path.
        for change in 0..4 {
            let mut alternate = columns.clone();
            match change {
                0 => alternate[1].spans[0].min = -65,
                1 => alternate[1].spans.last_mut().unwrap().max = 321,
                2 => alternate[1].spans[1].min = -63,
                _ => alternate[1].spans[2].light = 1,
            }
            let raw = encode(&alternate).unwrap();
            assert_ne!(raw[2], 3);
            assert_eq!(decode(&raw, 256).unwrap(), alternate);
        }
        for (i, span) in columns.iter_mut().flat_map(|c| &mut c.spans).enumerate() {
            span.state = BlockStateId(i as u32);
        }
        let raw = encode(&columns).unwrap();
        assert_eq!(raw[2], 2);
        assert_eq!(decode(&raw, 256).unwrap(), columns);
    }

    #[test]
    fn dense_records_reject_noncanonical_gaps_and_overlong_heights() {
        let palette = [(BlockStateId(1), 0, 0)];
        let mut mask = [0; 256];
        mask[0] = 0b111;
        let read = |mut ids: &[u8], mut lights: &[u8]| {
            decode_bands::<256>(0, &palette, &mask, &mut ids, &mut lights)
        };
        assert!(read(&[0, 1, 1], &[1, 2]).is_some());
        assert!(read(&[0, 0, 1], &[1]).is_none());
        assert!(read(&[1, 1, 0], &[1, 2]).is_none());
        assert!(read(&[1, 2, 1], &[1, 2, 3]).is_none());
        assert!(read(&[1, 1, 1], &[1]).is_none());
        assert!(read(&[1, 1], &[1, 2, 3]).is_none());
        for len in [0, 1, 255, 257, 256 * (BAND_ROWS + 1), usize::MAX] {
            let mut raw = vec![128, 2, 3, 1, 1, 1, 0];
            write(&mut raw, len as u32);
            raw.extend([1, 1]);
            raw.resize(16 * 1024, 0);
            assert!(decode(&raw, 256).is_none());
        }
    }

    #[test]
    fn values_stop_at_the_right_boundary_and_malformed_tails_fail() {
        for (value, bytes) in [
            (0, &[0][..]),
            (127, &[127][..]),
            (128, &[0x80, 1][..]),
            (16_383, &[255, 127][..]),
            (16_384, &[0x80, 0x80, 1][..]),
            (u32::MAX, &[255, 255, 255, 255, 15][..]),
        ] {
            for size in 0..bytes.len() {
                assert!(read(&mut &bytes[..size]).is_none());
            }
            let raw = [bytes, &[91]].concat();
            let mut tail = raw.as_slice();
            assert_eq!(read(&mut tail), Some(value));
            assert_eq!(tail, &[91]);
        }
        for last in [16, 127, 128, 255] {
            assert!(read(&mut &[255, 255, 255, 255, last, 0][..]).is_none());
        }
    }

    #[test]
    fn valid_checksum_still_requires_one_complete_deflate_stream() {
        let key = b"region";
        let raw = vec![0xab; 130_001];
        for level in [0, 6, 1, 6] {
            let packed = pack_raw(key, &raw, Compression::new(level)).unwrap();
            assert_eq!(unpack_raw(key, &packed, raw.len()).unwrap(), raw);
            assert!(unpack_raw(key, &packed, raw.len() - 1).is_none());
            let body = &packed[..packed.len() - 4];
            for mut bad in [body[..body.len() - 1].to_vec(), [body, body].concat()] {
                let check = checksum(key, &bad);
                bad.extend_from_slice(&check);
                assert!(unpack_raw(key, &bad, MAX_RAW).is_none());
            }
        }
        let empty = pack_raw(key, &[], Compression::default()).unwrap();
        assert_eq!(unpack_raw(key, &empty, 0).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn contiguous_runs_keep_independent_sky_and_block_light() {
        let mut spans = Spans::new();
        for level in 0..=255u16 {
            let min = level as i16 - 128;
            spans.push(Span {
                min,
                max: min + 1,
                state: BlockStateId(11),
                biome: 83,
                light: ((level & 15) << 4) | ((level & 240) << 8),
            });
        }
        let mut columns = [Column {
            surface: None,
            spans,
        }];
        let body = encode(&columns).unwrap();
        assert_eq!(decode(&body, 1).unwrap(), columns);
        for n in 0..body.len() {
            assert!(decode(&body[..n], 1).is_none());
        }
        // Retain the exact value for non-level light and accept data
        // written before separate light bytes were introduced.
        columns[0].spans[37].light = 0x7ed1;
        assert_eq!(decode(&encode(&columns).unwrap(), 1).unwrap(), columns);
        let previous = [1, 1, 1, 11, 83, 0, 3, 2, 1, 0, 0, 7, 1];
        let old = decode(&previous, 1).unwrap();
        assert_eq!(old[0].spans[0].min, -4);
        assert_eq!(old[0].spans[0].max, -3);
    }

    #[test]
    fn palette_preserves_gaps_light_and_independent_surface_and_water() {
        let mut columns = Vec::new();
        for i in 0..256i16 {
            let span = Span {
                min: -64,
                max: i + 1,
                state: BlockStateId(91),
                biome: i as u16,
                light: 0xf0f0,
            };
            let mut spans = Spans::new();
            spans.push(span);
            spans.push(Span {
                min: i + 6,
                max: i + 11,
                state: BlockStateId(88),
                ..span
            });
            let surface = Some(Surface {
                height: if i % 2 == 0 {
                    i32::from(span.max)
                } else {
                    i32::MAX
                },
                state: span.state,
                water: Some((i32::MIN, BlockStateId(u32::MAX))),
                biome: span.biome,
            });
            columns.push(Column { surface, spans });
        }
        let mut raw = encode(&columns).unwrap();
        assert_eq!(decode(&raw, 256).unwrap(), columns);
        for len in [0, 1, 2, 3, 10, raw.len() / 2, raw.len() - 1] {
            assert!(decode(&raw[..len], 256).is_none());
        }
        raw.push(0);
        assert!(decode(&raw, 256).is_none());
        assert!(read(&mut &[255, 255, 255, 255, 16][..]).is_none());
        // No spans, but a reference to the top span.
        assert!(decode(&[1, 1, 0, 2, 0, 0, 4], 1).is_none());
    }
}
