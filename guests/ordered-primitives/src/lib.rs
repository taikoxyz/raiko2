//! Guest-only collection aliases for revm 43. Keep primitives, fork rules and
//! constants from the published revision. Shadow revm's top-level map
//! aliases and keep Alloy's own collections unchanged.
#![no_std]

extern crate alloc;

use alloc::collections::BTreeMap;
use core::ops::{Deref, DerefMut};

pub use alloc::collections::{btree_map as hash_map, BTreeSet as HashSet};
pub use upstream::*;

pub type AddressMap<V> = OrderedMap<Address, V>;
pub type U256Map<V> = OrderedMap<U256, V>;
pub type StorageKeyMap<V> = OrderedMap<StorageKey, V>;
pub type B256Map<V> = OrderedMap<B256, V>;
pub type HashMap<K, V> = OrderedMap<K, V>;

/// Adapt revm capacity hints, drains and consuming iterators to a B-tree.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
pub struct OrderedMap<K: Ord, V>(BTreeMap<K, V>);

impl<K: Ord, V> OrderedMap<K, V> {
    /// A B-tree allocates nodes on demand, so capacity hints are unnecessary.
    pub fn reserve(&mut self, _additional: usize) {}

    pub fn into_keys(self) -> hash_map::IntoKeys<K, V> {
        self.0.into_keys()
    }

    pub fn drain(&mut self) -> hash_map::IntoIter<K, V> {
        core::mem::take(&mut self.0).into_iter()
    }
}

impl<K: Ord, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord, V> Deref for OrderedMap<K, V> {
    type Target = BTreeMap<K, V>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<K: Ord, V> DerefMut for OrderedMap<K, V> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for OrderedMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl<K: Ord, V> IntoIterator for OrderedMap<K, V> {
    type Item = (K, V);
    type IntoIter = hash_map::IntoIter<K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, K: Ord, V> IntoIterator for &'a OrderedMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = hash_map::Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<'a, K: Ord, V> IntoIterator for &'a mut OrderedMap<K, V> {
    type Item = (&'a K, &'a mut V);
    type IntoIter = hash_map::IterMut<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut()
    }
}
