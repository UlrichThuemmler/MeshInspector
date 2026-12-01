//! SmartLodBatcher — UV-first lowpoly generator for MeshInspector.
//!
//! Pipeline (see `README.md`): seams → UV charts → flattening and packing on the full
//! resolution mesh → UV-aware QEM reduction → validation → export. The algorithm
//! modules know nothing about the host; `plugin` connects them to the panel and jobs.

// Component loops (`for k in 0..3`) index several parallel arrays at once; rewriting
// them as iterator chains makes the vector math harder to read, not easier.
#![allow(clippy::needless_range_loop)]

pub mod bvh;
pub mod charts;
pub mod cut;
pub mod export;
pub mod math;
pub mod mesh;
pub mod mirror;
pub mod pack;
pub mod paint;
pub mod plugin;
pub mod realdata;
pub mod simplify;
pub mod unwrap;
pub mod uvgen;
pub mod validate;
pub mod workspace;

meshinspector_plugin::export_plugin!(plugin::SmartLodBatcher);
