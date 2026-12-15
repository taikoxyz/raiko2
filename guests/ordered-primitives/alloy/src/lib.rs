//! Guest-only collection aliases for Alloy 1.6.1.
#![no_std]

extern crate alloc;

pub use upstream::*;

#[cfg(feature = "map")]
pub mod map;
