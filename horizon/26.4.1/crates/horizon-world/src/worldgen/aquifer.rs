//! Global fluid selection and the 26.3 aquifer terrain paths.
mod config;
mod noise_based;
use crate::registry::BlockStateId;
pub use config::{AquiferConfig, AquiferField, AquiferSamplers};
pub use noise_based::{
    AquiferBlockStates, AquiferError, NoiseBasedAquifer, RegistryAquiferBlockStates,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FluidStatus {
    pub level: i32,
    pub state: BlockStateId,
}
impl FluidStatus {
    pub const fn at(self, y: i32, air: BlockStateId) -> BlockStateId {
        if y < self.level { self.state } else { air }
    }
}
pub trait FluidPicker: std::fmt::Debug + Send + Sync {
    fn compute(&self, position: [i32; 3]) -> FluidStatus;
    /// Every position above this Y returns air for non-solid density.
    /// Custom pickers keep the per-block query unless they can prove this.
    fn air_above_y(&self) -> Option<i32> {
        None
    }
}
impl<P: FluidPicker + ?Sized> FluidPicker for &P {
    fn compute(&self, position: [i32; 3]) -> FluidStatus {
        P::compute(self, position)
    }
    fn air_above_y(&self) -> Option<i32> {
        P::air_above_y(self)
    }
}
/// State IDs must come from one immutable block registry. Default fluid can be
/// any registered block state; vanilla does not validate its material here.
#[derive(Clone, Copy, Debug)]
pub struct GlobalFluidPicker {
    sea_level: i32,
    default_fluid: BlockStateId,
    lava: BlockStateId,
    /// `(-54).min(sea_level)`, cached at construction: `compute` is called
    /// per non-solid block, so the threshold must not be recomputed there.
    lava_below_y: i32,
}
impl GlobalFluidPicker {
    /// Whether every non-solid block in [lo, hi) selects the same material.
    pub(super) fn uniform(self, lo: i32, hi: i32) -> bool {
        (lo >= self.lava_below_y || hi <= self.lava_below_y)
            && (lo >= self.sea_level || hi <= self.sea_level)
    }

    pub const fn new(
        sea_level: i32,
        default_fluid: BlockStateId,
        lava: BlockStateId,
        // Kept in the signature for existing callers; the disabled-picker
        // branch that returned it had no way to be enabled, so it is not stored.
        _air: BlockStateId,
    ) -> Self {
        Self {
            sea_level,
            default_fluid,
            lava,
            lava_below_y: if sea_level < -54 { sea_level } else { -54 },
        }
    }
}
impl FluidPicker for GlobalFluidPicker {
    fn air_above_y(&self) -> Option<i32> {
        // Both water and the lower lava branch are strictly below sea level.
        Some(self.sea_level.saturating_sub(1))
    }
    fn compute(&self, position: [i32; 3]) -> FluidStatus {
        if position[1] < self.lava_below_y {
            FluidStatus {
                level: -54,
                state: self.lava,
            }
        } else {
            FluidStatus {
                level: self.sea_level,
                state: self.default_fluid,
            }
        }
    }
}
#[derive(Debug)]
pub struct DisabledAquifer<P> {
    picker: P,
    air: BlockStateId,
}
impl<P: FluidPicker> DisabledAquifer<P> {
    pub(super) fn air_above_y(&self) -> Option<i32> {
        self.picker.air_above_y()
    }
    pub const fn new(picker: P, air: BlockStateId) -> Self {
        Self { picker, air }
    }
    /// None selects the generator's default solid block. Java DCMPL treats NaN
    /// as -1, so NaN and density <= zero call the picker; density > zero does not.
    pub fn compute_substance(&self, position: [i32; 3], density: f64) -> Option<BlockStateId> {
        if density > 0. {
            None
        } else {
            Some(self.picker.compute(position).at(position[1], self.air))
        }
    }
    pub const fn should_schedule_fluid_update(&self) -> bool {
        false
    }
}
