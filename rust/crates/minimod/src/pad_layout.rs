//! The pad grid the app exposes.

/// The app's pad count.
pub(crate) const PADS: usize = 128;
/// The same count as the `i32` the SDK's pad APIs use.
#[cfg(feature = "fw-1-3")]
pub(crate) const COUNT: i32 = 128;
/// The physical 4x4 grid (the synth lights and the 16 Levels rows).
pub(crate) const GRID: usize = 16;
