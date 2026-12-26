//! The compact layout of a far tile's solid quads in the arena: one 24-byte
//! record each instead of four 24-byte vertices.
//!
//! A far tile's quads are not blocks' faces -- they are merged rectangles of a
//! voxel column's exposed side, hundreds of blocks wide -- so none of them fits
//! `mesher::packed`'s record, whose coordinates are a block grid of 16. They
//! are far more regular than a chunk's quads instead: a rectangle in an
//! axis-aligned plane, with one tint, one light and one sprite layer across
//! its corners, and UVs that `lod::mesh::emit_quad` derives from the
//! positions. So a record holds what that function was given, and
//! terrain.wgsl's `far_corner` does what it did:
//!
//! - word 0: the brightest corner colour (RGBA8);
//! - word 1: the sprite layer, and the light in the high half;
//! - word 2: the shared plane (signed 24 bits) and both Y fractions.
//!   Codes 0 to 7 are eighths. Code 8 is the fluid surface, one ninth below
//!   the next integer, evaluated in the same order as the mesher;
//! - words 3 and 4: low U and V edges (signed 26 bits each), each with
//!   two 3-bit corner brightness codes;
//! - word 5: the plane's axis, whether the corners are reversed, the
//!   rectangle's width and height, a texture reflection in bit 25 and `FULL` clear.
//!
//! Axis 3 is reserved for a vertical plant face, with per-edge height,
//! exact position corrections and a second sky-light value.
//!
//! Nothing here reasons about which record is right for a quad: `pack` builds
//! one, rebuilds the four vertices from it with the same code the shader
//! mirrors, and keeps it only if they come back bit for bit. A quad no record
//! reproduces -- an unsupported fraction, a rectangle too wide, a face whose
//! UVs were scaled down to fit (`lod::mesh::MAX_PIECES`) -- is kept as its four
//! vertices, exactly as `mesher::packed` keeps one.

use crate::mesher::{TerrainVertex, packed};

/// Word 5's bit of a quad kept as four vertices; word 0 is then the slots from
/// the record to its first vertex. The same bit `mesher::packed` uses, so the
/// two layouts place their records and spilled vertices alike.
pub use crate::mesher::packed::FULL;

/// The draws' base vertex of a compact far mesh, above `packed::PACKED_BASE`:
/// `FAR_BASE + 4 * slot + corner` is a corner of the quad whose record is at
/// `slot`. terrain.wgsl's `section_corner` reads the layout off the index, so
/// a far tile and a chunk section can share one arena and one pipeline.
pub const FAR_BASE: u32 = 1 << 29;

/// Whether far tiles meshed from now on get this layout: `HORIZON_FAR_PACK=0`
/// stops them and leaves chunk sections' own layout alone, so the two can be
/// told apart in one build. `HORIZON_PACKED_QUADS=0` stops both.
pub fn far_packing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("HORIZON_FAR_PACK").as_deref() != Ok("0"))
}

/// The widest rectangle a record's 11-bit width and height hold. `lod::mesh`
/// splits a face at `MAX_FACE` = 1024 blocks unless it scales its UVs instead,
/// and a scaled face does not pack, so this is never the binding limit.
const MAX_EXTENT: i64 = (1 << 11) - 1;

// Levels 5/5, 4/5, 3/5, 2/5 relative to the brightest corner. If all
// four are shaded the possible ratios also include 3/4, 2/4 and 2/3.
// Keep the integer arithmetic in sync with terrain.wgsl's far_corner.
const BRIGHTNESS: [u32; 7] = [255, 204, 153, 102, 191, 128, 170];

fn shaded(color: u32, tone: u16) -> u32 {
    if tone == 0 {
        return color;
    }
    let step = BRIGHTNESS[tone as usize];
    let part = |n: u32| ((((color >> n) & 255) * step + 127) / 255) << n;
    (color & 0xff00_0000) | part(0) | part(8) | part(16)
}

/// Uncompressed output uses the same rounding even with packing disabled.
/// The two bits for each corner count its opaque neighbours.
pub(super) fn corner_colors(color: u32, blocked: u8) -> [u32; 4] {
    if blocked == 0 {
        return [color; 4];
    }
    let levels = [0, 2, 4, 6].map(|shift| (blocked >> shift) & 3);
    let common = levels.into_iter().min().unwrap();
    let brightest = shaded(color, u16::from(common));
    levels.map(|n| {
        let code = match (common, n) {
            (0, _) => u16::from(n),
            (1, 2) => 4,
            (1, 3) => 5,
            (2, 3) => 6,
            _ => 0,
        };
        shaded(brightest, code)
    })
}

fn tones(quad: &[TerrainVertex; 4]) -> Option<(u32, u16)> {
    if quad[1..].iter().all(|v| v.color == quad[0].color) {
        return Some((quad[0].color, 0));
    }
    let base = quad.iter().map(|v| v.color).max()?;
    let mut codes = 0;
    for (i, v) in quad.iter().enumerate() {
        if v.color != base {
            let code = (1..=6).find(|&code| shaded(base, code) == v.color)?;
            codes |= code << (i * 3);
        }
    }
    Some((base, codes))
}

/// Which axis a face's plane lies on, and what `lod::mesh::emit_quad` makes of
/// the other two. The names are that function's: `u` is the rectangle's first
/// axis and `v` its second, and the UV of a corner is `[u, -v]` of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Axis {
    /// Up and Down: the plane is y, u is x and v is z.
    Y,
    /// North and South: the plane is z, u is x and v is y.
    Z,
    /// West and East: the plane is x, u is z and v is y.
    X,
}

impl Axis {
    const ALL: [Self; 3] = [Self::Y, Self::Z, Self::X];

    fn bits(self) -> u32 {
        match self {
            Self::Y => 0,
            Self::Z => 1,
            Self::X => 2,
        }
    }

    #[cfg(test)]
    fn from_bits(bits: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.bits() == bits)
    }
}

/// A face as `lod::mesh::emit_quad` was given it, which is all a record holds.
#[derive(Clone, Copy, Debug)]
struct Face {
    axis: Axis,
    /// Whether the corners go round the other way, as they do for Down, South
    /// and East (that function's `points.reverse()`).
    reversed: bool,
    mirror: bool,
    plane: i32,
    /// Fraction codes at the lower and upper Y coordinates.
    fractions: [u8; 2],
    u0: i32,
    v0: i32,
    du: u32,
    dv: u32,
    layer: u16,
    light: u16,
    color: u32,
    tones: u16,
}

impl Face {
    /// The four vertices of it, as `lod::mesh::emit_quad` writes them. Kept
    /// here and not shared with that function because it is what the shader
    /// mirrors: the two have to agree, and `a_record_rebuilds_what_the_mesher_
    /// emitted` is what holds them to it.
    fn vertices(self) -> [TerrainVertex; 4] {
        let (mut p, u0, mut v0) = (self.plane as f32, self.u0 as f32, self.v0 as f32);
        let u1 = u0 + self.du as f32;
        let mut v1 = v0 + self.dv as f32;
        let height = |floor: f32, code: u8| {
            if code == 8 {
                (floor + 1.0) - 1.0 / 9.0
            } else {
                floor + f32::from(code) * 0.125
            }
        };
        if self.axis == Axis::Y {
            p = height(p, self.fractions[0]);
        } else {
            v0 = height(v0, self.fractions[0]);
            v1 = height(v1, self.fractions[1]);
        }
        let mut points = match self.axis {
            Axis::Y => [[u0, p, v1], [u1, p, v1], [u1, p, v0], [u0, p, v0]],
            Axis::Z => [[u0, v1, p], [u1, v1, p], [u1, v0, p], [u0, v0, p]],
            Axis::X => [[p, v1, u1], [p, v1, u0], [p, v0, u0], [p, v0, u1]],
        };
        if self.reversed {
            points.reverse();
        }
        // Integral rectangles are the common case. At 32 units per block
        // even the largest 11-bit extent fits a u16 exactly. Keep the same
        // corner validation as for fractional heights, without rounding
        // eight UV coordinates or searching for the texture origin.
        if self.fractions == [0; 2] {
            const UNIT: u32 = crate::mesher::TILED_UV_STEPS as u32;
            const {
                assert!(
                    UNIT as f32 == crate::mesher::TILED_UV_STEPS
                        && UNIT as i64 * MAX_EXTENT <= u16::MAX as i64
                );
            }
            let (w, h) = ((self.du * UNIT) as u16, (self.dv * UNIT) as u16);
            let (left, right) = if (self.axis == Axis::X) != (self.mirror && self.axis != Axis::Y) {
                (w, 0)
            } else {
                (0, w)
            };
            let (top, bottom) = if self.reversed != (self.mirror && self.axis == Axis::Y) {
                (h, 0)
            } else {
                (0, h)
            };
            let uv = [[left, top], [right, top], [right, bottom], [left, bottom]];
            return std::array::from_fn(|i| TerrainVertex {
                pos: points[i],
                uv: uv[i],
                layer: self.layer,
                light: self.light,
                color: shaded(self.color, (self.tones >> (3 * i)) & 7),
            });
        }
        let uvs = points.map(|pos| match self.axis {
            Axis::Y if self.mirror => [pos[0], pos[2]],
            Axis::Z if self.mirror => [-pos[0], -pos[1]],
            Axis::X if self.mirror => [-pos[2], -pos[1]],
            Axis::Y => [pos[0], -pos[2]],
            Axis::Z => [pos[0], -pos[1]],
            Axis::X => [pos[2], -pos[1]],
        });
        let corner = [0, 1].map(|i| {
            uvs.iter()
                .map(|uv| uv[i])
                .fold(f32::INFINITY, f32::min)
                .floor()
        });
        let mut out = [TerrainVertex::tiled([0.0; 3], [0.0; 2], 0, 0, 0); 4];
        for (i, ((to, pos), uv)) in out.iter_mut().zip(points).zip(uvs).enumerate() {
            *to = TerrainVertex::tiled(
                pos,
                [uv[0] - corner[0], uv[1] - corner[1]],
                self.layer,
                shaded(self.color, (self.tones >> (3 * i)) & 7),
                self.light,
            );
        }
        out
    }

    fn words(self) -> [u32; 6] {
        [
            self.color,
            u32::from(self.layer) | u32::from(self.light) << 16,
            (self.plane as u32 & 0x00ff_ffff)
                | u32::from(self.fractions[0]) << 24
                | u32::from(self.fractions[1]) << 28,
            (self.u0 as u32 & 0x03ff_ffff) | (u32::from(self.tones) & 63) << 26,
            (self.v0 as u32 & 0x03ff_ffff) | u32::from(self.tones >> 6) << 26,
            self.axis.bits()
                | u32::from(self.reversed) << 2
                | self.du << 3
                | self.dv << 14
                | u32::from(self.mirror) << 25,
        ]
    }

    /// The face a record names, or `None` for a record that spills its quad's
    /// vertices (`FULL`) or that does not name an axis.
    #[cfg(test)]
    fn from_words(w: [u32; 6]) -> Option<Self> {
        if w[5] & FULL != 0 {
            return None;
        }
        Some(Self {
            axis: Axis::from_bits(w[5] & 3)?,
            reversed: (w[5] >> 2) & 1 != 0,
            mirror: w[5] & (1 << 25) != 0,
            plane: (w[2] << 8) as i32 >> 8,
            fractions: [((w[2] >> 24) & 15) as u8, (w[2] >> 28) as u8],
            u0: ((w[3] << 6) as i32) >> 6,
            v0: ((w[4] << 6) as i32) >> 6,
            tones: ((w[3] >> 26) | ((w[4] >> 26) << 6)) as u16,
            du: (w[5] >> 3) & 0x7ff,
            dv: (w[5] >> 14) & 0x7ff,
            layer: w[1] as u16,
            light: (w[1] >> 16) as u16,
            color: w[0],
        })
    }
}

/// A whole number in `i32`, or `None`.
fn whole(v: f32) -> Option<i32> {
    (v.fract() == 0.0 && (f32::from(i16::MIN) * 16.0..=f32::from(i16::MAX) * 16.0).contains(&v))
        .then_some(v as i32)
}

// Diagonal grass and the axial planes of seagrass use the same UV winding.
fn cutout_extent(shape: u32, height: f32) -> [f32; 3] {
    match shape {
        1 => [0., height, 1.],
        2 => [1., height, 0.],
        _ => [0.9, height, 0.9],
    }
}

// Keep the lesser coordinates verbatim. Adding the width of a cross or
// the integer height may round differently from the model's displacement.
// The signed differences between float bit patterns correct that rounding.
// Custom models and unrepresentable deltas take the ordinary vertex path.
fn cutout(quad: &[TerrainVertex; 4]) -> Option<[u32; 6]> {
    let (a, b) = (quad[0], quad[2]);
    let lo = [0, 1, 2].map(|i| a.pos[i].min(b.pos[i]));
    let height = (a.pos[1] - b.pos[1]).round() as u32;
    if !(1..=32).contains(&height) || !lo.iter().all(|v| v.is_finite()) {
        return None;
    }
    let shape = if a.pos[0] == b.pos[0] {
        1
    } else if a.pos[2] == b.pos[2] {
        2
    } else {
        0
    };
    let width = cutout_extent(shape, height as f32);
    let [x, y, z] = [0, 1, 2].map(|i| {
        let hi = a.pos[i].max(b.pos[i]).to_bits();
        hi.wrapping_sub((lo[i] + width[i]).to_bits())
    });
    // Bits 0..2 select cutouts, 2..4 the first corner, 4..20
    // correct the three deltas, 20..25 store height minus one
    // and 25..29 the sky light at the foot of a submerged stem.
    // Bits 29..31 select the shape. Bit 31 remains the FULL spill flag.
    let flags = 3
        | (u32::from(a.pos[0] > b.pos[0]) << 2)
        | (u32::from(a.pos[2] > b.pos[2]) << 3)
        | ((x & 15) << 4)
        | ((y & 255) << 8)
        | ((z & 15) << 16)
        | ((height - 1) << 20)
        | ((u32::from(b.light) & 0xf0) << 21)
        | (shape << 29);
    let words = [
        a.color,
        u32::from(a.layer) | (u32::from(a.light) << 16),
        lo[0].to_bits(),
        lo[1].to_bits(),
        lo[2].to_bits(),
        flags,
    ];
    (bytemuck::cast::<_, [[u32; 6]; 4]>(cutout_vertices(words))
        == bytemuck::cast::<_, [[u32; 6]; 4]>(*quad))
    .then_some(words)
}

fn cutout_vertices(words: [u32; 6]) -> [TerrainVertex; 4] {
    let [color, style, x, y, z, flags] = words;
    let lo = [x, y, z].map(f32::from_bits);
    let height = (((flags >> 20) & 31) + 1) as f32;
    let width = cutout_extent((flags >> 29) & 3, height);
    let correction = [
        (flags << 24) as i32 >> 28,
        (flags << 16) as i32 >> 24,
        (flags << 12) as i32 >> 28,
    ];
    let hi = [0, 1, 2].map(|i| {
        f32::from_bits(
            (lo[i] + width[i])
                .to_bits()
                .wrapping_add_signed(correction[i]),
        )
    });
    let light = (style >> 16) as u16;
    let foot = (light & !0xf0) | (((flags >> 21) as u16) & 0xf0);
    std::array::from_fn(|i| {
        let right = i >= 2;
        let bottom = matches!(i, 1 | 2);
        let high = [right ^ (flags & 4 != 0), !bottom, right ^ (flags & 8 != 0)];
        let pos = [0, 1, 2].map(|k| if high[k] { hi[k] } else { lo[k] });
        let uv = [
            if right { 1. } else { 0. },
            if bottom { height } else { 0. },
        ];
        TerrainVertex::tiled(
            pos,
            uv,
            style as u16,
            color,
            if bottom { foot } else { light },
        )
    })
}

/// `quad`'s record, if one gives back its four vertices exactly.
pub fn pack(quad: &[TerrainVertex; 4]) -> Option<[u32; 6]> {
    let first = quad[0];
    // Both windings of a terrain rectangle start on a horizontal edge.
    if first.pos[1] != quad[1].pos[1] {
        return cutout(quad);
    }
    // Light and layer are shared. A tint may vary in brightness.
    if quad
        .iter()
        .any(|v| (v.light, v.layer) != (first.light, first.layer))
    {
        return None;
    }
    let (color, tones) = tones(quad)?;
    // Opposite corners contain both extrema on every axis. This only
    // proposes a rectangle. The comparison below still checks all four
    // original corners, including texture phase, winding and signed zero.
    let lo = [0, 1, 2].map(|k| first.pos[k].min(quad[2].pos[k]));
    let hi = [0, 1, 2].map(|k| first.pos[k].max(quad[2].pos[k]));
    let fractions = [lo[1], hi[1]].map(|y| {
        let part = y - y.floor();
        if part > 0.875 { 8 } else { (part * 8.0) as u8 }
    });
    let integer = |point: [f32; 3], axis| {
        let value: f32 = point[axis];
        whole(if axis == 1 { value.floor() } else { value })
    };
    for axis in Axis::ALL {
        let (plane, u, v) = match axis {
            Axis::Y => (1, 0, 2),
            Axis::Z => (2, 0, 1),
            Axis::X => (0, 2, 1),
        };
        if lo[plane] != hi[plane] {
            continue;
        }
        let (Some(plane), Some(u0), Some(v0)) =
            (integer(lo, plane), integer(lo, u), integer(lo, v))
        else {
            continue;
        };
        let (Some(u1), Some(v1)) = (integer(hi, u), integer(hi, v)) else {
            continue;
        };
        let (du, dv) = (i64::from(u1 - u0), i64::from(v1 - v0));
        if du > MAX_EXTENT || dv > MAX_EXTENT {
            continue;
        }
        // The first corner is always at the upper V bound unless reversed.
        // Only reconstruct the winding that can match. The bit comparison
        // below still catches malformed, scaled or unrepresentable faces.
        let reversed = quad[0].pos[v] == lo[v];
        let mirror = match axis {
            Axis::Y => (quad[0].uv[1] > quad[2].uv[1]) != reversed,
            _ => (quad[0].uv[0] > quad[1].uv[0]) != (axis == Axis::X),
        };
        let face = Face {
            axis,
            reversed,
            mirror,
            plane,
            fractions,
            u0,
            v0,
            du: du as u32,
            dv: dv as u32,
            layer: first.layer,
            light: first.light,
            color,
            tones,
        };
        let words = face.words();
        // The record is kept only where it gives the quad back exactly, so
        // a quad this layout cannot hold is spilled rather than altered.
        if bytemuck::cast::<_, [[u32; 6]; 4]>(face.vertices())
            == bytemuck::cast::<_, [[u32; 6]; 4]>(*quad)
        {
            return Some(words);
        }
    }
    None
}

/// The four corners a record names, as the shader rebuilds them; `None` for a
/// record that spills its quad's vertices. For the tests that hold this layout
/// and `lod::mesh` to each other.
#[cfg(test)]
pub fn corners(words: [u32; 6]) -> Option<[TerrainVertex; 4]> {
    if words[5] & (FULL | 3) == 3 {
        Some(cutout_vertices(words))
    } else {
        Face::from_words(words).map(Face::vertices)
    }
}

/// Lays a far tile's solid quads out compactly in `mesh.packed`, where the
/// renderer reads that layout. Call it after `SectionMesh::sort_solid`, which
/// reorders the quads and clears whatever layout was there.
pub fn lay_out(mesh: &mut crate::mesher::SectionMesh) {
    if !packed::packing() || !far_packing() {
        return;
    }
    mesh.packed = layout(&mesh.solid);
    mesh.packed_far = !mesh.packed.is_empty();
}

/// A far tile's solid quads laid out compactly: a record each in mesh order,
/// then the vertices of the quads no record fits. Empty where that would not
/// be smaller than the vertices.
pub fn layout(solid: &[TerrainVertex]) -> Vec<[u32; 6]> {
    let quads = solid.as_chunks::<4>().0;
    let mut out = Vec::new();
    packed::write_records(quads, &mut out, |_, q| pack(q));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four corners as bits: `TerrainVertex` has no `PartialEq`, and bit
    /// identity is the guarantee the layout makes in any case.
    fn words_of(quad: [TerrainVertex; 4]) -> [[u32; 6]; 4] {
        bytemuck::cast(quad)
    }

    fn face() -> Face {
        Face {
            axis: Axis::Y,
            reversed: false,
            mirror: false,
            plane: 71,
            fractions: [0; 2],
            u0: -48,
            v0: 112,
            du: 16,
            dv: 7,
            layer: 3,
            light: 0xF0F0,
            color: 0xFF_80_40_20,
            tones: 0,
        }
    }

    #[test]
    fn crossed_cutout_keeps_rounded_positions_repeated_uvs_and_separate_sky() {
        for winding in 0..4 {
            for base in [-48., -1., 0., 71., 282.] {
                for height in [1., 7., 32.] {
                    let mut quad = std::array::from_fn(|i| {
                        let right = i >= 2;
                        let foot = matches!(i, 1 | 2);
                        let x = if right ^ (winding & 1 != 0) {
                            0.95
                        } else {
                            0.05
                        };
                        let z = if right ^ (winding & 2 != 0) {
                            0.95
                        } else {
                            0.05
                        };
                        let pos = [
                            (x + 1.) + 0.21666667,
                            (base + if foot { 0. } else { height }) - 0.12,
                            z - 0.15,
                        ];
                        let uv = [if right { 1. } else { 0. }, if foot { height } else { 0. }];
                        TerrainVertex::tiled(
                            pos,
                            uv,
                            202,
                            0x9acc_0110,
                            if foot { 0xb010 } else { 0xb0f0 },
                        )
                    });
                    let record = pack(&quad).unwrap();
                    assert_eq!(record[5] & 3, 3);
                    assert_eq!(words_of(corners(record).unwrap()), words_of(quad));
                    quad[1].pos[0] += 0.0001;
                    assert!(
                        pack(&quad).is_none(),
                        "a custom model must retain its four vertices"
                    );
                }
            }
        }
    }

    #[test]
    fn seagrass_planes_keep_their_quarter_block_offsets_and_winding() {
        for n in 0..8 {
            let q = std::array::from_fn(|i| {
                let right = i >= 2;
                let bottom = matches!(i, 1 | 2);
                let across = if right ^ (n & 1 != 0) { 1. } else { 0. };
                let plane = if n & 2 != 0 { 0.25 } else { 0.75 };
                let [x, z] = if n & 4 == 0 {
                    [plane, across]
                } else {
                    [across, plane]
                };
                let pos = [x, if bottom { -2. } else { -1. }, z];
                let uv = [if right { 1. } else { 0. }, if bottom { 1. } else { 0. }];
                TerrainVertex::tiled(pos, uv, 16, 0x7f89_ffff, 0x0080)
            });
            let record = pack(&q).unwrap();
            assert_eq!(record[5] & FULL, 0);
            assert_eq!(words_of(corners(record).unwrap()), words_of(q));
        }
    }

    #[test]
    fn far_shading_keeps_both_lanes_separate_at_every_brightness() {
        for brightness in BRIGHTNESS {
            for red in 0u32..=255 {
                for blue in 0u32..=255 {
                    let rb = (red | blue << 16) * brightness + 0x0080_0080;
                    let g = red * brightness + 128;
                    let rb8 = ((rb + ((rb >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
                    let expected = |c: u32| (c * brightness + 127) / 255;
                    assert_eq!(rb8, expected(red) | (expected(blue) << 16));
                    assert_eq!((g + (g >> 8)) & 0xff00, expected(red) << 8);
                }
            }
        }
    }

    #[test]
    fn every_corner_combination_round_trips_without_losing_negative_u_or_hdr() {
        for mask in 0..=u8::MAX {
            for u0 in [-524288, -1, 0, 524256] {
                let mut quad = Face { u0, ..face() }.vertices();
                let colors = corner_colors(0x49_13_7e_ba, mask);
                for (vertex, color) in quad.iter_mut().zip(colors) {
                    assert_eq!(color >> 24, 0x49);
                    vertex.color = color;
                }
                let record = pack(&quad).expect("a shaded rectangle fits one slot");
                assert_eq!(words_of(corners(record).unwrap()), words_of(quad));
            }
        }
    }

    /// Every axis and winding survives the words, so `from_words` and the
    /// shader's `far_corner` read what `words` wrote.
    #[test]
    fn a_face_survives_its_record() {
        for axis in Axis::ALL {
            for reversed in [false, true] {
                let want = Face {
                    axis,
                    reversed,
                    ..face()
                };
                let got = Face::from_words(want.words()).expect("a record names a face");
                assert_eq!(
                    words_of(got.vertices()),
                    words_of(want.vertices()),
                    "{axis:?} {reversed}"
                );
                assert_eq!((got.axis, got.reversed), (axis, reversed));
                assert_eq!((got.plane, got.u0, got.v0), (want.plane, want.u0, want.v0));
                assert_eq!((got.du, got.dv), (want.du, want.dv));
                assert_eq!(
                    (got.layer, got.light, got.color),
                    (want.layer, want.light, want.color)
                );
            }
        }
    }

    /// The widest and the most distant rectangle a record claims to hold comes
    /// back exactly, so the bit fields are wide enough for what they say.
    #[test]
    fn the_extremes_a_record_claims_come_back() {
        let want = Face {
            du: MAX_EXTENT as u32,
            dv: MAX_EXTENT as u32,
            plane: i32::from(i16::MAX),
            u0: -8_000_000,
            v0: 8_000_000,
            layer: u16::MAX,
            light: u16::MAX,
            color: u32::MAX,
            ..face()
        };
        let got = Face::from_words(want.words()).expect("a record names a face");
        assert_eq!((got.du, got.dv), (want.du, want.dv));
        assert_eq!((got.plane, got.u0, got.v0), (want.plane, want.u0, want.v0));
        assert_eq!(
            (got.layer, got.light, got.color),
            (want.layer, want.light, want.color)
        );
    }

    #[test]
    fn thin_snow_fluid_and_steps_pack_at_either_sign_of_y() {
        for axis in Axis::ALL {
            for reversed in [false, true] {
                for y in [-65, -1, 0, 123, 319] {
                    for low in 0..=8 {
                        for high in 0..=8 {
                            let q = Face {
                                axis,
                                reversed,
                                plane: y,
                                v0: y,
                                dv: 1,
                                fractions: [low, high],
                                ..face()
                            }
                            .vertices();
                            let words = pack(&q).unwrap();
                            assert_eq!(words[5] & FULL, 0);
                            assert_eq!(words_of(corners(words).unwrap()), words_of(q));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_record_rebuilds_what_the_mesher_emitted() {
        let mut packed = 0;
        for axis in Axis::ALL {
            for reversed in [false, true] {
                for (du, dv) in [(1, 1), (16, 1), (1, 16), (37, 91), (1024, 1024)] {
                    let want = Face {
                        axis,
                        reversed,
                        du,
                        dv,
                        ..face()
                    };
                    let quad = want.vertices();
                    let words = pack(&quad).expect("the mesher's own quad packs");
                    let back = Face::from_words(words).expect("a record names a face");
                    assert_eq!(
                        words_of(back.vertices()),
                        words_of(quad),
                        "{axis:?} {reversed} {du}x{dv}"
                    );
                    packed += 1;
                }
            }
        }
        assert_eq!(packed, 30, "every case packed");
    }

    /// A quad this layout cannot hold is refused rather than altered: the
    /// corners disagreeing on a colour, a fractional coordinate, and a
    /// rectangle wider than the width field.
    #[test]
    fn a_quad_no_record_fits_is_refused() {
        let mut uneven = face().vertices();
        uneven[2].color ^= 1;
        assert!(pack(&uneven).is_none(), "corners differ in colour");

        let mut fraction = face().vertices();
        fraction[0].pos[0] += 0.5;
        assert!(pack(&fraction).is_none(), "a fractional coordinate");

        let wide = Face {
            du: MAX_EXTENT as u32 + 1,
            ..face()
        };
        assert!(pack(&wide.vertices()).is_none(), "wider than the field");
    }

    /// Independent of the integer UV path. Build the expected phase from
    /// the projected positions and the original tiled vertex conversion.
    #[test]
    fn integral_tiles_match_tiled_vertices_on_all_six_sides() {
        for axis in Axis::ALL {
            for reversed in [false, true] {
                for extent in [1, 7, 1024, MAX_EXTENT as u32] {
                    let f = Face {
                        axis,
                        reversed,
                        du: extent,
                        dv: extent.div_ceil(2),
                        v0: -647,
                        u0: -995,
                        plane: -77,
                        tones: 0x688,
                        ..face()
                    };
                    let mut original = f.vertices();
                    let projected = original.map(|v| match axis {
                        Axis::Y => [v.pos[0], -v.pos[2]],
                        Axis::Z => [v.pos[0], -v.pos[1]],
                        Axis::X => [v.pos[2], -v.pos[1]],
                    });
                    let base = [0, 1].map(|k| {
                        projected
                            .iter()
                            .map(|at| at[k])
                            .fold(f32::INFINITY, f32::min)
                            .floor()
                    });
                    for (v, uv) in original.iter_mut().zip(projected) {
                        *v = TerrainVertex::tiled(
                            v.pos,
                            [uv[0] - base[0], uv[1] - base[1]],
                            v.layer,
                            v.color,
                            v.light,
                        );
                    }
                    assert_eq!(words_of(original), words_of(f.vertices()));
                    assert_eq!(
                        words_of(original),
                        words_of(corners(pack(&original).unwrap()).unwrap())
                    );
                    for i in [1, 3] {
                        let mut not_a_rect = original;
                        not_a_rect[i].pos[1] += 0.125;
                        assert!(pack(&not_a_rect).is_none());
                        let mut wrong_phase = original;
                        wrong_phase[i].uv[0] ^= 1;
                        assert!(pack(&wrong_phase).is_none());
                    }
                }
            }
        }
    }

    /// Check every padding length, early abandonment and offsets for
    /// interleaved unrepresentable faces at the start and end of a tile.
    #[test]
    fn packing_directly_matches_every_small_spill_placement() {
        for n in 0..=9 {
            for mask in 0..(1 << n) {
                let quads: Vec<_> = (0..n)
                    .map(|i| {
                        let mut q = Face {
                            plane: i - 5,
                            layer: i as u16,
                            reversed: i % 2 == 1,
                            ..face()
                        }
                        .vertices();
                        if mask & (1 << i) != 0 {
                            q[3].light ^= 1;
                        }
                        q
                    })
                    .collect();
                let records: Vec<_> = quads.iter().map(pack).collect();
                let expected = packed::place(&records, &quads);
                assert_eq!(layout(quads.as_flattened()), expected, "n={n} mask={mask}");
            }
        }
    }

    /// A tile of quads that all pack takes a quarter of the slots its vertices
    /// would, which is the point of the layout.
    #[test]
    fn a_tile_that_packs_takes_a_quarter_of_the_slots() {
        let mut solid = Vec::new();
        for n in 0..64 {
            solid.extend(
                Face {
                    u0: n * 4,
                    ..face()
                }
                .vertices(),
            );
        }
        let out = layout(&solid);
        assert_eq!(out.len(), solid.len() / 4, "a slot a quad, none spilled");
        for (quad, record) in solid.as_chunks::<4>().0.iter().zip(&out) {
            let face = Face::from_words(*record).expect("a record names a face");
            assert_eq!(words_of(face.vertices()), words_of(*quad),);
        }
    }

    /// A tile whose quads mostly spill keeps the vertices and gives up on the
    /// layout rather than growing: `place` is what decides, and this holds it
    /// to the same rule `mesher::packed` follows.
    #[test]
    fn a_tile_that_mostly_spills_keeps_its_vertices() {
        let mut solid = Vec::new();
        for n in 0..64 {
            let mut quad = Face {
                u0: n * 4,
                ..face()
            }
            .vertices();
            quad[1].color ^= 1;
            solid.extend(quad);
        }
        assert!(layout(&solid).is_empty(), "no layout smaller than vertices");
    }
}
