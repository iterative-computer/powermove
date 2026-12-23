//! Zero-dependency `no_std + alloc` procedural 3D modeling kernel for Powermove.
#![cfg_attr(not(feature = "std"), no_std)]
extern crate alloc;

pub mod bevel;
pub mod boolean;
pub mod csg;
pub mod dsl;
pub mod edit;
pub mod export;
pub mod generate;
pub mod glb;
pub mod material;
pub mod math;
pub mod mesh;
pub mod meshopt;
pub mod preview;
pub mod spatial;
pub mod tri2d;
