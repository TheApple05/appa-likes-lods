//! Exposed voxel-column faces, merged without changing their block-scale UVs.
#[cfg(test)]
use super::Column;
use super::{Span, Spans, TileKey};
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    mesher::{OPAQUE_LAYER, SectionMesh, TerrainVertex, as_fluid},
    streaming::WorkerContext,
};
use horizon_assets::model::Direction;
use horizon_core::position::BlockPos;
use horizon_world::registry::BlockStateId;

mod interior;
mod tint;
use tint::TileTints;
pub(super) type Interiors = interior::Cache<()>;
const CELLS: usize = 16;

pub(super) struct EdgeColumn<'a> {
    pub start: i32,
    pub end: i32,
    pub spans: &'a [Span],
    /// The neighbour is planned but not drawn yet: its terrain is not known
    /// to be empty, so the sides facing it are left out, not drawn as walls.
    pub unknown: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tint {
    None,
    Grass,
    Foliage,
    Dry,
    Water,
    Constant(u32),
}
#[derive(Clone, Copy)]
struct Style {
    layer: u16,
    tint: Tint,
    translucent: bool,
}
#[derive(Clone, Copy)]
struct Styles {
    bamboo: bool,
    leaves: bool,
    occluder: bool,
    faces: [Option<Style>; 2],
    fluid: u8,
    opaque: bool,
    inset: u8,
}
#[derive(Clone, Copy)]
struct Paint<L> {
    layer: u16,
    light: u16,
    color: u32,
    translucent: bool,
    /// The quad's look (`Look`): its `QuadLook`'s words while the pack reads them
    /// (`Mesher::looks`), else nothing.
    look: L,
}
// Keep the occlusion and leaf flags in the byte beside the two paints.
// A light source can cast shadows without receiving them.
#[derive(Clone, Copy, Default)]
struct Occlusion(u8);

impl Occlusion {
    fn new(casts: bool, receives: bool) -> Self {
        Self(u8::from(casts) | (u8::from(receives) << 1))
    }

    fn with_leaf(mut self, leaf: bool, cutout: bool, inside: bool) -> Self {
        self.0 |= u8::from(leaf) << 2
            | u8::from(leaf && cutout) << 3
            | u8::from(leaf && cutout && inside) << 4;
        self
    }

    fn leaf(self) -> bool {
        self.0 & 4 != 0
    }

    fn cutout_leaf(self) -> bool {
        self.0 & 8 != 0
    }

    fn interior(self) -> bool {
        self.0 & 16 != 0
    }

    fn casts(self) -> bool {
        self.0 & 1 != 0
    }

    fn receives(self) -> bool {
        self.0 & 2 != 0
    }
}

#[derive(Clone, Copy)]
struct Material<L> {
    occlusion: Occlusion,
    faces: [Option<Paint<L>>; 2],
    fluid: u8,
    opaque: bool,
    inset: u8,
}
/// What a far face carries of its quad's look, chosen once per tile: nothing (`()`) where tiles
/// carry no looks, so the paints, materials and segments a tile keeps and the key its faces
/// merge by have their sizes before looks; the `QuadLook`'s words (`[u32; 2]`) where they do.
trait Look: Copy + Ord {
    fn make(look: impl FnOnce() -> [u32; 2]) -> Self;
    fn words(self) -> [u32; 2];
}
impl Look for () {
    fn make(_: impl FnOnce() -> [u32; 2]) -> Self {}
    fn words(self) -> [u32; 2] {
        [0; 2]
    }
}
impl Look for [u32; 2] {
    fn make(look: impl FnOnce() -> [u32; 2]) -> Self {
        look()
    }
    fn words(self) -> [u32; 2] {
        self
    }
}
/// Resolve a tile's repeated paints once. Each tile has its own lighting
/// mode, leaf settings and asset context. Grass can vary within one biome,
/// and light is specific to the span, even on otherwise identical stone.
fn tile_paints<L: Look>(
    mut resolve: impl FnMut(&Span, Direction, [i32; 2]) -> (Material<L>, bool),
) -> impl FnMut(&Span, Direction, [i32; 2]) -> Material<L> {
    let mut slots = [None::<((BlockStateId, u16, Direction), Material<L>)>; 128];
    move |span, direction, at| {
        let key = (span.state, span.biome, direction);
        let index = (span.state.0.wrapping_mul(7)
            ^ u32::from(span.biome).wrapping_mul(31)
            ^ direction as u32) as usize
            % slots.len();
        if let Some((found, mut value)) = slots[index]
            && found == key
        {
            for face in value.faces.iter_mut().flatten() {
                face.light = span.light;
            }
            return value;
        }
        let (value, spatial) = resolve(span, direction, at);
        if !spatial {
            slots[index] = Some((key, value));
        }
        value
    }
}

#[derive(Default)]
pub(super) struct Mesher {
    hanging: Option<super::HangingStates>,
    pub(super) interiors: Option<std::sync::Arc<Interiors>>,
    styles: FxHashMap<(BlockStateId, u8), Styles>,
    /// Whether quads get their looks (`crate::mesher::QuadLook`), as the section mesher's
    /// `looks`: 0 not, 1 with the Overworld's face shades, 2 with the Nether's.
    pub(super) looks: u8,
    /// A `shaders/` pack draws the terrain: the vertex alpha as the section mesher's
    /// `shader_pack` gives it (`crate::mesher::for_shaders_format`).
    pub(super) shader_pack: bool,
    pub(super) smooth_lighting: bool,
    pub(super) biome_blend: u8,
    pub(super) cutout_leaves: bool,
    pub(super) leaf_interiors: bool,
}
impl Mesher {
    pub(super) fn mesh(
        &mut self,
        key: TileKey,
        columns: &[&[Span]],
        covered: &FxHashSet<(i32, i32)>,
        covered_bounds: Option<[i32; 4]>,
        context: &WorkerContext,
        neighbors: &[Vec<EdgeColumn<'_>>; 4],
        finer: &[TileKey],
    ) -> SectionMesh {
        let (c, b) = (covered, covered_bounds);
        // Only true block-scale cells carry model details. Pull these off
        // before the occupancy pass so a blossom never seals a gap, casts
        // a block-sized shadow, or suppresses the face beneath it.
        let mut models = Vec::new();
        let detailed = key.level == 0 && !covered.contains(&(key.x, key.z));
        // Clear the occupied intervals first. A hanging strand can be
        // above a blossom or in a gap under another solid span.
        let mut clear = Vec::new();
        if detailed {
            // Keep the original state in summaries and coarser cells.
            // Only the block-sized mesh replaces the cube with its model.
            let hanging = self.hanging.get_or_insert_with(|| {
                super::HangingStates::matching(context.assets.registry, |name| {
                    super::hanging_plant(name) || name == "minecraft:bamboo"
                })
            });
            for (index, &column) in columns.iter().enumerate() {
                if !column.iter().any(|s| hanging.contains(s.state)) {
                    continue;
                }
                let terrain: Spans = column
                    .iter()
                    .copied()
                    .filter(|s| !hanging.contains(s.state))
                    .collect();
                clear.push((index, terrain));
                let mut runs = column
                    .iter()
                    .rev()
                    .filter(|s| hanging.contains(s.state))
                    .peekable();
                for _ in 0..4 {
                    let Some(mut span) = runs.next().copied() else {
                        break;
                    };
                    let mut bottom = span.light;
                    while let Some(next) = runs.next_if(|next| {
                        next.max == span.min && next.state == span.state && next.biome == span.biome
                    }) {
                        span.min = next.min;
                        bottom = next.light;
                    }
                    span.min = span.min.max(span.max.saturating_sub(32));
                    models.push((index, span, bottom));
                }
            }
        }
        let mut clipped = None;
        for (index, terrain) in &clear {
            clipped.get_or_insert_with(|| columns.to_vec())[*index] = terrain.as_slice();
        }
        if detailed {
            for (index, &column) in columns.iter().enumerate() {
                let column = clipped.as_ref().map_or(column, |v| v[index]);
                let Some((tip, ground)) = column.split_last() else {
                    continue;
                };
                let name = |state| {
                    context
                        .assets
                        .registry
                        .state(state)
                        .map_or("", |s| s.name.as_str())
                };
                let top = name(tip.state);
                if tip.min.checked_add(1) == Some(tip.max) && super::surface_plant(top) {
                    let mut ground = ground;
                    if let Some((lower, rest)) = ground.split_last()
                        && lower.max == tip.min
                        && lower.min.checked_add(1) == Some(lower.max)
                        && super::surface_plant(name(lower.state))
                    {
                        models.push((index, *lower, lower.light));
                        ground = rest;
                    }
                    clipped.get_or_insert_with(|| columns.to_vec())[index] = ground;
                    models.push((index, *tip, tip.light));
                } else if top == "minecraft:water" || super::water_plant(top) {
                    // The fluid pass retains these runs. Draw the original
                    // crossed models inside the upper continuous water body.
                    // Consecutive stem blocks share a repeated texture, even
                    // when their light is different at every height.
                    let mut runs = column.iter().rev().peekable();
                    let mut end = tip.max;
                    let mut remaining = 2;
                    while let Some(&span) = runs.next() {
                        if span.max != end || i32::from(tip.max) - i32::from(end) >= 32 {
                            break;
                        }
                        end = span.min;
                        let kind = name(span.state);
                        if kind == "minecraft:water" {
                            continue;
                        }
                        if !super::water_plant(kind) {
                            break;
                        }
                        let mut bottom = span.light;
                        while let Some(next) =
                            runs.next_if(|next| next.max == end && next.state == span.state)
                        {
                            end = next.min;
                            bottom = next.light;
                        }
                        let min = end.max(tip.max.saturating_sub(32));
                        models.push((index, Span { min, ..span }, bottom));
                        remaining -= 1;
                        if remaining == 0 {
                            break;
                        }
                    }
                }
            }
        }
        let columns = clipped.as_deref().unwrap_or(columns);
        let mut tints = TileTints::new(key, columns, neighbors, self.biome_blend);
        // A 2x2 cell still repeats the original sprite once per block.
        // Keep its cutout and the trunk behind it, but only finer cells
        // know enough about the crown to reconstruct its internal layers.
        let style = interior::Style {
            smooth: self.smooth_lighting,
            blend: tints.radius,
            cutout: self.cutout_leaves && (detailed || key.level == 1),
            inside: detailed && self.leaf_interiors,
        };
        let mut mesh = match self.looks != 0 {
            false => {
                let pool = if !self.shader_pack && key.level <= 1 && finer.is_empty() {
                    self.interiors.clone()
                } else {
                    None
                };
                let material = tile_paints(|s, d, at| {
                    self.material(s, d, at, context, detailed, style, &mut tints)
                });
                mesh_columns_cached::<()>(
                    key,
                    columns,
                    c,
                    b,
                    neighbors,
                    finer,
                    pool.as_deref().map(|p| (p, style)),
                    material,
                )
            }
            true => {
                let material = tile_paints(|s, d, at| {
                    self.material(s, d, at, context, detailed, style, &mut tints)
                });
                mesh_columns_with_edges::<[u32; 2]>(key, columns, c, b, neighbors, finer, material)
            }
        };
        for (index, span, bottom) in models {
            self.cutout(&mut mesh, key, index, &span, bottom, context, &mut tints);
        }
        mesh
    }

    /// Use the same position-seeded variant and per-column displacement
    /// as the near mesher. A block-sized cube would lose the cutout shape.
    fn cutout(
        &self,
        mesh: &mut SectionMesh,
        key: TileKey,
        index: usize,
        span: &Span,
        bottom: u16,
        context: &WorkerContext,
        tints: &mut TileTints<'_>,
    ) {
        let [ox, _, oz] = key.origin();
        let (x, z) = ((index % CELLS) as i32, (index / CELLS) as i32);
        let (wx, wz) = (ox + x, oz + z);
        let pos = BlockPos::new(wx, i32::from(span.min), wz);
        let Ok(models) = context.render.model_catalog.collect(span.state, pos) else {
            return;
        };
        let offset = context
            .tables
            .offset(span.state, wx, wz)
            .unwrap_or_default();
        let extra = (f32::from(span.max) - f32::from(span.min) - 1.).max(0.);
        let origin = [x as f32, f32::from(span.min), z as f32];
        let tier = context.tables.hdr_tier(span.state);
        let emission = context.tables.facts(span.state).map_or(0, |f| f.emission);
        // Flowerbeds use many tiny vertical stalks below one to four
        // two-sided patches. Keep the visible petals with their original
        // position, variant and texture. Honor the same face cap even when
        // a resource pack changes the model.
        let name = context
            .assets
            .registry
            .state(span.state)
            .map(|s| s.name.as_str());
        let vine = name == Some("minecraft:vine");
        let bamboo = name == Some("minecraft:bamboo");
        // Six sides of the stem plus four faces on the two leaf planes.
        let limit = if vine || bamboo { 10 } else { 8 };
        let too_many = models.iter().map(|(_, m)| m.faces.len()).sum::<usize>() > limit;
        if too_many
            && !context.assets.registry.state(span.state).is_some_and(|s| {
                matches!(
                    s.name.as_str(),
                    "minecraft:wildflowers" | "minecraft:pink_petals"
                )
            })
        {
            return;
        }
        let all = || models.iter().flat_map(|(_, model)| &model.faces);
        let mut patches = smallvec::SmallVec::<[&crate::models::catalog::BakedFace; 8]>::new();
        if too_many {
            for face in all() {
                let p = &face.quad.positions;
                // One vanilla patch occurs twice in the model. Never draw
                // two coincident copies or charge it twice against the cap.
                if p.iter().any(|v| v[1] != p[0][1])
                    || patches
                        .iter()
                        .any(|old| old.layer == face.layer && old.quad == face.quad)
                {
                    continue;
                }
                if patches.len() == 8 {
                    return;
                }
                patches.push(face);
            }
        }
        for face in all().take(if too_many { 0 } else { limit }).chain(patches) {
            let q = &face.quad;
            let mut rgb = if q.tint_index < 0 {
                0xffffff
            } else {
                let tint = if vine || bamboo {
                    Tint::Foliage
                } else {
                    Tint::Grass
                };
                tints.resolve(tint, span, [wx, wz], &context.biomes)
            };
            if let Some(tint) = q.color {
                let part = |n: u32| (((rgb >> n) & 255) * ((tint as u32 >> n) & 255) / 255) << n;
                rgb = part(16) | part(8) | part(0);
            }
            let shade = if q.shade {
                crate::mesher::cardinal_shade(
                    self.looks == 2,
                    q.shade_direction_override.unwrap_or(q.facing),
                )
            } else {
                1.0
            };
            let layer = face.layer as u16 | if face.opaque { OPAQUE_LAYER } else { 0 };
            let color = far_color(rgb, shade, (tier, emission), None, self.shader_pack);
            mesh.note_sprite_layer(layer);
            let (out, looks) = if face.translucent {
                (&mut mesh.translucent, &mut mesh.translucent_looks)
            } else {
                (&mut mesh.solid, &mut mesh.solid_looks)
            };
            if self.looks != 0 {
                looks.resize(out.len() / 4, crate::mesher::QuadLook::default());
                looks.push(crate::mesher::QuadLook::new(
                    rgb,
                    shade,
                    q.facing as u32,
                    [1.; 4],
                ));
            }
            // Only a complete vertical tile can be merged. For a custom
            // model with a different shape, draw the top block unscaled.
            let merge = extra > 0.
                && q.positions.iter().zip(q.uv).all(|(point, uv)| {
                    (point[1] == 0. || point[1] == 1.) && (point[1] + uv[1] - 1.).abs() < 0.002
                });
            let foot = bamboo && q.positions.iter().all(|p| p[1] == 0.);
            out.extend(q.positions.iter().zip(q.uv).map(|(point, mut uv)| {
                let mut at = std::array::from_fn(|i| (origin[i] + point[i]) + offset[i] as f32);
                let mut source = span.light;
                if foot {
                    source = bottom;
                } else if merge && point[1] == 0. {
                    uv[1] += extra;
                    source = bottom;
                } else {
                    at[1] += extra;
                }
                let light = (source & 255).max(u16::from(q.light[1]) << 4)
                    | (source & 0xff00).max(u16::from(q.light[0].max(emission)) << 12);
                TerrainVertex::tiled(at, uv, layer, color, light)
            }));
        }
    }
    /// `at`: the block column the face covers, for the grass colours that
    /// change across a biome (swamps).
    fn material<L: Look>(
        &mut self,
        span: &Span,
        direction: Direction,
        at: [i32; 2],
        context: &WorkerContext,
        detailed: bool,
        style: interior::Style,
        tints: &mut TileTints<'_>,
    ) -> (Material<L>, bool) {
        let styles = *self
            .styles
            .entry((span.state, direction as u8))
            .or_insert_with(|| {
                let assets = &context.assets;
                let state = assets.registry.state(span.state);
                let name = state.map_or("", |s| s.name.as_str());
                if super::surface_plant(name) || super::hanging_plant(name) {
                    // Decorations on a neighbouring column never seal a wall.
                    return Styles {
                        bamboo: false,
                        leaves: false,
                        occluder: false,
                        faces: [None; 2],
                        fluid: 0,
                        opaque: false,
                        inset: 0,
                    };
                }
                let fluid = match name {
                    "minecraft:water" | "minecraft:bubble_column" => 1,
                    "minecraft:lava" => 2,
                    _ if super::water_plant(name) => 1,
                    _ => 0,
                };
                if fluid != 0 {
                    let sprite = match (fluid, direction) {
                        (1, Direction::Up | Direction::Down) => "block/water_still",
                        (1, _) => "block/water_flow",
                        _ => "block/lava_still",
                    };
                    let render = &context.render;
                    let layer = render
                        .sprite_layers
                        .get(sprite)
                        .or_else(|| render.sprite_layers.get(&format!("minecraft:{sprite}")))
                        .copied()
                        .unwrap_or(0) as u16;
                    return Styles {
                        bamboo: false,
                        leaves: false,
                        occluder: false,
                        faces: [
                            Some(Style {
                                layer,
                                tint: if fluid == 1 { Tint::Water } else { Tint::None },
                                translucent: fluid == 1,
                            }),
                            None,
                        ],
                        fluid,
                        opaque: fluid == 2,
                        // Like snow, the inset is a property of the state.
                        // Source water (including kelp) and falling water
                        // both have amount 8. A thin stream can have only 1.
                        inset: if name == "minecraft:water" {
                            state
                                .and_then(|state| {
                                    horizon_world::fluid::FluidState::from_block(state).ok()
                                })
                                .map_or(0, |water| 8 - water.amount())
                        } else {
                            0
                        },
                    };
                }
                let leaves = name.ends_with("_leaves");
                let tint = match name.strip_prefix("minecraft:").unwrap_or(name) {
                    "spruce_leaves" => Tint::Constant(0x61_9961),
                    "birch_leaves" => Tint::Constant(0x80_A755),
                    // Cherry (and other pre-coloured) leaves: the texture is
                    // already pink; biome foliage tint turns a grove yellow (#4688).
                    "cherry_leaves"
                    | "azalea_leaves"
                    | "flowering_azalea_leaves"
                    | "pale_oak_leaves" => Tint::None,
                    "leaf_litter" => Tint::Dry,
                    _ if leaves => Tint::Foliage,
                    _ => Tint::Grass,
                };
                let models = context
                    .render
                    .model_catalog
                    .collect(span.state, BlockPos::new(0, 0, 0))
                    .ok();
                let opaque = leaves
                    || models
                        .iter()
                        .flatten()
                        .flat_map(|(_, model)| &model.faces)
                        .any(|face| !face.translucent);
                let mut matching = models
                    .iter()
                    .flatten()
                    .flat_map(|(_, model)| &model.faces)
                    .filter(|face| face.quad.facing == direction);
                let mut faces = [None; 2];
                for slot in &mut faces {
                    let Some(face) = matching.next() else { break };
                    *slot = Some(Style {
                        // Cache the actual texture. The same worker can
                        // draw both full-size foliage and a coarse canopy.
                        layer: face.layer as u16 | if face.opaque { OPAQUE_LAYER } else { 0 },
                        tint: if face.quad.tint_index >= 0 {
                            tint
                        } else {
                            Tint::None
                        },
                        translucent: face.translucent && !leaves,
                    });
                    // Grass's tinted side overlay must follow its untinted base.
                    if name != "minecraft:grass_block"
                        || matches!(direction, Direction::Up | Direction::Down)
                    {
                        break;
                    }
                }
                // The state is part of the style key. Read the layer count
                // once per state and direction, never per face.
                let inset = if name == "minecraft:snow" {
                    let layers = assets
                        .registry
                        .state(span.state)
                        .and_then(|s| s.properties.get("layers"))
                        .and_then(|n| n.parse::<u8>().ok())
                        .unwrap_or(1);
                    8 - layers.clamp(1, 8)
                } else {
                    0
                };
                Styles {
                    bamboo: name == "minecraft:bamboo",
                    leaves,
                    occluder: context
                        .tables
                        .facts(span.state)
                        .is_some_and(|info| info.shade <= 0.2),
                    inset,
                    opaque,
                    faces,
                    fluid,
                }
            });
        let looks = self.looks;
        let fluid = styles.fluid != 0;
        let shade = match direction {
            Direction::Up => 1.0,
            Direction::Down => 0.5,
            Direction::North | Direction::South => 0.8,
            Direction::West | Direction::East => 0.6,
        };
        let emission = context.tables.facts(span.state).map_or(0, |f| f.emission);
        let mut spatial = false;
        let material = Material {
            faces: styles.faces.map(|face| {
                face.map(|face| {
                    let rgb = match face.tint {
                        Tint::None => 0xffffff,
                        Tint::Constant(color) => color,
                        tint => {
                            spatial |= tint == Tint::Grass || tints.radius != 0;
                            tints.resolve(tint, span, at, &context.biomes)
                        }
                    };
                    let color = far_color(
                        rgb,
                        shade,
                        (context.tables.hdr_tier(span.state), emission),
                        fluid.then_some(direction),
                        self.shader_pack,
                    );
                    Paint {
                        look: L::make(|| far_look(looks, rgb, direction, fluid)),
                        layer: face.layer
                            | if styles.leaves && !style.cutout {
                                OPAQUE_LAYER
                            } else {
                                0
                            },
                        light: span.light,
                        color,
                        translucent: face.translucent,
                    }
                })
            }),
            fluid: styles.fluid,
            // A narrow stem in the neighbouring halo cannot hide a wall.
            opaque: styles.opaque && !(detailed && styles.bamboo),
            inset: styles.inset,
            occlusion: Occlusion::new(
                styles.occluder,
                style.smooth
                    && !self.shader_pack
                    && looks == 0
                    && !fluid
                    && styles.opaque
                    && direction != Direction::Down
                    && emission == 0,
            )
            .with_leaf(styles.leaves, style.cutout, style.inside),
        };
        (material, spatial)
    }
}

/// A far face's vertex colour: tint 0xRRGGBB times `shade`, with its block's HDR tier and light
/// level (`light`, from `MeshTables::hdr_tier` and the block's emission) as the section mesher
/// writes them, so a light source keeps shining across the LOD boundary; and the same fluid flag
/// on a `fluid` face, so the material stage's water reaches the distant tiles too. A
/// `shader_pack` takes the `shaders/` format (`crate::mesher::for_shaders_format`).
fn far_color(
    rgb: u32,
    shade: f32,
    light: (u8, u8),
    fluid: Option<Direction>,
    shader_pack: bool,
) -> u32 {
    // The colour keeps the Overworld's shades in every dimension; a shader pack's `shade` is the
    // dimension's.
    let channel = |shift: u32| (((rgb >> shift) & 255u32) as f32 * shade) as u32;
    let color = crate::mesher::giving_off(
        crate::mesher::emitting(
            channel(16) | channel(8) << 8 | channel(0) << 16 | 0xff000000,
            light.0,
        ),
        light.1,
    );
    if shader_pack {
        crate::mesher::for_shaders_format(color, fluid.map(|d| d as usize))
    } else if fluid.is_some() {
        as_fluid(color)
    } else {
        color
    }
}

/// The top vertex of a far tile of one block whose HDR tier and light level are `light`, on
/// sprite `layer`, as the LOD mesher emits it for a pack that isn't `shaders/`.
#[cfg(test)]
pub(crate) fn far_top_vertex(light: (u8, u8), layer: u16) -> TerrainVertex {
    let span = Span {
        min: 0,
        max: 4,
        state: BlockStateId(1),
        biome: 0,
        light: 240,
    };
    let columns: Vec<[Span; 1]> = vec![[span]; CELLS * CELLS];
    let refs: Vec<&[Span]> = columns.iter().map(|s| s.as_slice()).collect();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 0,
    };
    let paint = |s: &Span, _, _| Material::<()> {
        faces: [
            Some(Paint {
                layer,
                light: s.light,
                color: far_color(0xffffff, 1.0, light, None, false),
                translucent: false,
                look: (),
            }),
            None,
        ],
        fluid: 0,
        opaque: true,
        inset: 0,
        occlusion: Occlusion::default(),
    };
    let (no_edges, covered) = (Default::default(), FxHashSet::default());
    let mesh = mesh_columns_with_edges(key, &refs, &covered, None, &no_edges, &[], paint);
    let top = mesh.solid.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
    let quads = mesh.solid.as_chunks::<4>().0;
    quads
        .iter()
        .find(|q| q.iter().all(|v| v.pos[1] == top))
        .unwrap()[0]
}

/// A far face's `QuadLook` words (`Mesher::looks`: 0 none, 1 the Overworld's shades, 2 the
/// Nether's) for its tint 0xRRGGBB: no ambient occlusion. A `fluid`'s side has the top's shade
/// times the side's, as the section mesher gives it.
pub(crate) fn far_look(looks: u8, rgb: u32, direction: Direction, fluid: bool) -> [u32; 2] {
    if looks == 0 {
        return [0; 2];
    }
    let nether = looks == 2;
    let mut shade = crate::mesher::cardinal_shade(nether, direction);
    if fluid && !matches!(direction, Direction::Up | Direction::Down) {
        shade *= crate::mesher::cardinal_shade(nether, Direction::Up);
    }
    crate::mesher::QuadLook::new(rgb, shade, direction as u32, [1.0; 4]).0
}

struct Segment<'a, L> {
    span: &'a Span,
    min: f32,
    max: f32,
    material: Material<L>,
    top: bool,
    bottom: bool,
}
/// The tile and its one-cell border. Missing neighbours cast no shadow.
/// Corner probes only touch block centres, so a bit per height covers
/// ordinary worlds. Keep spans for taller custom dimensions.
struct Ambient<'a, L> {
    grid: [&'a [Segment<'a, L>]; (CELLS + 2) * (CELLS + 2)],
    masks: Vec<[u64; 6]>,
}

impl<L> Ambient<'_, L> {
    fn mask(column: &[Segment<'_, L>]) -> [u64; 6] {
        let mut bits = [0; 6];
        for segment in column {
            if !segment.material.occlusion.casts() {
                continue;
            }
            let mut at = (segment.min as i32 + 64).max(0) as usize;
            let end = ((segment.max - 0.5).ceil() as i32 + 64).clamp(0, 384) as usize;
            while at < end {
                let word = at >> 6;
                let to = end.min((word + 1) << 6);
                bits[word] |= (u64::MAX << (at & 63)) & (u64::MAX >> (63 - ((to - 1) & 63)));
                at = to;
            }
        }
        bits
    }
    fn blocked(&self, x: i32, y: f32, z: i32) -> bool {
        let index = (z + 1) as usize * (CELLS + 2) + (x + 1) as usize;
        let bit = (y - 0.5) as i32 + 64;
        if (0..384).contains(&bit) {
            return self.masks[index][bit as usize >> 6] & (1 << (bit & 63)) != 0;
        }
        self.grid[index]
            .iter()
            .rev()
            .any(|s| s.min <= y && y < s.max && s.material.occlusion.casts())
    }

    /// Corner order is low/high, high/high, high/low, low/low in U and V.
    /// Two direct neighbours and a diagonal shade each corner. Two closed
    /// sides hide the diagonal. Each occluder contributes (1 - 0.2) / 4.
    fn top(&self, r: Rect, y: f32) -> u8 {
        let x = r.u0 as i32;
        let z = r.v0 as i32;
        let occupied = |u, v| self.blocked(x + u, y.floor() + 0.5, z + v);
        let (w, e) = (occupied(-1, 0), occupied(1, 0));
        let (n, s) = (occupied(0, -1), occupied(0, 1));
        corner(w, s, occupied(-1, 1))
            | corner(e, s, occupied(1, 1)) << 2
            | corner(e, n, occupied(1, -1)) << 4
            | corner(w, n, occupied(-1, -1)) << 6
    }

    fn wall(&self, direction: Direction, plane: f32, rect: Rect) -> u8 {
        let face =
            plane as i32 - i32::from(matches!(direction, Direction::West | Direction::North));
        let along = rect.u0 as i32;
        let occupied = |u, y| {
            if matches!(direction, Direction::West | Direction::East) {
                self.blocked(face, y, along + u)
            } else {
                self.blocked(along + u, y, face)
            }
        };
        let pair = |y, dy| {
            let v = occupied(0, y + dy);
            let shade = |u| corner(occupied(u, y), v, occupied(u, y + dy));
            (shade(-1), shade(1))
        };
        let (tl, tr) = pair(rect.v1.ceil() - 0.5, 1.0);
        let (bl, br) = pair(rect.v0.floor() + 0.5, -1.0);
        tl | tr << 2 | br << 4 | bl << 6
    }
}

fn corner(a: bool, b: bool, diagonal: bool) -> u8 {
    u8::from(a) + u8::from(b) + u8::from((a && b) || diagonal)
}

/// Mean contribution of the four axial neighbours to a cubic face's
/// ambient occlusion. Each covers two corners with (1 - 0.2) / 4 weight.
/// Preserve the emission/HDR byte and the single-colour packed layout.
fn shade_cap<L>(material: &mut Material<L>, blocked: u32) {
    if blocked == 0 {
        return;
    }
    for paint in material.faces.iter_mut().flatten() {
        let channel =
            |shift: u32| ((((paint.color >> shift) & 255) * (10 - blocked) + 5) / 10) << shift;
        paint.color = (paint.color & 0xff00_0000) | channel(0) | channel(8) | channel(16);
    }
}

fn hides<L>(
    neighbor: &Span,
    material: Material<L>,
    current: &Span,
    current_material: Material<L>,
) -> bool {
    // Native fancy leaves expose the next layer even between two
    // otherwise identical states. Keep the cheaper shell in culling modes.
    if current_material.occlusion.interior() && material.occlusion.cutout_leaf() {
        return false;
    }
    (material.opaque
        && (!material.occlusion.cutout_leaf() || current_material.occlusion.cutout_leaf()))
        || neighbor.state == current.state
        || (material.fluid != 0 && material.fluid == current_material.fluid)
}

/// What faces merge by. The colour's alpha holds the HDR class and the block's light level
/// (`mesher::giving_off`), which a pack's `emission` reads, so faces of other levels stay apart.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FaceKey {
    blocked: u8,
    direction: Direction,
    plane: u32,
    overlay: u8,
    layer: u16,
    light: u16,
    color: u32,
    flags: FaceFlags,
}
/// These flags occupy the existing final byte of the 16-byte face key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FaceFlags(u8);
impl FaceFlags {
    const WATER: Self = Self(2 | 4);
    const WATER_BOTH_SIDES: Self = Self(2 | 4 | 8);
    fn new(translucent: bool, mirror: bool) -> Self {
        Self(u8::from(translucent) << 1 | u8::from(mirror))
    }
    fn translucent(self) -> bool {
        self.0 & 2 != 0
    }
    fn mirror(self) -> bool {
        self.0 & 1 != 0
    }
    fn water(self) -> bool {
        self.0 & 4 != 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
}
/// Faces by what they merge by: their key and their look (`Look`).
type FaceOrder = (u64, u64);
type Faces<L> = Vec<((FaceOrder, L), Rect)>;
impl FaceKey {
    // Store the fields in comparison order, so equal planes can
    // be grouped with two word comparisons and no per-group allocation.
    fn order(self) -> FaceOrder {
        debug_assert!(self.overlay < 16 && (self.direction as u8) < 16);
        let hi = u64::from(self.blocked) << 56
            | (self.direction as u64) << 52
            | u64::from(self.plane) << 20
            | u64::from(self.overlay) << 16
            | u64::from(self.layer);
        let lo = u64::from(self.light) << 40 | u64::from(self.color) << 8 | u64::from(self.flags.0);
        (hi, lo)
    }
    fn from_order((hi, lo): FaceOrder) -> Self {
        Self {
            blocked: (hi >> 56) as u8,
            direction: Direction::ALL[((hi >> 52) & 15) as usize],
            plane: (hi >> 20) as u32,
            overlay: ((hi >> 16) & 15) as u8,
            layer: hi as u16,
            light: (lo >> 40) as u16,
            color: (lo >> 8) as u32,
            flags: FaceFlags(lo as u8),
        }
    }
}
fn add_face<L: Look>(
    faces: &mut Faces<L>,
    direction: Direction,
    plane: f32,
    rect: Rect,
    material: Material<L>,
    blocked: u8,
) {
    for (overlay, paint) in material.faces.into_iter().enumerate() {
        let Some(paint) = paint else { continue };
        let key = FaceKey {
            blocked,
            direction,
            plane: plane.to_bits(),
            overlay: overlay as u8,
            layer: paint.layer,
            light: paint.light,
            color: paint.color,
            // The native leaf cube uses +Z on top and the opposite U
            // direction on north and east. Mirrored holes reveal the
            // wrong blocks even when the silhouette is identical.
            flags: if material.fluid == 1 {
                FaceFlags::WATER
            } else {
                FaceFlags::new(
                    paint.translucent,
                    material.occlusion.leaf()
                        && matches!(
                            direction,
                            Direction::Up | Direction::North | Direction::East
                        ),
                )
            },
        };
        faces.push(((key.order(), paint.look), rect));
    }
}

#[cfg(test)]
fn mesh_columns(
    key: TileKey,
    columns: &[Column],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<()>,
) -> SectionMesh {
    mesh_columns_with_neighbors(key, columns, covered, covered_bounds, &[], material)
}
#[cfg(test)]
fn mesh_columns_with_neighbors(
    key: TileKey,
    columns: &[Column],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    neighbors: &[Column],
    material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<()>,
) -> SectionMesh {
    assert!(neighbors.is_empty() || neighbors.len() == 4 * CELLS);
    let stride = key.size() / CELLS as i32;
    let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
    let edges = std::array::from_fn(|side| {
        neighbors
            .get(side * CELLS..(side + 1) * CELLS)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .map(|(row, column)| EdgeColumn {
                start: row as i32 * stride,
                end: (row as i32 + 1) * stride,
                spans: column.spans.as_slice(),
                unknown: false,
            })
            .collect()
    });
    mesh_columns_with_edges::<()>(
        key,
        &columns,
        covered,
        covered_bounds,
        &edges,
        &[],
        material,
    )
}
/// At this width individual strata are too thin to resolve. Keep the
/// silhouette, one large exposed opening and the water above either bed.
const COARSE_LEVEL: u8 = 6;

fn coarse_column(column: &[Span], stride: i32, mut fluid: impl FnMut(&Span) -> bool) -> Spans {
    let mut spans = Spans::new();
    // At the split a cell is about 8–16 pixels wide. Ignore subpixel
    // gaps and wholly dark strata (e.g. caverns under the Nether roof).
    // Resolve equal openings in favour of the highest. This decision is
    // local to one column so a neighbouring tile sees the same profile.
    let mut gap = (stride / 16).max(1);
    let mut split = 0;
    for (i, pair) in column.windows(2).enumerate() {
        let height = i32::from(pair[1].min) - i32::from(pair[0].max);
        if height >= gap && pair[0].light & 0xf0 != 0 {
            gap = height;
            split = i + 1;
        }
    }
    let (below, above) = column.split_at(split);
    for layer in [below, above] {
        let Some(&top) = layer.last() else { continue };
        let min = layer[0].min;
        if fluid(&top)
            && let Some(bed) = layer.iter().rev().skip(1).find(|s| !fluid(s))
        {
            spans.push(Span { min, ..*bed });
            spans.push(Span {
                min: bed.max,
                ..top
            });
        } else {
            spans.push(Span { min, ..top });
        }
    }
    spans
}
fn mesh_columns_with_edges<L: Look>(
    key: TileKey,
    columns: &[&[Span]],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    neighbors: &[Vec<EdgeColumn<'_>>; 4],
    finer: &[TileKey],
    material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<L>,
) -> SectionMesh {
    mesh_columns_cached(
        key,
        columns,
        covered,
        covered_bounds,
        neighbors,
        finer,
        None,
        material,
    )
}
#[allow(clippy::too_many_arguments)]
fn mesh_columns_cached<L: Look>(
    key: TileKey,
    columns: &[&[Span]],
    covered: &FxHashSet<(i32, i32)>,
    covered_bounds: Option<[i32; 4]>,
    neighbors: &[Vec<EdgeColumn<'_>>; 4],
    finer: &[TileKey],
    cache: Option<(&interior::Cache<L>, interior::Style)>,
    mut material: impl FnMut(&Span, Direction, [i32; 2]) -> Material<L>,
) -> SectionMesh {
    assert_eq!(columns.len(), CELLS * CELLS);
    let stride = key.size() / CELLS as i32;
    // The simplified columns are built here and borrowed like the tile's own.
    let coarse_columns: Vec<Spans>;
    let coarse_refs: Vec<&[Span]>;
    let coarse_edges: [Vec<Spans>; 4];
    let coarse_neighbors: [Vec<EdgeColumn<'_>>; 4];
    let (columns, neighbors) = if key.level >= COARSE_LEVEL {
        let [ox, _, oz] = key.origin();
        let mut fluid = |span: &Span| material(span, Direction::Up, [ox, oz]).fluid != 0;
        coarse_columns = columns
            .iter()
            .map(|column| coarse_column(column, stride, &mut fluid))
            .collect();
        coarse_edges = neighbors.each_ref().map(|side| {
            side.iter()
                .map(|edge| coarse_column(edge.spans, stride, &mut fluid))
                .collect()
        });
        coarse_refs = coarse_columns.iter().map(Spans::as_slice).collect();
        coarse_neighbors = std::array::from_fn(|side| {
            neighbors[side]
                .iter()
                .zip(&coarse_edges[side])
                .map(|(edge, spans)| EdgeColumn {
                    start: edge.start,
                    end: edge.end,
                    spans: spans.as_slice(),
                    unknown: edge.unknown,
                })
                .collect()
        });
        (&coarse_refs[..], &coarse_neighbors)
    } else {
        (columns, neighbors)
    };
    let mut count = CELLS * CELLS;
    let edge_offsets = std::array::from_fn::<_, 4, _>(|side| {
        let start = count;
        count += neighbors[side].len();
        start
    });
    let [ox, _, oz] = key.origin();
    // A cell meets full-detail or finer terrain: it is meshed in smaller steps.
    let cell_step = |x: usize, z: usize| {
        let (wx, wz) = (ox + x as i32 * stride, oz + z as i32 * stride);
        let overlaps = covered_bounds.is_some_and(|[x0, z0, x1, z1]| {
            wx < x1 && wx + stride > x0 && wz < z1 && wz + stride > z0
        });
        let mut step = if overlaps { stride.min(16) } else { stride };
        for other in finer {
            let [x, _, z] = other.origin();
            if wx < x + other.size() && x < wx + stride && wz < z + other.size() && z < wz + stride
            {
                step = step.min(other.size());
            }
        }
        // The cells of the coarsest tiles are thousands of blocks wide: a
        // few steps each keep the work bounded, the cut around finer terrain
        // coarse for as long as such a tile stands in for its children.
        step.max(stride / MAX_STEPS)
    };
    // Neighbour and gap probes only classify materials. Give them a
    // coordinate outside this tile so they never populate its tint cache.
    let probe = [ox - 1, oz];
    let filled = fill_buried_gaps(
        columns,
        neighbors,
        stride,
        |x, z| cell_step(x, z) == stride,
        |span| material(span, Direction::Up, probe),
    );
    let cache = cache.filter(|_| {
        if key.level > 1 || !finer.is_empty() {
            return false;
        }
        // Never use a cache through a near cutout. A near tile touching
        // the outer edge affects the freshly generated perimeter only.
        let n = 1 << key.level;
        (0..n).all(|z| (0..n).all(|x| !covered.contains(&(key.x * n + x, key.z * n + z))))
    });
    // Edge samples can change without any change to the tile itself.
    let border = cache.map_or(1, |(_, style)| usize::from(style.blend).max(1));
    let hit = cache.and_then(|(pool, style)| pool.take(key, &filled, style));
    // A cell's faces take the colours at its centre. The tile's neighbours'
    // columns only hide faces, so their colours never show.
    let centre = |i: usize| {
        if i < CELLS * CELLS {
            [
                ox + (i % CELLS) as i32 * stride + stride / 2,
                oz + (i / CELLS) as i32 * stride + stride / 2,
            ]
        } else {
            probe
        }
    };
    let mut materials = Vec::new();
    // One contiguous segment buffer for the entire tile and its four
    // edges. Even single-span cells used to allocate a Vec apiece here.
    let inputs = filled
        .iter()
        .map(FilledSpans::as_slice)
        .chain(neighbors.iter().flatten().map(|edge| edge.spans));
    let mut offsets = Vec::with_capacity(count + 1);
    let mut segments: Vec<Segment<'_, L>> =
        Vec::with_capacity(inputs.clone().map(<[Span]>::len).sum());
    for (index, column) in inputs.enumerate() {
        offsets.push(segments.len());
        if hit.is_some()
            && (border + 1..CELLS - border - 1).contains(&(index % CELLS))
            && (border + 1..CELLS - border - 1).contains(&(index / CELLS))
        {
            // The new border still needs its immediate neighbours.
            continue;
        }
        let at = centre(index);
        materials.clear();
        materials.extend(column.iter().map(|s| material(s, Direction::Up, at)));
        segments.extend(
            column
                .iter()
                .enumerate()
                .filter(|(_, span)| span.min < span.max)
                .map(|(i, span)| {
                    let current = materials[i];
                    let top = !column.get(i + 1).is_some_and(|next| {
                        next.min == span.max && hides(next, materials[i + 1], span, current)
                    });
                    let bottom = i == 0
                        || !(column[i - 1].max == span.min
                            && hides(&column[i - 1], materials[i - 1], span, current));
                    Segment {
                        span,
                        min: f32::from(span.min),
                        max: f32::from(span.max)
                            - if current.fluid == 1 && top {
                                // FluidRenderer leaves a 0.001 gap below the
                                // surface. Keep the same height on the sides.
                                (1. + f32::from(current.inset)) / 9. + 0.001
                            } else if current.fluid != 0 && top {
                                1.0 / 9.0
                            } else if top && current.inset != 0 {
                                f32::from(current.inset) / 8.0
                            } else {
                                0.0
                            },
                        material: current,
                        top,
                        bottom,
                    }
                }),
        );
    }
    offsets.push(segments.len());
    let prepared = |idx: usize| &segments[offsets[idx]..offsets[idx + 1]];
    // Fine cells show individual corners at this distance. Coarser cells
    // retain their single face colour and can merge across the full tile.
    let ambient =
        (stride == 1 && segments.iter().any(|s| s.material.occlusion.receives())).then(|| {
            let mut grid = [&[][..]; (CELLS + 2) * (CELLS + 2)];
            let at = |x: usize, z: usize| z * (CELLS + 2) + x;
            for z in 0..CELLS {
                for x in 0..CELLS {
                    grid[at(x + 1, z + 1)] = prepared(z * CELLS + x);
                }
            }
            for (side, columns) in neighbors.iter().enumerate() {
                for (i, col) in columns.iter().enumerate() {
                    if col.unknown {
                        continue;
                    }
                    for k in col.start.max(0)..col.end.min(CELLS as i32) {
                        let along = k as usize + 1;
                        let index = match side {
                            0 => at(0, along),
                            1 => at(CELLS + 1, along),
                            2 => at(along, 0),
                            _ => at(along, CELLS + 1),
                        };
                        grid[index] = prepared(edge_offsets[side] + i);
                    }
                }
            }
            let masks = grid.iter().map(|c| Ambient::mask(c)).collect();
            Ambient { grid, masks }
        });
    let mut faces =
        Faces::<L>::with_capacity(CELLS * CELLS * 2 + hit.as_ref().map_or(0, |old| old.len()));
    let mut ranges = [(0usize, 0usize); CELLS];
    let finer_keys: FxHashSet<_> = finer.iter().copied().collect();
    let mut finer_levels: Vec<_> = finer.iter().map(|key| key.level).collect();
    finer_levels.sort_unstable();
    finer_levels.dedup();
    let is_covered = |x: i32, z: i32| {
        covered.contains(&(x.div_euclid(16), z.div_euclid(16)))
            || finer_levels.iter().any(|&level| {
                let size = 16 << level;
                finer_keys.contains(&TileKey {
                    x: x.div_euclid(size),
                    z: z.div_euclid(size),
                    level,
                })
            })
    };
    // A fine tile is one complete chunk. Only the outer row can
    // touch a different covered chunk. Resolve the five lookups once
    // instead of probing the same hash buckets for every column.
    let fine_cut = (key.level == 0 && finer.is_empty()).then(|| {
        [
            covered.contains(&(key.x, key.z)),
            covered.contains(&(key.x - 1, key.z)),
            covered.contains(&(key.x + 1, key.z)),
            covered.contains(&(key.x, key.z - 1)),
            covered.contains(&(key.x, key.z + 1)),
        ]
    });
    for (z, range) in ranges.iter_mut().enumerate() {
        for x in 0..CELLS {
            if cache.is_some() && (border..CELLS - border).contains(&z) {
                if x == border {
                    range.0 = faces.len();
                }
                if x + border == CELLS {
                    range.1 = faces.len();
                }
                if (border..CELLS - border).contains(&x)
                    && let Some(rows) = &hit
                {
                    if x == border {
                        faces.extend_from_slice(rows.row(z));
                    }
                    continue;
                }
            }
            let (wx, wz) = (ox + x as i32 * stride, oz + z as i32 * stride);
            let step = cell_step(x, z);
            let column = prepared(z * CELLS + x);
            let own_sky = column.last().map_or(0, |top| top.span.light & 0xff);
            for dz in (0..stride).step_by(step as usize) {
                for dx in (0..stride).step_by(step as usize) {
                    if fine_cut.map_or_else(|| is_covered(wx + dx, wz + dz), |v| v[0]) {
                        continue;
                    }
                    let (x0, z0) = (
                        (x as i32 * stride + dx) as f32,
                        (z as i32 * stride + dz) as f32,
                    );
                    let (x1, z1) = (x0 + step as f32, z0 + step as f32);
                    // The near cutout and finer footprints depend on XZ,
                    // not on a layer's height. Check each side once.
                    let covered_sides = if let Some([_, west, east, north, south]) = fine_cut {
                        [
                            x == 0 && west,
                            x + 1 == CELLS && east,
                            z == 0 && north,
                            z + 1 == CELLS && south,
                        ]
                    } else {
                        [
                            is_covered(wx + dx - 1, wz + dz),
                            is_covered(wx + dx + step, wz + dz),
                            is_covered(wx + dx, wz + dz - 1),
                            is_covered(wx + dx, wz + dz + step),
                        ]
                    };
                    // Walk the four neighbouring columns in step with
                    // ours. Retain the last span for its outgoing sky light.
                    let mut starts = [0; 4];
                    let mut previous = f32::NEG_INFINITY;
                    for segment in column {
                        if segment.min < previous {
                            starts = [0; 4];
                        }
                        previous = segment.min;
                        // One run can represent many stacked leaf blocks.
                        // Restore the missing internal caps in the fancy
                        // mode. Do not expand arbitrary-height custom spans.
                        if segment.material.occlusion.interior()
                            && segment.max - segment.min > 1.
                            && segment.max - segment.min <= 32.
                        {
                            let rect = Rect {
                                u0: x0,
                                u1: x1,
                                v0: z0,
                                v1: z1,
                            };
                            let down =
                                material(segment.span, Direction::Down, centre(z * CELLS + x));
                            for plane in
                                i32::from(segment.span.min) + 1..i32::from(segment.span.max)
                            {
                                add_face(
                                    &mut faces,
                                    Direction::Up,
                                    plane as f32,
                                    rect,
                                    segment.material,
                                    0,
                                );
                                add_face(&mut faces, Direction::Down, plane as f32, rect, down, 0);
                            }
                        }
                        if segment.top {
                            let mut cap = segment.material;
                            if cap.occlusion.receives() && key.level == 1 {
                                let high = segment.max + 0.5;
                                let blocks = |i| {
                                    prepared(i).iter().rev().any(|s| {
                                        s.min <= high
                                            && s.max > high
                                            && s.material.occlusion.casts()
                                    })
                                };
                                let edge = |side: usize, along: usize| {
                                    let at = along as i32 * stride + stride / 2;
                                    neighbors[side].iter().enumerate().any(|(n, col)| {
                                        !col.unknown
                                            && col.start <= at
                                            && at < col.end
                                            && blocks(edge_offsets[side] + n)
                                    })
                                };
                                let idx = z * CELLS + x;
                                let blocked = [
                                    if x == 0 { edge(0, z) } else { blocks(idx - 1) },
                                    if x + 1 == CELLS {
                                        edge(1, z)
                                    } else {
                                        blocks(idx + 1)
                                    },
                                    if z == 0 {
                                        edge(2, x)
                                    } else {
                                        blocks(idx - CELLS)
                                    },
                                    if z + 1 == CELLS {
                                        edge(3, x)
                                    } else {
                                        blocks(idx + CELLS)
                                    },
                                ]
                                .into_iter()
                                .map(u32::from)
                                .sum();
                                shade_cap(&mut cap, blocked);
                            }
                            let rect = Rect {
                                u0: x0,
                                v0: z0,
                                u1: x1,
                                v1: z1,
                            };
                            let blocked = ambient
                                .as_ref()
                                .filter(|_| cap.occlusion.receives())
                                .map_or(0, |a| a.top(rect, segment.max));
                            add_face(&mut faces, Direction::Up, segment.max, rect, cap, blocked);
                        }
                        if segment.bottom {
                            add_face(
                                &mut faces,
                                Direction::Down,
                                segment.min,
                                Rect {
                                    u0: x0,
                                    v0: z0,
                                    u1: x1,
                                    v1: z1,
                                },
                                material(segment.span, Direction::Down, centre(z * CELLS + x)),
                                0,
                            );
                        }
                        for (side, (direction, nx, nz, edge, near, plane, u0, u1)) in [
                            (
                                Direction::West,
                                x as i32 - 1,
                                z as i32,
                                dx == 0,
                                covered_sides[0],
                                x0,
                                z0,
                                z1,
                            ),
                            (
                                Direction::East,
                                x as i32 + 1,
                                z as i32,
                                dx + step == stride,
                                covered_sides[1],
                                x1,
                                z0,
                                z1,
                            ),
                            (
                                Direction::North,
                                x as i32,
                                z as i32 - 1,
                                dz == 0,
                                covered_sides[2],
                                z0,
                                x0,
                                x1,
                            ),
                            (
                                Direction::South,
                                x as i32,
                                z as i32 + 1,
                                dz + step == stride,
                                covered_sides[3],
                                z1,
                                x0,
                                x1,
                            ),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            // Near meshes may have culled against the real neighbor.
                            // Keep a finite seal where their full-detail area begins:
                            // opaque only, as the near water carries on into the far
                            // water and a seal shows through it as a wall.
                            if near {
                                if segment.material.opaque {
                                    add_side(
                                        &mut faces,
                                        direction,
                                        plane,
                                        u0,
                                        u1,
                                        segment,
                                        &[],
                                        || material(segment.span, direction, centre(z * CELLS + x)),
                                        own_sky,
                                        ambient.as_ref(),
                                    );
                                }
                            } else if !edge {
                                // Two pieces of the same span always hide
                                // each other, regardless of opacity.
                                continue;
                            } else if (0..CELLS as i32).contains(&nx)
                                && (0..CELLS as i32).contains(&nz)
                            {
                                let neighbor = prepared(nz as usize * CELLS + nx as usize);
                                let start = &mut starts[side];
                                while *start + 1 < neighbor.len()
                                    && neighbor[*start].max <= segment.min
                                {
                                    *start += 1;
                                }
                                let remaining = &neighbor[*start..];
                                if let Some(s) = remaining.first()
                                    && s.min <= segment.min
                                    && s.max >= segment.max
                                    && hides(s.span, s.material, segment.span, segment.material)
                                {
                                    continue;
                                }
                                add_side(
                                    &mut faces,
                                    direction,
                                    plane,
                                    u0,
                                    u1,
                                    segment,
                                    remaining,
                                    || material(segment.span, direction, centre(z * CELLS + x)),
                                    own_sky,
                                    ambient.as_ref(),
                                );
                            } else {
                                let edge_side = match direction {
                                    Direction::West => 0,
                                    Direction::East => 1,
                                    Direction::North => 2,
                                    Direction::South => 3,
                                    _ => unreachable!(),
                                };
                                if neighbors[edge_side].is_empty() {
                                    add_side(
                                        &mut faces,
                                        direction,
                                        plane,
                                        u0,
                                        u1,
                                        segment,
                                        &[],
                                        || material(segment.span, direction, centre(z * CELLS + x)),
                                        own_sky,
                                        ambient.as_ref(),
                                    );
                                }
                                // A coarse face can meet several finer columns.
                                // Clip each interval independently to avoid missing walls.
                                for (i, edge) in neighbors[edge_side].iter().enumerate() {
                                    if edge.unknown {
                                        continue;
                                    }
                                    let start = u0.max(edge.start as f32);
                                    let end = u1.min(edge.end as f32);
                                    if start < end {
                                        add_side(
                                            &mut faces,
                                            direction,
                                            plane,
                                            start,
                                            end,
                                            segment,
                                            prepared(edge_offsets[edge_side] + i),
                                            || {
                                                material(
                                                    segment.span,
                                                    direction,
                                                    centre(z * CELLS + x),
                                                )
                                            },
                                            own_sky,
                                            ambient.as_ref(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some((pool, style)) = cache {
        if let Some(old) = hit {
            super::trace::mark("interior", key, old.len() as u64);
            pool.put(old);
        } else {
            pool.remember(key, style, &filled, &faces, &ranges);
        }
    }
    let mut mesh = SectionMesh::default();
    // Keep equal faces in encounter order, including unmergeable
    // corner gradients. Reuse one merge buffer across all planes.
    faces.sort_by_key(|&(key, _)| key);
    let mut rects = Vec::new();
    for group in faces.chunk_by(|a, b| a.0 == b.0) {
        let ((order, look), first) = group[0];
        let mut face = FaceKey::from_order(order);
        // Near and far translucent terrain both cull back faces. Only
        // exposed caps and walls need their reverse winding. Do this
        // after merging and only for one- and two-block cells.
        if key.level <= 1 && face.flags.water() && face.direction != Direction::Down {
            face.flags = FaceFlags::WATER_BOTH_SIDES;
        }
        let key = (face, look);
        if group.len() == 1 {
            emit(&mut mesh, key, first);
            continue;
        }
        rects.clear();
        rects.extend(group.iter().map(|&(_, rect)| rect));
        merge(&mut rects, key.0.blocked);
        for &rect in &rects {
            emit(&mut mesh, key, rect)
        }
    }
    mesh.finish_sprite_layers();
    mesh
}

#[cfg(test)]
mod refinement_tests {
    use super::*;
    #[test]
    fn fallback_mesh_leaves_exactly_the_fine_tiles_footprints_empty() {
        let parent = TileKey {
            x: -1,
            z: -1,
            level: 5,
        };
        // Smaller than one coarse cell, away from the parent's outer edges.
        let fine = TileKey {
            x: -17,
            z: -17,
            level: 0,
        };
        let columns = vec![
            Column {
                surface: None,
                spans: vec![Span {
                    min: 0,
                    max: 8,
                    state: BlockStateId(1),
                    biome: 0,
                    light: 240,
                }]
                .into()
            };
            256
        ];
        let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
        let mesh = mesh_columns_with_edges::<()>(
            parent,
            &columns,
            &FxHashSet::default(),
            None,
            &[Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            &[fine],
            |_, _, _| Material {
                faces: [
                    Some(Paint {
                        layer: 1,
                        light: 240,
                        color: u32::MAX,
                        translucent: false,
                        look: (),
                    }),
                    None,
                ],
                fluid: 0,
                opaque: true,
                inset: 0,
                occlusion: Occlusion::default(),
            },
        );
        let [ox, _, oz] = parent.origin();
        let [fx, _, fz] = fine.origin();
        let mut area = 0.0;
        for quad in mesh.solid.as_chunks::<4>().0 {
            if !quad.iter().all(|v| v.pos[1] == 8.0) {
                continue;
            }
            let a = glam::Vec3::from(quad[0].pos);
            let b = glam::Vec3::from(quad[1].pos);
            let c = glam::Vec3::from(quad[2].pos);
            let normal = (b - a).cross(c - a);
            area += normal.y;
            let min_x = quad.iter().map(|v| v.pos[0]).fold(f32::INFINITY, f32::min) + ox as f32;
            let max_x = quad
                .iter()
                .map(|v| v.pos[0])
                .fold(f32::NEG_INFINITY, f32::max)
                + ox as f32;
            let min_z = quad.iter().map(|v| v.pos[2]).fold(f32::INFINITY, f32::min) + oz as f32;
            let max_z = quad
                .iter()
                .map(|v| v.pos[2])
                .fold(f32::NEG_INFINITY, f32::max)
                + oz as f32;
            assert!(
                !(min_x < (fx + 16) as f32
                    && max_x > fx as f32
                    && min_z < (fz + 16) as f32
                    && max_z > fz as f32)
            );
        }
        assert_eq!(area, (parent.size() * parent.size() - 256) as f32);
    }
    /// A neighbour that is still to come draws no wall against it; an empty
    /// one (out of range) does.
    #[test]
    fn unknown_neighbor_leaves_its_side_out() {
        let key = TileKey {
            x: 0,
            z: 0,
            level: 0,
        };
        let columns = vec![
            Column {
                surface: None,
                spans: vec![Span {
                    min: 0,
                    max: 8,
                    state: BlockStateId(1),
                    biome: 0,
                    light: 240,
                }]
                .into()
            };
            256
        ];
        let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
        let empty = Column::default();
        let east_quads = |unknown: bool| {
            let edge = EdgeColumn {
                start: 0,
                end: 16,
                spans: empty.spans.as_slice(),
                unknown,
            };
            let neighbors = [Vec::new(), vec![edge], Vec::new(), Vec::new()];
            let mesh = mesh_columns_with_edges::<()>(
                key,
                &columns,
                &FxHashSet::default(),
                None,
                &neighbors,
                &[],
                |_, _, _| Material {
                    faces: [
                        Some(Paint {
                            layer: 1,
                            light: 240,
                            color: u32::MAX,
                            translucent: false,
                            look: (),
                        }),
                        None,
                    ],
                    fluid: 0,
                    opaque: true,
                    inset: 0,
                    occlusion: Occlusion::default(),
                },
            );
            mesh.solid
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|quad| quad.iter().all(|v| v.pos[0] == 16.0))
                .count()
        };
        assert!(east_quads(false) > 0, "a wall faces the empty neighbour");
        assert_eq!(east_quads(true), 0, "none faces the unknown one");
    }
}

/// Result of [`fill_buried_gaps`]: borrows unchanged columns directly and
/// keeps changed short columns in inline [`Spans`] without per-column `Vec`
/// allocations.
enum FilledSpans<'a> {
    Borrowed(&'a [Span]),
    Owned(Spans, &'a [Span]),
}
impl FilledSpans<'_> {
    #[inline]
    fn as_slice(&self) -> &[Span] {
        match self {
            Self::Borrowed(spans) => spans,
            Self::Owned(spans, _) => spans.as_slice(),
        }
    }
}
/// The tile's columns with the gaps no open air reaches filled with the
/// material below them, or the fluid above them (kelp and seagrass leave gaps
/// in water): a cave seen from nowhere adds no faces. A gap is open when a
/// neighbouring column's top lies below the gap's top, so that column's open
/// air looks into it, when a gap of the tile's neighbour meets it, or when it
/// meets an open gap of a neighbouring column: the air under a canopy reaches
/// the sky through any clearing, where filling it raised pillars of the floor
/// block. A cutout can expose a gap even without a clearing. Unknown
/// neighbours, and cells that `whole` rejects (they meet
/// full-detail or finer terrain), count as open; those cells keep their gaps.
fn fill_buried_gaps<'a, L>(
    columns: &'a [&'a [Span]],
    neighbors: &'a [Vec<EdgeColumn<'a>>; 4],
    stride: i32,
    whole: impl Fn(usize, usize) -> bool,
    mut material: impl FnMut(&Span) -> Material<L>,
) -> Vec<FilledSpans<'a>> {
    // Solid terrain needs no flood fill. Avoid a table of 256 gap
    // vectors and 256 reachability vectors for these common tiles.
    let has_gap = |pair: &[Span]| pair[0].max < pair[1].min;
    if !columns.iter().any(|spans| spans.windows(2).any(has_gap)) {
        return columns
            .iter()
            .map(|spans| FilledSpans::Borrowed(spans))
            .collect();
    }
    let top = |spans: &[Span]| {
        spans
            .iter()
            .rev()
            .find(|span| span.min < span.max)
            .map_or(i16::MIN, |span| span.max)
    };
    // One contiguous list for the entire flood, including the visited
    // bit. Even a tile with many layers no longer allocates two vectors
    // per column. Column boundaries are indices, not a limit on cave depth.
    struct Gap {
        above: usize,
        lo: i16,
        hi: i16,
        open: bool,
    }
    let meets =
        |(lo, hi): (i16, i16), (other_lo, other_hi): (i16, i16)| lo < other_hi && other_lo < hi;
    let mut tops = [i16::MIN; CELLS * CELLS];
    let mut offsets = [0usize; CELLS * CELLS + 1];
    let mut gaps = Vec::with_capacity(CELLS * CELLS);
    for i in 0..CELLS * CELLS {
        if whole(i % CELLS, i / CELLS) {
            tops[i] = top(columns[i]);
            for (k, pair) in columns[i].windows(2).enumerate() {
                if has_gap(pair) {
                    gaps.push(Gap {
                        above: k + 1,
                        lo: pair[0].max,
                        hi: pair[1].min,
                        open: false,
                    });
                }
            }
        }
        offsets[i + 1] = gaps.len();
    }
    let range = |i: usize| offsets[i]..offsets[i + 1];
    let touching = |side: usize, cell: usize| {
        let (start, end) = (cell as i32 * stride, (cell as i32 + 1) * stride);
        neighbors[side]
            .iter()
            .filter(move |edge| edge.start < end && start < edge.end)
    };
    let edge = |side: usize, cell: usize| {
        touching(side, cell)
            .map(|edge| top(edge.spans))
            .min()
            .unwrap_or(i16::MIN)
    };
    // A gap of the tile's neighbour may be open through tiles this one can't
    // see: it counts as open.
    let edge_gap = |side: usize, cell: usize, gap: (i16, i16)| {
        touching(side, cell).any(|edge| {
            edge.spans
                .windows(2)
                .any(|pair| has_gap(pair) && meets((pair[0].max, pair[1].min), gap))
        })
    };
    let around = |i: usize| {
        let (x, z) = (i % CELLS, i / CELLS);
        [
            (x > 0).then(|| i - 1),
            (x + 1 < CELLS).then(|| i + 1),
            (z > 0).then(|| i - CELLS),
            (z + 1 < CELLS).then(|| i + CELLS),
        ]
        .into_iter()
        .flatten()
    };
    let mut reached = Vec::with_capacity(gaps.len());
    for i in 0..CELLS * CELLS {
        if range(i).is_empty() {
            continue;
        }
        let (x, z) = (i % CELLS, i / CELLS);
        let lowest = [
            if x > 0 { tops[i - 1] } else { edge(0, z) },
            if x + 1 < CELLS {
                tops[i + 1]
            } else {
                edge(1, z)
            },
            if z > 0 { tops[i - CELLS] } else { edge(2, x) },
            if z + 1 < CELLS {
                tops[i + CELLS]
            } else {
                edge(3, x)
            },
        ]
        .into_iter()
        .min()
        .unwrap_or(i16::MIN);
        for g in range(i) {
            let Gap { lo, hi, above, .. } = gaps[g];
            let gap = (lo, hi);
            // A whole tile of treetops can close the flood from above,
            // even though the floor is still visible between the leaves.
            // Preserve the connected air space through cutout walls too.
            let mut through_leaves = || {
                let mut leaf = |span: &Span| material(span).occlusion.cutout_leaf();
                if leaf(&columns[i][above]) || leaf(&columns[i][above - 1]) {
                    return true;
                }
                let mut across =
                    |column: &[Span]| column.iter().any(|s| s.min < hi && lo < s.max && leaf(s));
                around(i).any(|j| across(columns[j]))
                    || (x == 0 && touching(0, z).any(|e| across(e.spans)))
                    || (x + 1 == CELLS && touching(1, z).any(|e| across(e.spans)))
                    || (z == 0 && touching(2, x).any(|e| across(e.spans)))
                    || (z + 1 == CELLS && touching(3, x).any(|e| across(e.spans)))
            };
            if hi > lowest
                || (x == 0 && edge_gap(0, z, gap))
                || (x + 1 == CELLS && edge_gap(1, z, gap))
                || (z == 0 && edge_gap(2, x, gap))
                || (z + 1 == CELLS && edge_gap(3, x, gap))
                || (stride <= 2 && through_leaves())
            {
                gaps[g].open = true;
                reached.push((i, g));
            }
        }
    }
    while let Some((i, g)) = reached.pop() {
        let Gap { lo, hi, .. } = gaps[g];
        for j in around(i) {
            for h in range(j) {
                let other = &mut gaps[h];
                if !other.open && meets((lo, hi), (other.lo, other.hi)) {
                    other.open = true;
                    reached.push((j, h));
                }
            }
        }
    }
    columns
        .iter()
        .enumerate()
        .map(|(i, &spans)| {
            let mut closed = gaps[range(i)].iter().filter(|gap| !gap.open).peekable();
            if closed.peek().is_none() {
                return FilledSpans::Borrowed(spans);
            }
            let mut filled = Spans::with_capacity(spans.len());
            for (k, &span) in spans.iter().enumerate() {
                let mut span = span;
                if closed.next_if(|gap| gap.above == k).is_some()
                    && let Some(below) = filled.last_mut()
                {
                    if material(&span).fluid != 0 {
                        span.min = below.max;
                    } else {
                        below.max = span.min;
                    }
                }
                if let Some(last) = filled.last_mut()
                    && last.max == span.min
                    && last.state == span.state
                    && last.biome == span.biome
                    && last.light == span.light
                {
                    last.max = span.max;
                } else {
                    filled.push(span);
                }
            }
            FilledSpans::Owned(filled, spans)
        })
        .collect()
}

/// Adds the parts of `segment`'s side not hidden by `neighbor`, the column
/// it faces. Parts above the neighbour's top face open air: reduced columns
/// and the seals at full-detail edges expose sides that were buried (their
/// recorded light is a cave's or none), so those take at least the sky light
/// over the top of the neighbour (or of this column, with no neighbour).
fn add_side<L: Look>(
    faces: &mut Faces<L>,
    direction: Direction,
    plane: f32,
    u0: f32,
    u1: f32,
    segment: &Segment<'_, L>,
    neighbor: &[Segment<'_, L>],
    mut side: impl FnMut() -> Material<L>,
    own_sky: u16,
    ambient: Option<&Ambient<'_, L>>,
) {
    let (open, sky) = neighbor.last().map_or((f32::NEG_INFINITY, own_sky), |top| {
        // The fluid's tiny depth offset belongs to the water itself.
        // An opaque bank still splits its light at a packable height
        // (8/9 for sources, nearest eighth for a shallow stream).
        let open = if top.material.fluid == 1 && top.top && segment.material.fluid != 1 {
            if top.material.inset == 0 {
                f32::from(top.span.max) - 1.0 / 9.0
            } else {
                (top.max * 8.0).round() / 8.0
            }
        } else {
            top.max
        };
        (open, top.span.light & 0xff)
    });
    let mut cached = None;
    let mut add = |v0: f32, v1: f32| {
        let side = match cached {
            Some(side) => side,
            None => {
                let side = side();
                cached = Some(side);
                side
            }
        };
        let mut lit = side;
        for paint in lit.faces.iter_mut().flatten() {
            paint.light = (paint.light & 0xff00) | (paint.light & 0xff).max(sky);
        }
        let split = open.clamp(v0, v1);
        for (v0, v1, material) in [(v0, split, side), (split, v1, lit)] {
            if v0 >= v1 {
                continue;
            }
            let rect = Rect { u0, v0, u1, v1 };
            let Some(ambient) = ambient.filter(|_| material.occlusion.receives()) else {
                add_face(faces, direction, plane, rect, material, 0);
                continue;
            };
            // Keep a shadow at the foot of a cliff local to the first
            // block, not spread across a tall merged side. Even the tallest
            // span produces at most three parts, independent of its height.
            let first = (v0.floor() + 1.0).min(v1);
            let last = (v1.ceil() - 1.0).max(first);
            for (lo, hi) in [(v0, first), (first, last), (last, v1)] {
                if lo < hi {
                    let part = Rect {
                        v0: lo,
                        v1: hi,
                        ..rect
                    };
                    let blocked = ambient.wall(direction, plane, part);
                    add_face(faces, direction, plane, part, material, blocked);
                }
            }
        }
    };
    let mut floor = segment.min;
    for next in neighbor {
        if next.max <= floor
            || next.min >= segment.max
            || !hides(next.span, next.material, segment.span, segment.material)
        {
            continue;
        }
        if floor < next.min {
            add(floor, next.min.min(segment.max));
        }
        floor = floor.max(next.max);
        if floor >= segment.max {
            break;
        }
    }
    if floor < segment.max {
        add(floor, segment.max);
    }
}

fn merge(rects: &mut Vec<Rect>, blocked: u8) {
    if rects.len() < 2 {
        return;
    }
    // Interpolation may only extend along an axis of constant brightness.
    let [a, b, c, d] = [0, 2, 4, 6].map(|shift| (blocked >> shift) & 3);
    let horizontal = a == b && d == c;
    let vertical = a == d && b == c;
    if !horizontal && !vertical {
        return;
    }
    rects.sort_unstable_by(|a, b| {
        a.v0.total_cmp(&b.v0)
            .then(a.v1.total_cmp(&b.v1))
            .then(a.u0.total_cmp(&b.u0))
            .then(a.u1.total_cmp(&b.u1))
    });
    let mut end = 0;
    for i in 0..rects.len() {
        let rect = rects[i];
        if horizontal
            && end > 0
            && rects[end - 1].v0 == rect.v0
            && rects[end - 1].v1 == rect.v1
            && rects[end - 1].u1 == rect.u0
        {
            rects[end - 1].u1 = rect.u1;
        } else {
            rects[end] = rect;
            end += 1
        }
    }
    rects.truncate(end);
    rects.sort_unstable_by(|a, b| {
        a.u0.total_cmp(&b.u0)
            .then(a.u1.total_cmp(&b.u1))
            .then(a.v0.total_cmp(&b.v0))
            .then(a.v1.total_cmp(&b.v1))
    });
    end = 0;
    for i in 0..rects.len() {
        let rect = rects[i];
        if vertical
            && end > 0
            && rects[end - 1].u0 == rect.u0
            && rects[end - 1].u1 == rect.u1
            && rects[end - 1].v1 == rect.v0
        {
            rects[end - 1].v1 = rect.v1;
        } else {
            rects[end] = rect;
            end += 1
        }
    }
    rects.truncate(end);
}
/// The widest face `emit` writes, in blocks: its UVs, counted from the face's
/// corner, must stay within `TerrainVertex::tiled`'s range.
const MAX_FACE: f32 = 1024.0;
/// A face that would be more than this many `MAX_FACE` pieces is one quad
/// whose UVs are scaled to fit: a cell of the coarsest tiles is thousands to
/// millions of blocks wide, and the texture repeats within it are far below a
/// pixel.
const MAX_PIECES: f32 = 4.0;
/// Steps along a cell of a tile cut around finer terrain, at most.
const MAX_STEPS: i32 = 32;
fn emit(mesh: &mut SectionMesh, key: (FaceKey, impl Look), rect: Rect) {
    let pieces = ((rect.u1 - rect.u0) / MAX_FACE).ceil() * ((rect.v1 - rect.v0) / MAX_FACE).ceil();
    if pieces > MAX_PIECES {
        let extent = (rect.u1 - rect.u0).max(rect.v1 - rect.v0);
        emit_quad(mesh, key, rect, (MAX_FACE / extent).min(1.0));
        return;
    }
    let mut u0 = rect.u0;
    while u0 < rect.u1 {
        let u1 = rect.u1.min(u0 + MAX_FACE);
        let mut v0 = rect.v0;
        while v0 < rect.v1 {
            let v1 = rect.v1.min(v0 + MAX_FACE);
            emit_quad(mesh, key, Rect { u0, v0, u1, v1 }, 1.0);
            v0 = v1;
        }
        u0 = u1;
    }
}
/// `uv_scale` shrinks the UVs, in blocks from the face's corner, of a face
/// too wide for them.
fn emit_quad(mesh: &mut SectionMesh, grouped: (FaceKey, impl Look), rect: Rect, uv_scale: f32) {
    let (key, look) = (grouped.0, grouped.1.words());
    mesh.note_sprite_layer(key.layer);
    let Rect { u0, v0, u1, v1 } = rect;
    let p = f32::from_bits(key.plane);
    let mut colors = super::packed::corner_colors(key.color, key.blocked);
    if matches!(key.direction, Direction::West | Direction::East) {
        colors.swap(0, 1);
        colors.swap(2, 3);
    }
    let mut points = match key.direction {
        Direction::Up | Direction::Down => [[u0, p, v1], [u1, p, v1], [u1, p, v0], [u0, p, v0]],
        Direction::North | Direction::South => [[u0, v1, p], [u1, v1, p], [u1, v0, p], [u0, v0, p]],
        Direction::West | Direction::East => [[p, v1, u1], [p, v1, u0], [p, v0, u0], [p, v0, u1]],
    };
    if matches!(
        key.direction,
        Direction::Down | Direction::South | Direction::East
    ) {
        colors.reverse();
        points.reverse()
    }
    if look != [0; 2] {
        let (looks, quads) = match key.flags.translucent() {
            true => (&mut mesh.translucent_looks, mesh.translucent.len() / 4),
            false => (&mut mesh.solid_looks, mesh.solid.len() / 4),
        };
        looks.resize(quads, crate::mesher::QuadLook::default());
        looks.push(crate::mesher::QuadLook(look));
        if key.flags == FaceFlags::WATER_BOTH_SIDES {
            looks.push(crate::mesher::QuadLook(look));
        }
    }
    let out = if key.flags.translucent() {
        &mut mesh.translucent
    } else {
        &mut mesh.solid
    };
    // Tile origins are integer multiples of a block, so local coordinates
    // retain the world texture phase without distant-coordinate precision loss;
    // a whole number of blocks off each UV keeps it (terrain.wgsl's `tile_uv`
    // repeats the sprite per block) and counts it from the face's corner.
    // FluidRenderer uses +Z for both horizontal faces. Its flow
    // sprite is twice as wide and tall as a block texture, facing
    // +X on north walls and +Z on east walls.
    let flow = key.flags.water() && !matches!(key.direction, Direction::Up | Direction::Down);
    let uv_scale = if flow { uv_scale * 0.5 } else { uv_scale };
    let uvs = points.map(|pos| match key.direction {
        Direction::Up | Direction::Down if key.flags.water() => [pos[0], pos[2]],
        Direction::South if flow => [-pos[0], -pos[1]],
        Direction::West if flow => [-pos[2], -pos[1]],
        Direction::Up if key.flags.mirror() => [pos[0], pos[2]],
        Direction::North if key.flags.mirror() => [-pos[0], -pos[1]],
        Direction::East if key.flags.mirror() => [-pos[2], -pos[1]],
        Direction::Up | Direction::Down => [pos[0], -pos[2]],
        Direction::North | Direction::South => [pos[0], -pos[1]],
        Direction::West | Direction::East => [pos[2], -pos[1]],
    });
    let corner = [0, 1].map(|i| {
        uvs.iter()
            .map(|uv| uv[i])
            .fold(f32::INFINITY, f32::min)
            .floor()
    });
    out.extend(
        points
            .into_iter()
            .zip(uvs)
            .zip(colors)
            .map(|((pos, uv), color)| {
                TerrainVertex::tiled(
                    pos,
                    [
                        (uv[0] - corner[0]) * uv_scale,
                        (uv[1] - corner[1]) * uv_scale,
                    ],
                    key.layer,
                    color,
                    key.light,
                )
            }),
    );
    if key.flags == FaceFlags::WATER_BOTH_SIDES {
        // Preserve the texture and the original shade as in mesher::fluid.
        let n = out.len();
        out.extend_from_within(n - 4..n);
        // Keep the same diagonal if a shader displaces the corners.
        out[n + 1..].reverse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(min: i16, max: i16, state: u32) -> Span {
        Span {
            min,
            max,
            state: BlockStateId(state),
            biome: 0,
            light: 240,
        }
    }
    fn columns() -> Vec<Column> {
        (0..CELLS * CELLS)
            .map(|_| Column {
                surface: None,
                spans: Spans::new(),
            })
            .collect()
    }
    fn material(span: &Span, _: Direction, _: [i32; 2]) -> Material<()> {
        let water = span.state.0 == 2;
        Material {
            faces: [
                Some(Paint {
                    layer: span.state.0 as u16,
                    light: span.light,
                    color: u32::MAX,
                    translucent: water,
                    look: (),
                }),
                None,
            ],
            fluid: u8::from(water),
            opaque: !water,
            inset: 0,
            occlusion: Occlusion::new(!water, false),
        }
    }
    #[test]
    fn far_block_chunk_coverage_agrees_with_individual_lookups_on_all_sides() {
        let key = TileKey {
            x: -2,
            z: -1,
            level: 0,
        };
        let offscreen = TileKey {
            x: 90,
            z: 33,
            level: 0,
        };
        let cols: Vec<_> = (0..CELLS * CELLS)
            .map(|i| [span(5, 10 + (i % 9) as i16, 1), span(19, 21, 2)])
            .collect();
        let columns: Vec<_> = cols.iter().map(|s| s.as_slice()).collect();
        let empty = std::array::from_fn(|_| Vec::new());
        for mask in 0..32 {
            let covered: FxHashSet<_> = [(-2, -1), (-3, -1), (-1, -1), (-2, -2), (-2, 0)]
                .into_iter()
                .enumerate()
                .filter_map(|(i, k)| (mask & (1 << i) != 0).then_some(k))
                .collect();
            let build = |finer: &[TileKey]| {
                mesh_columns_with_edges(key, &columns, &covered, None, &empty, finer, material)
            };
            let quick = build(&[]);
            let slow = build(&[offscreen]);
            for (a, b) in [
                (&quick.solid, &slow.solid),
                (&quick.translucent, &slow.translucent),
            ] {
                assert_eq!(
                    bytemuck::cast_slice::<_, u8>(a),
                    bytemuck::cast_slice::<_, u8>(b),
                    "coverage {mask}"
                );
            }
        }
    }
    #[test]
    fn far_interior_reuses_only_independent_faces_and_keeps_encounter_order() {
        let pool = Interiors::default();
        for level in [0, 1] {
            let key = TileKey { x: -5, z: 2, level };
            let mut grid = columns();
            for (i, c) in grid.iter_mut().enumerate() {
                let y = 6 + ((i * 13 + i / 16) % 11) as i16;
                c.spans.push(Span {
                    light: ((i % 16) as u16) << 4,
                    ..span(-8, y, 1)
                });
                if i % 4 == 0 {
                    c.spans.push(span(y, 22, 2));
                }
                if i % 7 == 2 {
                    c.spans.push(span(39, 44, 4));
                }
            }
            let check = |grid: &[Column], height: i16, smooth: bool, cut: bool| {
                let mut covered = FxHashSet::default();
                let [ox, _, oz] = key.origin();
                let bounds = cut.then(|| {
                    covered.insert((ox >> 4, oz >> 4));
                    [ox, oz, ox + 16, oz + 16]
                });
                let columns: Vec<&[Span]> = grid.iter().map(|c| c.spans.as_slice()).collect();
                let edge = [span(-8, height, 1)];
                let edges = std::array::from_fn(|side| {
                    (0..key.size())
                        .map(|i| EdgeColumn {
                            start: i,
                            end: i + 1,
                            spans: &edge,
                            unknown: (i + side as i32) % 6 == 0,
                        })
                        .collect()
                });
                let render = |cache| {
                    let mut calls = 0;
                    let m = mesh_columns_cached(
                        key,
                        &columns,
                        &covered,
                        bounds,
                        &edges,
                        &[],
                        cache,
                        |s, d, p| {
                            calls += 1;
                            let mut paint = material(s, d, p);
                            paint.occlusion = Occlusion::new(
                                paint.opaque,
                                smooth && paint.opaque && d != Direction::Down,
                            );
                            paint
                        },
                    );
                    (m, calls)
                };
                let (fresh, a) = render(None);
                let (reused, b) = render(Some((
                    &pool,
                    interior::Style {
                        smooth,
                        cutout: false,
                        inside: false,
                        blend: 2,
                    },
                )));
                for (l, r) in [
                    (&fresh.solid, &reused.solid),
                    (&fresh.translucent, &reused.translucent),
                ] {
                    assert!(
                        bytemuck::cast_slice::<_, u8>(l) == bytemuck::cast_slice::<_, u8>(r),
                        "different face sequence at level {level}, edge {height}, smooth {smooth}, cut {cut}"
                    );
                }
                assert_eq!(fresh.sprite_layers, reused.sprite_layers);
                b < a
            };
            assert!(!check(&grid, 15, true, false));
            assert!(check(&grid, 12, true, false));
            assert!(check(&grid, 22, true, false));
            assert!(!check(&grid, 8, false, false));
            assert!(check(&grid, 31, false, false));
            assert!(!check(&grid, 31, false, true));
            grid[94].spans[0].light += 1;
            assert!(!check(&grid, 31, false, false));
            assert!(check(&grid, 10, false, false));
            pool.clear();
            assert!(!check(&grid, 10, false, false));
        }
    }

    #[test]
    fn far_interior_cannot_keep_a_cave_after_the_last_opening_closes() {
        let mut grid = columns();
        for (i, c) in grid.iter_mut().enumerate() {
            c.spans.push(span(-8, 0, 1));
            c.spans.push(span(6, 12 + (i % 9) as i16, 1));
        }
        let columns: Vec<_> = grid.iter().map(|c| c.spans.as_slice()).collect();
        let key = TileKey {
            x: 1,
            z: 0,
            level: 0,
        };
        let pool = Interiors::default();
        let closed = [span(-12, 30, 1)];
        let open = [span(-12, 2, 1)];
        let mut last = None;
        for exposed in [false, true, false, true] {
            let edges = std::array::from_fn(|i| {
                vec![EdgeColumn {
                    start: 0,
                    end: 16,
                    unknown: false,
                    spans: if i == 0 && exposed { &open } else { &closed },
                }]
            });
            let render = |cache| {
                mesh_columns_cached(
                    key,
                    &columns,
                    &FxHashSet::default(),
                    None,
                    &edges,
                    &[],
                    cache,
                    material,
                )
            };
            let m = render(Some((&pool, interior::Style::default())));
            let expected = render(None);
            assert!(
                bytemuck::cast_slice::<_, u8>(&m.solid)
                    == bytemuck::cast_slice::<_, u8>(&expected.solid)
            );
            if let Some(prev) = last {
                assert_ne!(prev, m.solid.len());
            }
            last = Some(m.solid.len());
        }
    }

    fn mesh(columns: &[Column]) -> SectionMesh {
        mesh_columns(
            TileKey {
                x: 0,
                z: 0,
                level: 0,
            },
            columns,
            &FxHashSet::default(),
            None,
            material,
        )
    }
    fn tiled_uv(v: &TerrainVertex) -> [f32; 2] {
        v.uv.map(|u| f32::from(u) / crate::mesher::TILED_UV_STEPS)
    }
    #[test]
    fn wide_faces_split_and_keep_their_texture_phase() {
        let mut mesh = SectionMesh::default();
        let key = FaceKey {
            blocked: 0,
            direction: Direction::Up,
            plane: 64.0f32.to_bits(),
            overlay: 0,
            flags: FaceFlags::new(false, false),
            layer: 1,
            light: 0,
            color: 0,
        };
        emit(
            &mut mesh,
            (key, ()),
            Rect {
                u0: 0.0,
                v0: 0.5,
                u1: 2500.0,
                v1: 16.0,
            },
        );
        // 2500 blocks: 1024 + 1024 + 452.
        assert_eq!(mesh.solid.len(), 3 * 4);
        let mut area = 0.0;
        for q in mesh.solid.as_chunks::<4>().0 {
            let x =
                |f: fn(f32, f32) -> f32, i: usize| q.iter().map(|v| v.pos[i]).reduce(f).unwrap();
            area += (x(f32::max, 0) - x(f32::min, 0)) * (x(f32::max, 2) - x(f32::min, 2));
            for v in q {
                // UVs follow the world position modulo a block.
                let uv = tiled_uv(v);
                assert_eq!((uv[0] - v.pos[0]).rem_euclid(1.0), 0.0);
                assert_eq!((uv[1] + v.pos[2]).rem_euclid(1.0), 0.0);
                assert!(uv[0] <= MAX_FACE + 1.0 && uv[1] <= MAX_FACE + 1.0);
            }
        }
        assert_eq!(area, 2500.0 * 15.5);
    }
    #[test]
    fn distant_strata_merge_without_changing_ground_or_water_extents() {
        let fluid = |s: &Span| s.state.0 == 2;
        let strata = Column {
            surface: None,
            spans: vec![span(0, 60, 1), span(60, 63, 3), span(63, 64, 4)].into(),
        };
        let flat = coarse_column(&strata.spans, 64, fluid);
        assert_eq!(flat, [span(0, 64, 4)]);
        let sea = Column {
            surface: None,
            spans: vec![span(0, 50, 1), span(50, 62, 2)].into(),
        };
        let flat = coarse_column(&sea.spans, 64, fluid);
        assert_eq!(flat, [span(0, 50, 1), span(50, 62, 2)]);
        assert!(coarse_column(&columns()[0].spans, 64, fluid).is_empty());
        // A rolling landscape of strata: far tiles need a fraction of the quads.
        let rolling: Vec<Column> = (0..CELLS * CELLS)
            .map(|i| {
                let top = 64 + (i * 7 % 5) as i16;
                Column {
                    surface: None,
                    spans: vec![
                        span(0, top - 4, 1),
                        span(top - 4, top - 1, 3),
                        span(top - 1, top, 4),
                    ]
                    .into(),
                }
            })
            .collect();
        let quads = |level| {
            let key = TileKey { x: 0, z: 0, level };
            let mesh = mesh_columns(key, &rolling, &FxHashSet::default(), None, material);
            mesh.solid.len() / 4
        };
        let (voxel, height) = (quads(COARSE_LEVEL - 1), quads(COARSE_LEVEL));
        assert!(height * 3 < voxel * 2, "{height} quads against {voxel}");
    }
    #[test]
    fn distant_caves_need_sky_and_keep_only_the_largest_opening() {
        let tower = [span(-64, 16, 1), span(32, 40, 1), span(58, 71, 3)];
        assert_eq!(
            coarse_column(&tower, 64, |_| false),
            [span(-64, 40, 1), tower[2]]
        );
        assert_eq!(coarse_column(&tower, 512, |_| false), [span(-64, 71, 3)]);
        let dark = tower.map(|s| Span {
            light: 15 << 12,
            ..s
        });
        assert_eq!(
            coarse_column(&dark, 64, |_| false),
            [Span {
                min: -64,
                ..dark[2]
            }]
        );
        let sea = [span(-64, 40, 1), span(40, 63, 2), span(96, 100, 3)];
        assert_eq!(coarse_column(&sea, 64, |s| s.state.0 == 2), sea);
    }
    #[test]
    fn detached_ground_and_open_arch_survive_the_coarse_transition() {
        let landmarks = [
            span(19, 22, 1),
            span(22, 26, 3),
            span(52, 60, 1),
            span(60, 61, 4),
        ];
        assert_eq!(
            coarse_column(&landmarks, 64, |_| false),
            [span(19, 26, 3), span(52, 61, 4)]
        );
        let mut cols = columns();
        cols[7 * CELLS + 7].spans = landmarks.into_iter().collect();
        for level in [
            COARSE_LEVEL - 1,
            COARSE_LEVEL,
            COARSE_LEVEL + 1,
            COARSE_LEVEL + 2,
        ] {
            let key = TileKey { x: -1, z: 0, level };
            let mesh = mesh_columns(key, &cols, &FxHashSet::default(), None, material);
            let mut bottom = false;
            for quad in mesh.solid.chunks_exact(4) {
                let low = quad.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
                let high = quad
                    .iter()
                    .map(|v| v.pos[1])
                    .fold(f32::NEG_INFINITY, f32::max);
                assert!(low >= 19.0 && high <= 61.0);
                assert!(
                    high <= 26.0 || low >= 52.0,
                    "wall through the arch at level {level}"
                );
                bottom |= low == 52.0 && high == 52.0;
            }
            assert!(bottom, "the arch has an underside");
        }
    }

    #[test]
    fn world_sized_faces_are_one_quad_with_uvs_that_fit() {
        let mut mesh = SectionMesh::default();
        let key = FaceKey {
            blocked: 0,
            direction: Direction::Up,
            plane: 64.0f32.to_bits(),
            overlay: 0,
            flags: FaceFlags::new(false, false),
            layer: 1,
            light: 0,
            color: 0,
        };
        let size = 4_194_304.0;
        emit(
            &mut mesh,
            (key, ()),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: size,
                v1: size / 2.0,
            },
        );
        assert_eq!(mesh.solid.len(), 4);
        let corners: Vec<[f32; 3]> = mesh.solid.iter().map(|v| v.pos).collect();
        assert!(
            corners.iter().any(|p| p[0] == size && p[2] == size / 2.0),
            "{corners:?}"
        );
        let top = mesh
            .solid
            .iter()
            .map(tiled_uv)
            .fold(0.0f32, |m, uv| m.max(uv[0]).max(uv[1]));
        assert!(top <= MAX_FACE + 1.0, "UV reaches {top}");
        assert!(
            top > MAX_FACE / 4.0,
            "the texture still repeats across the face"
        );
    }
    fn normal(q: &[TerrainVertex; 4]) -> glam::Vec3 {
        let p = |i: usize| glam::Vec3::from(q[i].pos);
        (p(1) - p(0)).cross(p(2) - p(0))
    }
    /// Far faces that differ only in their block's light level stay apart, each keeping its own:
    /// the level is in the vertex colour, where a pack reads `emission` with no looks.
    #[test]
    fn face_order_preserves_all_fields_and_the_render_order() {
        let mut keys = Vec::new();
        for direction in Direction::ALL {
            for i in 0..512_u32 {
                let key = FaceKey {
                    blocked: i as u8,
                    direction,
                    plane: i.wrapping_mul(0x9e37_79b1),
                    overlay: (i % 2) as u8,
                    flags: FaceFlags::new(i >= 256, i & 4 != 0),
                    layer: u16::MAX - i as u16,
                    light: (i.rotate_left(8) | 0x73) as u16,
                    color: i.wrapping_mul(0xffaa_9635),
                };
                for item in [
                    key,
                    FaceKey { color: 0, ..key },
                    FaceKey {
                        flags: FaceFlags::new(!key.flags.translucent(), key.flags.mirror()),
                        ..key
                    },
                    FaceKey {
                        flags: FaceFlags::new(key.flags.translucent(), !key.flags.mirror()),
                        ..key
                    },
                ] {
                    assert!(FaceKey::from_order(item.order()) == item);
                    keys.push(item);
                }
            }
        }
        keys.sort_unstable();
        assert!(keys.iter().copied().map(FaceKey::order).is_sorted());
    }

    #[test]
    fn far_cutout_cube_uses_the_leaf_models_texture_axes() {
        let rect = Rect {
            u0: 2.,
            u1: 3.,
            v0: -7.,
            v1: -6.,
        };
        for (direction, cutout) in Direction::ALL
            .into_iter()
            .flat_map(|d| [(d, true), (d, false)])
        {
            let paint = Paint {
                layer: if cutout { 7 } else { 7 | OPAQUE_LAYER },
                light: 0xf0,
                color: 0xff00aa11,
                translucent: false,
                look: (),
            };
            let mat = Material {
                faces: [Some(paint), None],
                opaque: true,
                fluid: 0,
                inset: 0,
                occlusion: Occlusion::default().with_leaf(true, cutout, false),
            };
            let mut faces = Vec::new();
            add_face(&mut faces, direction, 1., rect, mat, 0);
            let ((order, look), r) = faces[0];
            let mut mesh = SectionMesh::default();
            emit_quad(&mut mesh, (FaceKey::from_order(order), look), r, 1.);
            let quad: &[TerrainVertex; 4] = mesh.solid.as_slice().try_into().unwrap();
            for v in quad {
                let [x, y, z] = v.pos;
                let uv = match direction {
                    Direction::Up => [x - 2., z + 7.],
                    Direction::Down => [x - 2., -6. - z],
                    Direction::North => [3. - x, -6. - y],
                    Direction::South => [x - 2., -6. - y],
                    Direction::East => [3. - z, -6. - y],
                    Direction::West => [z - 2., -6. - y],
                };
                assert_eq!(v.uv, uv.map(|n| (n * 32.) as u16), "{direction:?}");
            }
            let words = crate::lod::packed::pack(quad).unwrap();
            let decoded = crate::lod::packed::corners(words).unwrap();
            assert_eq!(bytemuck::bytes_of(quad), bytemuck::bytes_of(&decoded));
        }
    }

    #[test]
    fn far_palette_preserves_both_paints_swamp_positions_and_light() {
        use std::cell::Cell;
        let calls = Cell::new(0);
        let mut material = tile_paints(|span, direction, at| {
            calls.set(calls.get() + 1);
            let variable = span.state.0 == 19;
            let paint = |layer| {
                Some(Paint {
                    layer,
                    light: span.light,
                    color: if variable {
                        at[0] as u32
                    } else {
                        u32::from(span.biome)
                    },
                    translucent: false,
                    look: [direction as u32, span.state.0],
                })
            };
            (
                Material {
                    occlusion: Occlusion::default(),
                    faces: [paint(1), paint(2)],
                    fluid: 0,
                    opaque: true,
                    inset: 0,
                },
                variable,
            )
        });
        let mut span = Span {
            min: 0,
            max: 16,
            state: BlockStateId(3),
            biome: 10,
            light: 0xa0,
        };
        for y in 0..256 {
            span.min = y;
            span.max = y + 1;
            span.light = (y as u16) * 0x101;
            let m = material(&span, Direction::Up, [i32::from(y), 42]);
            assert!(m.faces.into_iter().flatten().all(|p| p.light == span.light));
        }
        assert_eq!(calls.get(), 1);
        span.biome += 1;
        assert_eq!(
            material(&span, Direction::Up, [0, 0]).faces[1]
                .unwrap()
                .color,
            11
        );
        assert_eq!(
            material(&span, Direction::North, [0, 0]).faces[0]
                .unwrap()
                .look,
            [Direction::North as u32, 3]
        );
        // Same slot as the previous state.
        span.state.0 += 128;
        assert_eq!(
            material(&span, Direction::North, [0, 0]).faces[1]
                .unwrap()
                .look[1],
            131
        );
        span.state.0 = 19;
        for x in [9, 30, 9] {
            assert_eq!(
                material(&span, Direction::Up, [x, 0]).faces[1]
                    .unwrap()
                    .color,
                x as u32
            );
        }
        assert_eq!(calls.get(), 7);
    }

    #[test]
    fn far_faces_of_other_light_levels_stay_apart() {
        // A checkerboard of states 1 and 3: the same face, giving off `levels` by state.
        fn painted(span: &Span, levels: [u8; 2]) -> Material<()> {
            let level = levels[usize::from(span.state.0 == 3)];
            let paint = Paint {
                layer: 1,
                light: span.light,
                color: crate::mesher::giving_off(u32::MAX, level),
                translucent: false,
                look: (),
            };
            Material {
                faces: [Some(paint), None],
                fluid: 0,
                opaque: true,
                inset: 0,
                occlusion: Occlusion::default(),
            }
        }
        let mut columns = columns();
        for (i, column) in columns.iter_mut().enumerate() {
            let state = if (i % CELLS + i / CELLS).is_multiple_of(2) {
                3
            } else {
                1
            };
            column.spans = vec![span(0, 4, state)].into();
        }
        let refs: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
        let key = TileKey {
            x: 0,
            z: 0,
            level: 0,
        };
        let (no_edges, set) = (Default::default(), FxHashSet::default());
        let mesh = |levels: [u8; 2]| {
            mesh_columns_with_edges::<()>(key, &refs, &set, None, &no_edges, &[], |s, _, _| {
                painted(s, levels)
            })
        };
        // The top faces: each one's cell (from its centre) and level.
        let tops = |mesh: &SectionMesh| {
            let top = mesh.solid.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
            let (lo, hi) = mesh.solid.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| {
                (
                    lo.min(v.pos[0]).min(v.pos[2]),
                    hi.max(v.pos[0]).max(v.pos[2]),
                )
            });
            let cell = (hi - lo) / CELLS as f32;
            let quads = mesh.solid.as_chunks::<4>().0;
            quads
                .iter()
                .filter(|q| q.iter().all(|v| v.pos[1] == top))
                .map(|q| {
                    let centre = |k: usize| q.iter().map(|v| v.pos[k]).sum::<f32>() / 4.0;
                    let at = |k: usize| ((centre(k) - lo) / cell) as i32;
                    ((at(0), at(2)), 15 - (q[0].color >> 28))
                })
                .collect::<FxHashMap<(i32, i32), u32>>()
        };
        // Both states at one level, unlit or lit, the top merges and keeps that level; at two,
        // every cell is its own face with its own state's: state 3's (x + z even) 12, state 1's 0.
        for level in [0, 5] {
            let alike = tops(&mesh([level, level]));
            assert!(alike.len() < CELLS * CELLS, "{level}: {alike:?}");
            assert!(
                alike.values().all(|&l| l == u32::from(level)),
                "{level}: {alike:?}"
            );
        }
        let lit = tops(&mesh([0, 12]));
        assert_eq!(lit.len(), CELLS * CELLS, "{lit:?}");
        for (&(x, z), &level) in &lit {
            let want = if (x + z) % 2 == 0 { 12 } else { 0 };
            assert_eq!(level, want, "cell {:?}", (x, z));
        }
    }
    /// A far tile's looks: each face's look gives back its vertex colour (the Overworld's
    /// shades, no ambient occlusion; the Nether's shades differ only in its look), and the
    /// looks stay with their quads through the merge, the solid sort and the compact layout.
    #[test]
    fn far_looks_follow_their_quads_and_give_back_their_colour() {
        let shade = |d: Direction| match d {
            Direction::Up => 1.0,
            Direction::Down => 0.5,
            Direction::North | Direction::South => 0.8,
            Direction::West | Direction::East => 0.6,
        };
        for rgb in [0xffffff, 0x91bd59, 0x3f76e4, 0x010203] {
            for d in Direction::ALL {
                let [a, ao] = far_look(1, rgb, d, false);
                assert_eq!((ao, a >> 27 & 7), (u32::MAX, d as u32));
                let s = crate::mesher::SHADES[(a >> 24 & 7) as usize - 1];
                let nether = far_look(2, rgb, d, false)[0];
                let n = crate::mesher::SHADES[(nether >> 24 & 7) as usize - 1];
                assert_eq!(n, crate::mesher::cardinal_shade(true, d));
                for shift in [0, 8, 16] {
                    let vertex = (((rgb >> (16 - shift)) & 255) as f32 * shade(d)) as u32;
                    let look = ((255.0 * s) as u32) * (a >> shift & 255) / 255;
                    assert!(
                        vertex.abs_diff(look) <= 1,
                        "{rgb:06x} {d:?}: {vertex} {look}"
                    );
                }
            }
            assert_eq!(far_look(0, rgb, Direction::Up, false), [0; 2]);
        }
        // Each paint's look names its layer and face.
        let looked = |span: &Span, direction: Direction, _: [i32; 2]| {
            let water = span.state.0 == 2;
            let paint = Paint {
                layer: span.state.0 as u16,
                light: span.light,
                color: u32::MAX,
                translucent: water,
                look: [span.state.0, direction as u32],
            };
            Material {
                faces: [Some(paint), None],
                fluid: u8::from(water),
                opaque: !water,
                inset: 0,
                occlusion: Occlusion::default(),
            }
        };
        let mut columns = columns();
        for (i, column) in columns.iter_mut().enumerate() {
            let (x, z) = (i % CELLS, i / CELLS);
            let top = 4 + (x as i16 % 5) * 2 + (z as i16 % 3);
            let state = if (x + z) % 7 == 0 { 3 } else { 1 };
            let light = if x % 4 == 0 { 16 } else { 240 };
            column.spans = vec![
                Span {
                    light,
                    ..span(0, top, state)
                },
                span(top, 12.max(top + 1), 2),
            ]
            .into();
        }
        let key = TileKey {
            x: 0,
            z: 0,
            level: 0,
        };
        let refs: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
        let no_edges = Default::default();
        let mut mesh = mesh_columns_with_edges::<[u32; 2]>(
            key,
            &refs,
            &FxHashSet::default(),
            None,
            &no_edges,
            &[],
            looked,
        );
        mesh.sort_solid();
        // As `lod::packed::lay_out` lays a tile out, whatever the switches here.
        let packed = crate::lod::packed::layout(&mesh.solid);
        let face = |q: &[TerrainVertex; 4]| {
            let n = normal(q);
            let d = [
                (n.y < 0.0, Direction::Down),
                (n.y > 0.0, Direction::Up),
                (n.z < 0.0, Direction::North),
                (n.z > 0.0, Direction::South),
                (n.x < 0.0, Direction::West),
                (n.x > 0.0, Direction::East),
            ];
            d.into_iter().find(|(on, _)| *on).unwrap().1 as u32
        };
        for (vertices, looks) in [
            (&mesh.solid, &mesh.solid_looks),
            (&mesh.translucent, &mesh.translucent_looks),
        ] {
            let quads = vertices.as_chunks::<4>().0;
            assert!(quads.len() > 20 && looks.len() == quads.len());
            for (q, look) in quads.iter().zip(looks) {
                let [layer, direction] = look.0;
                assert_eq!(layer, u32::from(q[0].layer));
                // A quad's winding gives its normal against the face it shows.
                let n = face(q);
                assert!(n == direction || n == direction ^ 1, "{n} {direction}");
            }
        }
        // Record r of the compact layout is quad r, which puts quad r's look at slot r.
        assert!(!packed.is_empty());
        for (r, words) in packed.iter().take(mesh.solid_looks.len()).enumerate() {
            if let Some(corners) = crate::lod::packed::corners(*words) {
                let quad = mesh.solid.as_chunks::<4>().0[r];
                assert_eq!(
                    bytemuck::cast::<_, [[u32; 6]; 4]>(corners),
                    bytemuck::cast::<_, [[u32; 6]; 4]>(quad)
                );
            }
        }
    }
    /// Tiles without looks keep their paints, materials, segments and face keys at their sizes
    /// before looks (6904ad3cd5: 12, 28, 48 and 16 bytes), and mesh as they did: the same quads
    /// as grouped with a look that is none, and no looks.
    #[test]
    fn tiles_without_looks_keep_their_sizes_and_their_mesh() {
        use std::mem::size_of;
        let sizes = [
            size_of::<Paint<()>>(),
            size_of::<Material<()>>(),
            size_of::<Segment<'_, ()>>(),
            size_of::<(FaceKey, ())>(),
        ];
        assert_eq!(sizes, [12, 28, 48, 16]);
        fn plain<L: Look>(span: &Span, _: Direction, _: [i32; 2]) -> Material<L> {
            let water = span.state.0 == 2;
            let paint = Paint {
                layer: span.state.0 as u16,
                light: span.light,
                color: u32::MAX,
                translucent: water,
                look: L::make(|| [0; 2]),
            };
            Material {
                faces: [Some(paint), None],
                fluid: u8::from(water),
                opaque: !water,
                inset: 0,
                occlusion: Occlusion::default(),
            }
        }
        let mut columns = columns();
        for (i, column) in columns.iter_mut().enumerate() {
            let top = 4 + (i as i16 % 5) * 2 + (i as i16 / 16 % 3);
            column.spans = vec![
                span(0, top, 1 + (i % 7 == 0) as u32),
                span(top, 12.max(top + 1), 2),
            ]
            .into();
        }
        let key = TileKey {
            x: 0,
            z: 0,
            level: 0,
        };
        let refs: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
        let no_edges = Default::default();
        let set = FxHashSet::default();
        let plain_mesh =
            mesh_columns_with_edges::<()>(key, &refs, &set, None, &no_edges, &[], plain);
        let looked =
            mesh_columns_with_edges::<[u32; 2]>(key, &refs, &set, None, &no_edges, &[], plain);
        assert!(plain_mesh.solid.len() > 80 && !plain_mesh.translucent.is_empty());
        for (a, b) in [
            (&plain_mesh.solid, &looked.solid),
            (&plain_mesh.translucent, &looked.translucent),
        ] {
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(a),
                bytemuck::cast_slice::<_, u8>(b)
            );
        }
        assert!(plain_mesh.solid_looks.is_empty() && plain_mesh.translucent_looks.is_empty());
    }
    /// Every solid quad the mesher emits packs into a far record, and the
    /// record gives the quad back bit for bit (`lod::packed`).
    ///
    /// `lod::packed`'s own tests check its records against its own copy of what
    /// `emit_quad` does, which would pass just as well if the two had drifted
    /// apart. This checks them against the real mesher, over terrain that makes
    /// faces of every axis and winding: a hill of varied heights, a material
    /// boundary, a light boundary and water.
    #[test]
    fn every_quad_the_mesher_emits_packs_and_comes_back() {
        let mut columns = columns();
        for (i, column) in columns.iter_mut().enumerate() {
            let (x, z) = (i % CELLS, i / CELLS);
            let top = 4 + (x as i16 % 5) * 2 + (z as i16 % 3);
            let state = if (x + z) % 7 == 0 { 3 } else { 1 };
            let light = if x % 4 == 0 { 16 } else { 240 };
            column.spans = vec![
                Span {
                    light,
                    ..span(0, top, state)
                },
                // Water over the lower ground, for the fluid faces too.
                span(top, 12.max(top + 1), 2),
            ]
            .into();
        }
        let mesh = mesh(&columns);
        let quads = mesh.solid.as_chunks::<4>().0;
        assert!(
            quads.len() > 50,
            "{} quads is too few to say much",
            quads.len()
        );
        for (i, quad) in quads.iter().enumerate() {
            let words = crate::lod::packed::pack(quad)
                .unwrap_or_else(|| panic!("quad {i} of {} did not pack", quads.len()));
            let back = crate::lod::packed::corners(words)
                .unwrap_or_else(|| panic!("quad {i}'s record names no face"));
            assert_eq!(
                bytemuck::cast::<_, [[u32; 6]; 4]>(back),
                bytemuck::cast::<_, [[u32; 6]; 4]>(*quad),
                "quad {i} came back changed"
            );
        }
    }

    #[test]
    fn ambient_masks_include_partial_tops_and_fall_back_outside_the_overworld() {
        let spans = [
            span(-192, -140, 1),
            span(-80, -1, 1),
            span(-1, 0, 1),
            span(0, 79, 2),
            span(79, 302, 1),
            span(318, 500, 1),
        ];
        for inset in 0..=7 {
            let column = spans.each_ref().map(|s| Segment {
                span: s,
                min: f32::from(s.min),
                max: f32::from(s.max) - inset as f32 / 8.0,
                material: material(s, Direction::Up, [0; 2]),
                top: true,
                bottom: true,
            });
            let grid = [&column[..]; (CELLS + 2) * (CELLS + 2)];
            let ambient = Ambient {
                masks: vec![Ambient::mask(&column); grid.len()],
                grid,
            };
            for block in -200..520 {
                let y = block as f32 + 0.5;
                let expected = column
                    .iter()
                    .any(|s| s.min <= y && y < s.max && s.material.occlusion.casts());
                assert_eq!(ambient.blocked(0, y, 0), expected, "{block} {inset}");
            }
        }
    }

    #[test]
    fn cap_occlusion_uses_the_real_edge_and_keeps_light_flags() {
        let mut grid = columns();
        grid[0].spans.push(span(-1, 4, 1));
        grid[1].spans.push(span(3, 5, 1));
        grid[16].spans.push(span(3, 5, 2)); // water, not a wall
        let mut halo = vec![Column::default(); 4 * CELLS];
        let render = |halo: &[Column]| {
            let mesh = mesh_columns_with_neighbors(
                TileKey {
                    x: 0,
                    z: 0,
                    level: 0,
                },
                &grid,
                &FxHashSet::default(),
                None,
                halo,
                |s, dir, at| {
                    let mut m = material(s, dir, at);
                    m.occlusion = Occlusion::new(m.occlusion.casts(), true);
                    m.faces[0].as_mut().unwrap().color = 0x4928_5064;
                    m
                },
            );
            let cap = mesh
                .solid
                .as_chunks::<4>()
                .0
                .iter()
                .find(|q| q.iter().all(|v| v.pos[1] == 4.0))
                .unwrap();
            cap.map(|v| v.color)
        };
        let lit = 0x4928_5064;
        let dim = 0x4920_4050;
        assert_eq!(render(&halo), [lit, dim, dim, lit]);
        halo[0].spans.push(span(1, 5, 1));
        assert_eq!(render(&halo), [dim; 4]);
        halo[0].spans.last_mut().unwrap().min = 5;
        assert_eq!(render(&halo), [lit, dim, dim, lit]);
    }

    #[test]
    fn a_tall_pillar_has_four_shaded_feet_and_an_unshaded_top() {
        let mut grid = columns();
        for column in &mut grid {
            column.spans.push(span(-1, 0, 1));
        }
        grid[8 * CELLS + 8].spans.push(span(0, 48, 42));
        let mesh = mesh_columns(
            TileKey {
                x: 0,
                z: 0,
                level: 0,
            },
            &grid,
            &FxHashSet::default(),
            None,
            |s, dir, at| {
                let mut m = material(s, dir, at);
                m.occlusion = Occlusion::new(m.occlusion.casts(), true);
                m
            },
        );
        let mut feet = 0;
        for quad in mesh
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| q[0].layer == 42)
        {
            if quad.iter().any(|v| v.pos[1] == 0.0) {
                feet += 1;
                assert!(quad.iter().all(|v| v.pos[1] <= 1.0));
            }
            for v in quad {
                // The floor and the diagonal underneath it each block a fifth.
                assert_eq!(
                    v.color,
                    if v.pos[1] == 0.0 {
                        0xff99_9999
                    } else {
                        u32::MAX
                    }
                );
            }
        }
        assert_eq!(feet, 4);
    }

    #[test]
    fn layered_snow_has_a_thin_top_and_a_side_only_above_the_neighbour() {
        let mut grid = columns();
        for col in &mut grid {
            col.spans.push(span(-4, 3, 1));
            col.spans.push(span(3, 4, 3));
        }
        grid[17].spans.last_mut().unwrap().state = BlockStateId(4);
        let mesh = mesh_columns(
            TileKey {
                x: 0,
                z: 0,
                level: 0,
            },
            &grid,
            &FxHashSet::default(),
            None,
            |s, dir, at| {
                let mut m = material(s, dir, at);
                m.inset = match s.state.0 {
                    3 => 7,
                    4 => 2,
                    _ => 0,
                };
                m
            },
        );
        let mut sides = 0;
        let mut top = false;
        for q in mesh.solid.as_chunks::<4>().0 {
            if q[0].layer == 4 {
                if q.iter().all(|v| v.pos[1] == 3.75) {
                    top = true;
                } else {
                    assert!(q.iter().all(|v| v.pos[1] == 3.125 || v.pos[1] == 3.75));
                    sides += 1;
                }
            }
            assert!(q.iter().all(|v| v.pos[1] <= 3.75));
        }
        assert!(top);
        assert_eq!(sides, 4);
    }

    #[test]
    fn flat_solid_cube_merges_to_six_faces_with_block_scaled_uvs() {
        let mut columns = columns();
        for column in &mut columns {
            column.spans = vec![span(0, 16, 1)].into()
        }
        let mesh = mesh(&columns);
        assert_eq!(mesh.solid.len(), 6 * 4);
        assert!(mesh.translucent.is_empty());
        for q in mesh.solid.as_chunks::<4>().0.iter() {
            let center = q
                .iter()
                .map(|v| glam::Vec3::from(v.pos))
                .sum::<glam::Vec3>()
                / 4.0;
            assert!(normal(q).dot(center - glam::Vec3::splat(8.0)) > 0.0);
            assert_eq!(
                q.iter()
                    .map(|v| tiled_uv(v)[0])
                    .fold(f32::NEG_INFINITY, f32::max)
                    - q.iter()
                        .map(|v| tiled_uv(v)[0])
                        .fold(f32::INFINITY, f32::min),
                16.0
            );
            assert_eq!(
                q.iter()
                    .map(|v| tiled_uv(v)[1])
                    .fold(f32::NEG_INFINITY, f32::max)
                    - q.iter()
                        .map(|v| tiled_uv(v)[1])
                        .fold(f32::INFINITY, f32::min),
                16.0
            );
        }
    }
    #[test]
    fn gaps_and_real_bottoms_remain_open_without_floor_curtains() {
        let mut columns = columns();
        columns[0].spans = vec![span(3, 5, 1), span(8, 9, 1)].into();
        let mesh = mesh(&columns);
        assert_eq!(mesh.solid.len(), 12 * 4);
        assert!(
            mesh.solid
                .iter()
                .all(|v| (3.0..=5.0).contains(&v.pos[1]) || (8.0..=9.0).contains(&v.pos[1]))
        );
        assert!(
            mesh.solid
                .as_chunks::<4>()
                .0
                .iter()
                .any(|q| q.iter().all(|v| v.pos[1] == 8.0) && normal(q).y < 0.0)
        );
    }
    #[test]
    fn neighbor_hides_only_its_occupied_side_intervals() {
        let mut columns = columns();
        columns[0].spans = vec![span(0, 10, 1)].into();
        columns[1].spans = vec![span(0, 3, 1), span(7, 10, 1)].into();
        let mesh = mesh(&columns);
        let opening: Vec<_> = mesh
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| q.iter().all(|v| v.pos[0] == 1.0) && normal(q).x > 0.0)
            .collect();
        assert_eq!(opening.len(), 1);
        assert_eq!(
            opening[0]
                .iter()
                .map(|v| v.pos[1])
                .fold(f32::INFINITY, f32::min),
            3.0
        );
        assert_eq!(
            opening[0]
                .iter()
                .map(|v| v.pos[1])
                .fold(f32::NEG_INFINITY, f32::max),
            7.0
        );
    }
    #[test]
    fn exposed_buried_sides_take_the_sky_light_over_their_neighbor() {
        let mut columns = columns();
        let dark = |min, max| Span {
            light: 0,
            ..span(min, max, 1)
        };
        // A reduced column whose lower blocks were buried (no light), next to
        // a lower column, and to one with a cave below its top.
        columns[0].spans = vec![dark(0, 9), span(9, 10, 1)].into();
        columns[1].spans = vec![span(0, 4, 1)].into();
        columns[CELLS].spans = vec![span(0, 2, 1), span(6, 12, 1)].into();
        let mesh = mesh(&columns);
        let quads = mesh.solid.as_chunks::<4>().0;
        let bounds = |q: &[TerrainVertex; 4]| {
            let ys = q.iter().map(|v| v.pos[1]);
            (
                ys.clone().fold(f32::INFINITY, f32::min),
                ys.fold(0.0, f32::max),
            )
        };
        // Over the lower neighbour: open air, lit like its top.
        let open: Vec<_> = quads
            .iter()
            .filter(|q| q.iter().all(|v| v.pos[0] == 1.0 && v.pos[2] <= 1.0) && normal(q).x > 0.0)
            .collect();
        assert_eq!(open.len(), 1);
        assert_eq!(bounds(open[0]), (4.0, 10.0));
        assert!(open[0].iter().all(|v| v.light == 240));
        // Into the cave: its recorded light.
        let cave: Vec<_> = quads
            .iter()
            .filter(|q| q.iter().all(|v| v.pos[2] == 1.0 && v.pos[0] <= 1.0) && normal(q).z > 0.0)
            .collect();
        assert_eq!(cave.len(), 1);
        assert_eq!(bounds(cave[0]), (2.0, 6.0));
        assert!(cave[0].iter().all(|v| v.light == 0));
    }
    #[test]
    fn air_in_the_last_of_many_stacked_caves_reaches_the_far_edge() {
        // More openings per column than fit in a single u64. Only the last
        // corridor reaches the east edge, two blocks below the roof.
        let rock = [span(0, 145, 1)];
        let open = [span(0, 143, 1), span(144, 145, 1)];
        let stack: Vec<_> = (0..=72).map(|i| span(i * 2, i * 2 + 1, 1)).collect();
        fn side(spans: &[Span]) -> Vec<EdgeColumn<'_>> {
            vec![EdgeColumn {
                start: 0,
                end: CELLS as i32,
                spans,
                unknown: false,
            }]
        }
        let neighbors = [side(&rock), side(&open), side(&rock), side(&rock)];
        let columns = vec![stack.as_slice(); CELLS * CELLS];
        let cover = |s: &Span| material(s, Direction::Up, [0; 2]);
        let filled = fill_buried_gaps(&columns, &neighbors, 1, |_, _| true, cover);
        assert!(filled.iter().all(|column| column.as_slice() == open));
        // A wholly covered column connects even a lower layer to the
        // unknown area. Keep the entire connected volume in this case.
        let kept = fill_buried_gaps(&columns, &neighbors, 1, |x, z| (x, z) != (8, 7), cover);
        assert!(
            kept.iter()
                .all(|column| column.as_slice() == stack.as_slice())
        );
        // Where the upper layer is water, fill downward from the water.
        let pair = [span(0, 24, 1), span(28, 32, 2)];
        let fluid = vec![pair.as_slice(); CELLS * CELLS];
        let water = fill_buried_gaps(&fluid, &neighbors, 1, |_, _| true, cover);
        assert!(
            water
                .iter()
                .all(|col| col.as_slice() == [span(0, 24, 1), span(24, 32, 2)])
        );
    }
    #[test]
    fn cutout_leaves_expose_enclosed_ground_through_the_roof_or_side() {
        let (x, z) = (7, 6);
        let i = z * CELLS + x;
        for level in [0, 1] {
            for roof in [false, true] {
                let mut grid = columns();
                for column in &mut grid {
                    column.spans.push(span(0, 20, 1));
                }
                // The gap continues one cell past the window. Preserve its
                // whole floor, even through a single patch of leaves.
                for col in &mut grid[i..=i + 1] {
                    col.spans = vec![span(0, 5, 1), span(10, 20, 1)].into();
                }
                if roof {
                    grid[i].spans[1].state = BlockStateId(3);
                } else {
                    grid[i - 1].spans[0].state = BlockStateId(3);
                }
                for cutout in [false, true] {
                    let mesh = mesh_columns(
                        TileKey { x: 0, z: 0, level },
                        &grid,
                        &FxHashSet::default(),
                        None,
                        |s, dir, at| {
                            let mut m = material(s, dir, at);
                            m.occlusion = m.occlusion.with_leaf(s.state.0 == 3, cutout, false);
                            m
                        },
                    );
                    let floor = mesh
                        .solid
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .find(|q| q.iter().all(|v| v.pos[1] == 5.));
                    assert_eq!(floor.is_some(), cutout, "roof={roof}, level={level}");
                    if let Some(q) = floor {
                        assert_eq!(q[1].pos[0] - q[0].pos[0], (2 << level) as f32);
                    }
                }
            }
        }
    }
    #[test]
    fn air_under_a_canopy_stays_open_through_a_clearing() {
        let column = |spans: Vec<Span>| Column {
            surface: None,
            spans: spans.into(),
        };
        // The tile's neighbours are solid hills: no open air from the sides.
        let hill_column = column(vec![span(0, 20, 1)]);
        let hill = || EdgeColumn {
            start: 0,
            end: CELLS as i32,
            spans: hill_column.spans.as_slice(),
            unknown: false,
        };
        let neighbors = [vec![hill()], vec![hill()], vec![hill()], vec![hill()]];
        let fill = |columns: &[Column]| -> Vec<Vec<Span>> {
            let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
            fill_buried_gaps(
                &columns,
                &neighbors,
                1,
                |_, _| true,
                |s| material(s, Direction::Up, [0; 2]),
            )
            .iter()
            .map(|filled| filled.as_slice().to_vec())
            .collect()
        };
        let mut forest = vec![column(vec![span(0, 5, 1), span(10, 14, 3)]); CELLS * CELLS];
        // A closed canopy hides the floor: filling it under there shows nowhere.
        assert!(fill(&forest).iter().all(|spans| spans[0].max == 10));
        // One clearing lets the sky in: the air under every tree stays air,
        // not a pillar of the floor block up to the leaves.
        forest[5 * CELLS + 5] = column(vec![span(0, 5, 1)]);
        let filled = fill(&forest);
        for (filled, column) in filled.iter().zip(&forest) {
            assert_eq!(filled.as_slice(), column.spans.as_slice());
        }
        // A cave two columns wide sealed in rock is still filled.
        let mut rock = vec![column(vec![span(0, 20, 1)]); CELLS * CELLS];
        for cave in [5 * CELLS + 5, 5 * CELLS + 6] {
            rock[cave] = column(vec![span(0, 8, 1), span(12, 20, 1)]);
        }
        assert!(
            fill(&rock)
                .iter()
                .all(|spans| spans.as_slice() == [span(0, 20, 1)])
        );
    }
    #[test]
    fn caves_no_neighbor_sees_into_add_no_faces() {
        let mut columns = columns();
        for column in &mut columns {
            column.spans = vec![span(0, 20, 1)].into();
        }
        let cave = 5 * CELLS + 5;
        columns[cave].spans = vec![span(0, 8, 1), span(12, 20, 1)].into();
        let at = |mesh: &SectionMesh, y: f32| {
            mesh.solid
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|q| q.iter().all(|v| v.pos[1] == y))
                .count()
        };
        // Closed on every side: filled, no floor or ceiling.
        let closed = mesh(&columns);
        assert_eq!((at(&closed, 8.0), at(&closed, 12.0)), (0, 0));
        assert!(
            closed
                .solid
                .iter()
                .all(|v| v.pos[1] == 0.0 || v.pos[1] == 20.0)
        );
        // A lower neighbour's open air looks in: the cave stays.
        columns[cave + 1].spans = vec![span(0, 10, 1)].into();
        let open = mesh(&columns);
        assert_eq!((at(&open, 8.0), at(&open, 12.0)), (1, 1));
        // Kelp leaves a gap in water: water fills it, without inner faces.
        for column in &mut columns {
            column.spans = vec![span(0, 5, 1), span(5, 10, 2)].into();
        }
        columns[cave].spans = vec![span(0, 5, 1), span(5, 7, 2), span(8, 10, 2)].into();
        let water = mesh(&columns);
        assert!(
            water
                .translucent
                .iter()
                .all(|v| v.pos[1] != 7.0 && v.pos[1] != 8.0)
        );
        let uniform = mesh(&vec![columns[0].clone(); CELLS * CELLS]);
        assert_eq!(water.translucent.len(), uniform.translucent.len());
    }
    #[test]
    fn greedy_faces_preserve_material_and_light_boundaries() {
        let mut columns = columns();
        columns[0].spans = vec![span(0, 1, 1)].into();
        columns[1].spans = vec![span(0, 1, 3)].into();
        columns[2].spans = vec![Span {
            light: 16,
            ..span(0, 1, 3)
        }]
        .into();
        let mesh = mesh(&columns);
        let tops: Vec<_> = mesh
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| normal(q).y > 0.0)
            .collect();
        assert_eq!(tops.len(), 3);
        assert_eq!(tops.iter().filter(|q| q[0].layer == 3).count(), 2);
        assert_eq!(tops.iter().filter(|q| q[0].light == 16).count(), 1);
        assert!(!mesh.solid.as_chunks::<4>().0.iter().any(|q| {
            normal(q).x != 0.0 && q.iter().all(|v| v.pos[0] == 1.0 || v.pos[0] == 2.0)
        }));
    }
    #[test]
    fn water_keeps_ground_surface_and_culls_shared_fluid_faces() {
        let mut columns = columns();
        columns[0].spans = vec![span(0, 3, 1), span(3, 6, 2)].into();
        columns[1].spans = columns[0].spans.clone();
        let mesh = mesh(&columns);
        assert!(
            mesh.solid
                .as_chunks::<4>()
                .0
                .iter()
                .any(|q| q.iter().all(|v| v.pos[1] == 3.0) && normal(q).y > 0.0)
        );
        assert!(
            mesh.translucent
                .as_chunks::<4>()
                .0
                .iter()
                .all(|q| !(q.iter().all(|v| v.pos[0] == 1.0) && normal(q).x != 0.0))
        );
        assert!(mesh.translucent.as_chunks::<4>().0.iter().any(|q| {
            q.iter()
                .all(|v| (v.pos[1] - (5.0 + 8.0 / 9.0 - 0.001)).abs() < 0.00001)
                && normal(q).y > 0.0
        }));
    }
    #[test]
    fn merged_water_has_a_surface_from_below_and_flow_oriented_walls() {
        let mut grid = columns();
        for c in &mut grid[0..2] {
            c.spans = vec![span(-3, -2, 1), span(-2, -1, 2)].into();
        }
        let fine = mesh(&grid);
        let quads = fine.translucent.as_chunks::<4>().0;
        // One 2x1 cap, no shared wall or bottom. The reverse winding
        // is culled from above and visible from below.
        assert_eq!(quads.len(), 10);
        for pair in quads.chunks_exact(2) {
            let [a, b] = [pair[0], pair[1]];
            assert_eq!(normal(&a), -normal(&b));
            for (v, back) in a.iter().zip([&b[0], &b[3], &b[2], &b[1]]) {
                assert_eq!(bytemuck::bytes_of(v), bytemuck::bytes_of(back));
                let [x, y, z] = v.pos;
                let n = normal(&a);
                let uv = if n.y > 0. {
                    [x, z]
                } else {
                    let u = if n.z < 0. {
                        x
                    } else if n.z > 0. {
                        2. - x
                    } else if n.x < 0. {
                        1. - z
                    } else {
                        z
                    };
                    [u * 0.5, (-1. - y) * 0.5]
                };
                for (actual, expected) in tiled_uv(v).into_iter().zip(uv) {
                    assert!((actual - expected).abs() <= 1. / 64.);
                }
            }
        }
        let coarse = mesh_columns(
            TileKey {
                x: 0,
                z: 0,
                level: 2,
            },
            &grid,
            &FxHashSet::default(),
            None,
            material,
        );
        assert_eq!(coarse.translucent.len(), 5 * 4);
    }
    #[test]
    fn coarse_edge_clips_separate_fine_neighbor_heights() {
        let mut columns = columns();
        for column in &mut columns {
            column.spans = vec![span(0, 16, 1)].into();
        }
        let key = TileKey {
            x: -1,
            z: -1,
            level: 1,
        };
        let mut neighbors: [Vec<EdgeColumn<'_>>; 4] = std::array::from_fn(|_| {
            vec![EdgeColumn {
                start: 0,
                end: 32,
                spans: columns[0].spans.as_slice(),
                unknown: false,
            }]
        });
        // One fine column is lower than both the coarse cell and its sibling.
        // Sampling only the first neighbor would incorrectly hide this wall.
        let low = Column {
            surface: None,
            spans: vec![span(0, 8, 1)].into(),
        };
        neighbors[0] = vec![
            EdgeColumn {
                start: 0,
                end: 1,
                spans: columns[0].spans.as_slice(),
                unknown: false,
            },
            EdgeColumn {
                start: 1,
                end: 2,
                spans: low.spans.as_slice(),
                unknown: false,
            },
            EdgeColumn {
                start: 2,
                end: 32,
                spans: columns[0].spans.as_slice(),
                unknown: false,
            },
        ];
        let columns: Vec<&[Span]> = columns.iter().map(|c| c.spans.as_slice()).collect();
        let mesh = mesh_columns_with_edges::<()>(
            key,
            &columns,
            &FxHashSet::default(),
            None,
            &neighbors,
            &[],
            material,
        );
        let walls: Vec<_> = mesh
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|quad| normal(quad).x < 0.0)
            .collect();
        assert_eq!(walls.len(), 1);
        let wall = walls[0];
        assert!(wall.iter().all(|v| v.pos[0] == 0.0
            && (1.0..=2.0).contains(&v.pos[2])
            && (8.0..=16.0).contains(&v.pos[1])));
        assert_eq!(normal(wall).length(), 8.0);
    }
    #[test]
    fn tile_halo_culls_shared_walls_but_keeps_steps_and_gaps() {
        let mut columns = columns();
        for column in &mut columns {
            column.spans = vec![span(0, 16, 1)].into();
        }
        let mut neighbors = columns[..4 * CELLS].to_vec();
        let key = TileKey {
            x: 0,
            z: 0,
            level: 0,
        };
        let covered = FxHashSet::default();
        let mesh = mesh_columns_with_neighbors(key, &columns, &covered, None, &neighbors, material);
        assert_eq!(
            mesh.solid.len(),
            2 * 4,
            "only the top and real bottom remain"
        );
        assert!(
            mesh.solid
                .as_chunks::<4>()
                .0
                .iter()
                .all(|q| normal(q).y != 0.0)
        );

        for column in &mut neighbors[CELLS..2 * CELLS] {
            column.spans = vec![span(0, 8, 1)].into();
        }
        for column in &mut neighbors[..CELLS] {
            column.spans = vec![span(0, 3, 1), span(7, 16, 1)].into();
        }
        let mesh = mesh_columns_with_neighbors(key, &columns, &covered, None, &neighbors, material);
        assert_eq!(mesh.solid.len(), 4 * 4);
        let sides: Vec<_> = mesh
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| normal(q).y == 0.0)
            .collect();
        assert_eq!(sides.len(), 2);
        for q in sides {
            let min = q.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
            let max = q.iter().map(|v| v.pos[1]).fold(f32::NEG_INFINITY, f32::max);
            if normal(q).x > 0.0 {
                assert_eq!((min, max), (8.0, 16.0));
            } else {
                assert!(normal(q).x < 0.0);
                assert_eq!((min, max), (3.0, 7.0));
            }
        }
    }
    #[test]
    fn negative_parent_clips_chunks_without_internal_piece_walls() {
        let mut columns = columns();
        for column in &mut columns {
            column.spans = vec![span(10, 12, 1)].into()
        }
        let key = TileKey {
            x: -1,
            z: -1,
            level: 5,
        };
        let [ox, _, oz] = key.origin();
        let mut covered = FxHashSet::default();
        covered.insert((ox.div_euclid(16), oz.div_euclid(16)));
        let mesh = mesh_columns(
            key,
            &columns,
            &covered,
            Some([ox, oz, ox + 16, oz + 16]),
            material,
        );
        assert!(mesh.solid.as_chunks::<4>().0.iter().all(|q| {
            if normal(q).y == 0.0 {
                return true;
            }
            let center = q
                .iter()
                .map(|v| glam::Vec3::from(v.pos))
                .sum::<glam::Vec3>()
                / 4.0;
            !(center.x < 16.0 && center.z < 16.0)
        }));
        let cuts: Vec<_> = mesh
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| {
                (q.iter().all(|v| v.pos[0] == 16.0) && normal(q).x < 0.0)
                    || (q.iter().all(|v| v.pos[2] == 16.0) && normal(q).z < 0.0)
            })
            .collect();
        assert_eq!(cuts.len(), 2);
        assert!(
            cuts.iter()
                .all(|q| q.iter().all(|v| (10.0..=12.0).contains(&v.pos[1]))),
            "cut faces keep finite voxel bounds"
        );
    }
}
