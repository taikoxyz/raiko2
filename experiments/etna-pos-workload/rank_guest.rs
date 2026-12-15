//! Replay lexicographic ranks, preserving the original order of distinct keys.
//! Outputs the number of transactions at each increase in comparison depth.
//! The SP1 SDK workload runner supplies three unused header fields and the raw trace.
#![cfg_attr(target_os = "zkvm", no_main)]

use std::{cell::Cell, cmp::Ordering, collections::BTreeMap, fmt::Write};

#[cfg(target_os = "zkvm")]
sp1_zkvm::entrypoint!(main);

#[derive(Clone, Eq)]
struct Key<'a>(u16, &'a Cell<usize>);

impl PartialEq for Key<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Ord for Key<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.1.set(self.1.get() + 1);
        self.0.cmp(&other.0)
    }
}

impl PartialOrd for Key<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn main() {
    #[cfg(target_os = "zkvm")]
    let raw = {
        let _ = sp1_zkvm::io::read::<u8>();
        let _ = sp1_zkvm::io::read::<u64>();
        let _ = sp1_zkvm::io::read::<u64>();
        sp1_zkvm::io::read_vec()
    };
    #[cfg(not(target_os = "zkvm"))]
    let raw = std::fs::read(std::env::args().nth(1).expect("raw rank trace")).unwrap();

    const N: usize = 1104;
    assert_eq!(raw.len(), (3 * N + 11) * 2);
    let mut ranks = raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    let mut report = String::new();
    for (name, base, has_suffix) in [
        ("read_roots", 2, false),
        ("storage_roots", 4, true),
        ("storage_nodes", 4, false),
    ] {
        let len = N + base + usize::from(has_suffix);
        let keys: Vec<_> = ranks.by_ref().take(len).collect();
        let count = Cell::new(0);
        let depth = |map: &BTreeMap<Key<'_>, ()>| {
            count.set(0);
            assert!(!map.contains_key(&Key(0, &count)));
            count.get()
        };
        let mut map = BTreeMap::new();
        let mut previous = 0;
        write!(report, "{name}").unwrap();
        for (i, &rank) in keys[..N + base].iter().enumerate() {
            assert!((1..=len).contains(&(rank as usize)));
            assert!(map.insert(Key(rank, &count), ()).is_none());
            let current = depth(&map);
            if current != previous && i + 1 > base {
                write!(report, " {}", i + 1 - base).unwrap();
            }
            previous = current;
            if has_suffix && i + 1 > base {
                let n = i + 1 - base;
                // Check all prefixes on host. Restrict guest allocations to adjacent pairs.
                if !cfg!(target_os = "zkvm") || [6, 7, 8, 100, 101, 825, 826, 1104].contains(&n) {
                    let mut post = map.clone();
                    assert!(post.insert(Key(keys[len - 1], &count), ()).is_none());
                    if depth(&post) > current {
                        write!(report, " post@{n}").unwrap();
                    }
                }
            }
        }
        report.push('\n');
    }
    #[cfg(target_os = "zkvm")]
    sp1_zkvm::io::commit_slice(report.as_bytes());
    #[cfg(not(target_os = "zkvm"))]
    print!("{report}");
}
