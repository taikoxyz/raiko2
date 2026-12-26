use embedded_alloc::TlsfHeap;
use std::alloc::{GlobalAlloc, Layout};

const REGION: usize = 1 << 24;

fn with_heap(size: usize, test: impl FnOnce(&TlsfHeap)) {
    let mut region = vec![0u128; size / 16];
    let heap = TlsfHeap::empty();
    // SAFETY: `region` outlives the heap, and only the heap uses it.
    unsafe { heap.init(region.as_mut_ptr() as usize, size) };
    test(&heap);
}

#[test]
fn live_blocks_are_aligned_and_never_overlap() {
    with_heap(REGION, |heap| {
        let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();
        let mut state = 7u64;
        let mut random = |below: usize| {
            state = state
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            (state >> 33) as usize % below
        };
        for step in 0..40_000 {
            if live.len() == 200 || (!live.is_empty() && random(2) == 0) {
                let (block, layout, mark) = live.swap_remove(random(live.len()));
                // SAFETY: the block is live and `layout.size()` bytes were written to it.
                unsafe {
                    let bytes = std::slice::from_raw_parts(block, layout.size());
                    assert!(bytes.iter().all(|b| *b == mark), "step {step}: {layout:?}");
                    heap.dealloc(block, layout);
                }
                continue;
            }
            let range = [16, 64, 1040, 5000][random(4)];
            let size = 1 + random(range);
            let align = if random(100) == 0 { 64 } else { 1 << random(5) };
            let layout = Layout::from_size_align(size, align).unwrap();
            // SAFETY: the size is not zero, and the write stays inside the new block.
            unsafe {
                let block = heap.alloc(layout);
                assert!(!block.is_null(), "step {step}: {layout:?}");
                assert_eq!(block as usize % align, 0);
                block.write_bytes(step as u8, size);
                live.push((block, layout, step as u8));
            }
        }
    });
}

#[test]
fn a_freed_block_serves_the_next_request_of_its_class() {
    with_heap(REGION, |heap| {
        for (size, same) in [(1, 16), (17, 32), (1024, 1010), (1025, 2048), (5000, 8192)] {
            let first = Layout::from_size_align(size, 8).unwrap();
            let second = Layout::from_size_align(same, 8).unwrap();
            // SAFETY: both sizes are not zero, and `first` is the layout of the freed block.
            unsafe {
                let block = heap.alloc(first);
                heap.dealloc(block, first);
                assert_eq!(heap.alloc(second), block);
            }
        }
    });
}

#[test]
fn an_impossible_request_fails_and_leaves_the_heap_usable() {
    with_heap(4096, |heap| {
        // SAFETY: no size is zero.
        unsafe {
            for size in [4097, 1 << 40, isize::MAX as usize - 15] {
                let layout = Layout::from_size_align(size, 16).unwrap();
                assert!(heap.alloc(layout).is_null());
            }
            let layout = Layout::from_size_align(16, 16).unwrap();
            assert!(!heap.alloc(layout).is_null());
        }
    });
}
