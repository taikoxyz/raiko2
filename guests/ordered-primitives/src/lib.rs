//! revm re-exports the guest's Alloy maps but also uses sets for warm storage keys.
#![no_std]

extern crate alloc;

pub use alloc::collections::BTreeSet as HashSet;
pub use upstream::*;
