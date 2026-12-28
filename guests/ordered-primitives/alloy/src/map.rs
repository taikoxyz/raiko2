use alloc::collections::BTreeMap;
pub use alloc::collections::{
    btree_map as hash_map,
    btree_map::{Entry, OccupiedEntry, VacantEntry},
};
use core::{
    hash::{BuildHasher, Hash},
    ops::{Deref, DerefMut},
};
pub use upstream::map::*;
use upstream::{Address, B256, U256};

pub type AddressMap<V> = HashMap<Address, V>;
pub type B256Map<V> = HashMap<B256, V>;
pub type B256HashMap<V> = B256Map<V>;
pub type U256Map<V> = HashMap<U256, V>;
pub type U256Set = alloc::collections::BTreeSet<U256>;

// evm2's 52-byte (address, slot) keys share the ordered Entry type. Reth's
// address and transaction-hash caches need the actual Alloy hash builders.
pub type FbBuildHasher<const N: usize> = <[u8; N] as FixedBytesBackend>::Hasher;

pub trait FixedBytesBackend {
    type Hasher;
}

impl FixedBytesBackend for [u8; 20] {
    type Hasher = upstream::map::FbBuildHasher<20>;
}

impl FixedBytesBackend for [u8; 32] {
    type Hasher = upstream::map::FbBuildHasher<32>;
}

impl FixedBytesBackend for [u8; 52] {
    type Hasher = Ordered;
}

// alloy-serde's quantity codec takes an explicit H: BuildHasher and accepts keys
// without Ord. Preserve the upstream map for explicit hashers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ordered;

pub trait Backend {
    type Map<K, V>;
    fn with_capacity<K, V>(self, capacity: usize) -> Self::Map<K, V>;
}

impl Backend for Ordered {
    type Map<K, V> = BTreeMap<K, V>;

    fn with_capacity<K, V>(self, _: usize) -> Self::Map<K, V> {
        BTreeMap::new()
    }
}

impl<H: BuildHasher> Backend for H {
    type Map<K, V> = upstream::map::HashMap<K, V, H>;

    fn with_capacity<K, V>(self, capacity: usize) -> Self::Map<K, V> {
        upstream::map::HashMap::with_capacity_and_hasher(capacity, self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        transparent,
        bound(
            serialize = "H::Map<K, V>: serde::Serialize",
            deserialize = "H::Map<K, V>: serde::Deserialize<'de>"
        )
    )
)]
pub struct HashMap<K, V, H: Backend = Ordered>(H::Map<K, V>);

impl<K, V, H: Backend> HashMap<K, V, H> {
    pub fn with_hasher(hasher: H) -> Self {
        Self::with_capacity_and_hasher(0, hasher)
    }

    pub fn with_capacity_and_hasher(capacity: usize, hasher: H) -> Self {
        Self(hasher.with_capacity(capacity))
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V>
    where
        H::Map<K, V>: Insert<K, V>,
    {
        self.0.insert_entry(key, value)
    }
}

pub trait Insert<K, V> {
    fn insert_entry(&mut self, key: K, value: V) -> Option<V>;
}

impl<K: Ord, V> Insert<K, V> for BTreeMap<K, V> {
    fn insert_entry(&mut self, key: K, value: V) -> Option<V> {
        self.insert(key, value)
    }
}

impl<K: Eq + Hash, V, H: BuildHasher> Insert<K, V> for upstream::map::HashMap<K, V, H> {
    fn insert_entry(&mut self, key: K, value: V) -> Option<V> {
        self.insert(key, value)
    }
}

impl<K, V, H: BuildHasher> HashMap<K, V, H> {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<K, V> HashMap<K, V> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    // A tree does not retain spare slots after clearing. In particular, evm2
    // must never replace a nonempty map when checking its storage pool.
    pub fn capacity(&self) -> usize {
        self.0.len()
    }

    pub fn extract_if<'a>(
        &'a mut self,
        predicate: impl FnMut(&K, &mut V) -> bool + 'a,
    ) -> impl Iterator<Item = (K, V)> + 'a
    where
        K: Ord,
    {
        self.0.extract_if(.., predicate)
    }

    pub fn shrink_to_fit(&mut self) {}

    pub fn reserve(&mut self, _: usize) {}

    pub fn into_keys(self) -> hash_map::IntoKeys<K, V> {
        self.0.into_keys()
    }

    pub fn drain(&mut self) -> hash_map::IntoIter<K, V> {
        core::mem::take(&mut self.0).into_iter()
    }
}

impl<K, V> Deref for HashMap<K, V> {
    type Target = BTreeMap<K, V>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<K, V> DerefMut for HashMap<K, V> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<K, V> Default for HashMap<K, V> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for HashMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl<K, V> IntoIterator for HashMap<K, V> {
    type Item = (K, V);
    type IntoIter = hash_map::IntoIter<K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, K, V, H: Backend> IntoIterator for &'a HashMap<K, V, H>
where
    &'a H::Map<K, V>: IntoIterator,
{
    type Item = <&'a H::Map<K, V> as IntoIterator>::Item;
    type IntoIter = <&'a H::Map<K, V> as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        (&self.0).into_iter()
    }
}

impl<'a, K, V> IntoIterator for &'a mut HashMap<K, V> {
    type Item = (&'a K, &'a mut V);
    type IntoIter = hash_map::IterMut<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut()
    }
}
