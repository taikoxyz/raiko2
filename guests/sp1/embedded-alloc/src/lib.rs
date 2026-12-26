//! Replaces the TLSF heap that `sp1-zkvm` and `ziskos` link, through `[patch.crates-io]`.
//!
//! A freed block goes to the free list of its size class and is never split or merged. An
//! allocation takes the head of that list, or fresh memory when the list is empty. The guests are
//! single threaded, so it needs no locking. It never compacts: SP1 has more than 100 GiB of address
//! space, and every Etna range measured on ZisK fits in its 512 MiB.
#![no_std]
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::null_mut;

const ALIGN: usize = 16;
/// Largest request that is rounded to a multiple of `ALIGN`. Larger ones round to a power of two.
const SMALL_MAX: usize = 1024;
const SMALL_CLASSES: usize = SMALL_MAX / ALIGN + 1;
/// Powers of two from `2 * SMALL_MAX` to `2^63`, which covers every valid `Layout`.
const LARGE_CLASSES: usize = 63 - SMALL_MAX.ilog2() as usize;

struct State {
    next: usize,
    end: usize,
    small: [usize; SMALL_CLASSES],
    large: [usize; LARGE_CLASSES],
}

impl State {
    /// The free list of a request and the size of its blocks.
    #[inline(always)]
    fn class(&mut self, size: usize) -> (&mut usize, usize) {
        if size <= SMALL_MAX {
            let units = size.div_ceil(ALIGN);
            return (&mut self.small[units], units * ALIGN);
        }
        let (mut index, mut block) = (0, 2 * SMALL_MAX);
        while block < size {
            block <<= 1;
            index += 1;
        }
        (&mut self.large[index], block)
    }

    #[inline(always)]
    fn fresh(&mut self, size: usize, align: usize) -> *mut u8 {
        let start = (self.next + align - 1) & !(align - 1);
        match start.checked_add(size) {
            Some(end) if end <= self.end => {
                self.next = end;
                start as *mut u8
            }
            _ => null_mut(),
        }
    }
}

pub struct TlsfHeap(UnsafeCell<State>);

// SAFETY: the SP1 guest has one thread and no interrupts.
unsafe impl Sync for TlsfHeap {}

impl TlsfHeap {
    pub const fn empty() -> Self {
        Self(UnsafeCell::new(State {
            next: 0,
            end: 0,
            small: [0; SMALL_CLASSES],
            large: [0; LARGE_CLASSES],
        }))
    }

    /// # Safety
    /// `start..start + size` must be unused memory. Call this once, before the first allocation.
    pub unsafe fn init(&self, start: usize, size: usize) {
        let state = &mut *self.0.get();
        state.next = start;
        state.end = start + size;
    }
}

// SAFETY: a block is either on one free list or handed out, and `fresh` never returns the same
// address twice. Alignments above `ALIGN` get fresh memory and are not reused.
unsafe impl GlobalAlloc for TlsfHeap {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let state = &mut *self.0.get();
        if layout.align() > ALIGN {
            return state.fresh(layout.size(), layout.align());
        }
        let (head, block) = state.class(layout.size());
        let free = *head;
        if free == 0 {
            return state.fresh(block, ALIGN);
        }
        *head = *(free as *const usize);
        free as *mut u8
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if layout.align() > ALIGN {
            return;
        }
        let (head, _) = (*self.0.get()).class(layout.size());
        *block.cast::<usize>() = *head;
        *head = block as usize;
    }
}
