//! revm re-exports the guest's Alloy maps but also uses sets for warm storage keys, and an
//! insertion-ordered map for the EIP-7928 block access list.
#![no_std]

extern crate alloc;

mod index_map;

pub use alloc::collections::BTreeSet as HashSet;
pub use index_map::OrderedIndexMap;
pub use upstream::*;

pub type AddressIndexMap<V> = OrderedIndexMap<Address, V>;
