//! scenespec: SceneSpec JSON → frames → H.264. See docs/scenespec-spec.md.

pub mod audio;
pub mod color;
pub mod expr;
pub mod gif;
pub mod raster;
pub mod render;
pub mod scene;
pub mod spec;
pub mod text;
pub mod video;

/// The SceneSpec version this binary reads.
pub const SPEC_VERSION: u32 = 1;
