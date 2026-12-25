//! Image analysis and recovery algorithms shared by the desktop app and MCP server.
//!
//! Use [`fileanalysis`] on original file bytes to inspect container boundaries,
//! trailing data and geometry. [`recovery`] decodes candidate PNG or BMP dimensions.
//!
//! For decoded pixels, [`transform`] exposes channels and bit planes, [`extract`]
//! reads selected bits, [`stereo`] compares shifted pixels, and [`combine`] applies
//! operations to pairs of images.

pub mod combine;
pub mod extract;
pub mod fileanalysis;
pub mod recovery;
pub mod rng;
pub mod stereo;
pub mod transform;

pub use combine::{CombineMode, CombineTransform};
pub use extract::{BitOrder, ChannelMask, ExtractDirection, ExtractOptions, RgbOrder};
pub use stereo::StereoTransform;
pub use transform::Transform;
