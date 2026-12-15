//! revm hands out a block access list entry's position as its `AccountId` and reads entries back by
//! position, so entries stay in a `Vec` in insertion order.
use alloc::collections::btree_map::Entry as TreeEntry;
use alloc::{collections::BTreeMap, vec::Vec};
use core::fmt;

/// The subset of `indexmap::IndexMap` that revm calls.
#[derive(Clone)]
pub struct OrderedIndexMap<K, V> {
    entries: Vec<(K, V)>,
    positions: BTreeMap<K, usize>,
}

impl<K, V> OrderedIndexMap<K, V> {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            positions: BTreeMap::new(),
        }
    }

    /// revm passes `Default::default()` for a hasher, which this map has no use for.
    pub fn with_capacity_and_hasher(capacity: usize, _hasher: ()) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            positions: BTreeMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get_index(&self, index: usize) -> Option<(&K, &V)> {
        self.entries.get(index).map(|(k, v)| (k, v))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&K, &V)> + DoubleEndedIterator {
        self.entries.iter().map(|(k, v)| (k, v))
    }
}

impl<K: Ord + Clone, V> OrderedIndexMap<K, V> {
    pub fn get_full(&self, key: &K) -> Option<(usize, &K, &V)> {
        let index = *self.positions.get(key)?;
        let (k, v) = &self.entries[index];
        Some((index, k, v))
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.get_full(key).map(|(_, _, v)| v)
    }

    /// As in `indexmap`, an existing key keeps its position.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.positions.entry(key.clone()) {
            TreeEntry::Occupied(entry) => {
                Some(core::mem::replace(&mut self.entries[*entry.get()].1, value))
            }
            TreeEntry::Vacant(entry) => {
                entry.insert(self.entries.len());
                self.entries.push((key, value));
                None
            }
        }
    }

    pub fn entry(&mut self, key: K) -> Entry<'_, K, V> {
        Entry { map: self, key }
    }
}

pub struct Entry<'a, K, V> {
    map: &'a mut OrderedIndexMap<K, V>,
    key: K,
}

impl<'a, K: Ord + Clone, V: Default> Entry<'a, K, V> {
    pub fn or_default(self) -> &'a mut V {
        let Self { map, key } = self;
        let index = *map.positions.entry(key.clone()).or_insert_with(|| {
            let index = map.entries.len();
            map.entries.push((key, V::default()));
            index
        });
        &mut map.entries[index].1
    }
}

impl<K, V> Default for OrderedIndexMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for OrderedIndexMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// Ignores order, as `indexmap` does.
impl<K: Ord + Clone, V: PartialEq> PartialEq for OrderedIndexMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|(k, v)| other.get(k) == Some(v))
    }
}

impl<K: Ord + Clone, V: Eq> Eq for OrderedIndexMap<K, V> {}

impl<K: Ord + Clone, V> FromIterator<(K, V)> for OrderedIndexMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = Self::new();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}

impl<K, V> IntoIterator for OrderedIndexMap<K, V> {
    type Item = (K, V);
    type IntoIter = alloc::vec::IntoIter<(K, V)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use super::OrderedIndexMap;
    use core::{fmt, marker::PhantomData};
    use serde::{
        de::{MapAccess, Visitor},
        Deserialize, Deserializer, Serialize, Serializer,
    };

    impl<K: Serialize, V: Serialize> Serialize for OrderedIndexMap<K, V> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_map(self.iter())
        }
    }

    impl<'de, K, V> Deserialize<'de> for OrderedIndexMap<K, V>
    where
        K: Deserialize<'de> + Ord + Clone,
        V: Deserialize<'de>,
    {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct MapVisitor<K, V>(PhantomData<fn() -> (K, V)>);

            impl<'de, K, V> Visitor<'de> for MapVisitor<K, V>
            where
                K: Deserialize<'de> + Ord + Clone,
                V: Deserialize<'de>,
            {
                type Value = OrderedIndexMap<K, V>;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a map")
                }

                fn visit_map<A: MapAccess<'de>>(
                    self,
                    mut access: A,
                ) -> Result<Self::Value, A::Error> {
                    let mut map = OrderedIndexMap::new();
                    while let Some((k, v)) = access.next_entry()? {
                        map.insert(k, v);
                    }
                    Ok(map)
                }
            }

            deserializer.deserialize_map(MapVisitor(PhantomData))
        }
    }
}
