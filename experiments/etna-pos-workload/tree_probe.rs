//! Observe search depth through comparisons, without inspecting private tree nodes.
use std::{cell::Cell, cmp::Ordering, collections::BTreeMap};

thread_local! { static COUNT: Cell<usize> = const { Cell::new(0) }; }

#[derive(Eq, PartialEq)]
struct Key(u32);

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        COUNT.set(COUNT.get() + 1);
        self.0.cmp(&other.0)
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn depth(map: &BTreeMap<Key, ()>) -> usize {
    COUNT.set(0);
    assert!(!map.contains_key(&Key(0)));
    COUNT.get()
}

fn main() {
    let cap: u32 = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "100000".into())
        .parse()
        .unwrap();
    for ascending in [true, false] {
        let order = if ascending { "ascending" } else { "descending" };
        let mut map = BTreeMap::new();
        let mut previous = 0;
        for size in 1..=cap {
            let key = if ascending { size } else { cap - size + 1 };
            map.insert(Key(key), ());
            let current = depth(&map);
            if current != previous {
                println!("{order} {size} {previous} {current}");
                previous = current;
            }
        }
    }
    let mut size: u32 = 1;
    while size <= cap {
        let build = |n| (1..=n).map(|i| (Key(i), ())).collect::<BTreeMap<_, _>>();
        let before = depth(&build(size - 1));
        let after = depth(&build(size));
        println!("collect {size} {before} {after}");
        assert_eq!(after, before + 1);
        let Some(next) = size.checked_mul(12) else {
            break;
        };
        size = next;
    }
}
