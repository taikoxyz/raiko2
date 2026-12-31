//! Checks the `memcpy` and `memset` of `patches/mem.s` against byte loops at every alignment.
//!
//! The host cannot run the assembly, so a test executes this program instead.
#![no_main]
#![allow(missing_docs)]
sp1_zkvm::entrypoint!(main);

use core::{
    hint::black_box,
    ptr::{read_volatile, write_volatile},
};

extern "C" {
    fn memcpy(to: *mut u8, from: *const u8, len: usize) -> *mut u8;
    fn memset(to: *mut u8, value: i32, len: usize) -> *mut u8;
}

/// Bytes around the target that a call must not change.
const MARGIN: usize = 9;

#[repr(align(8))]
struct Buffer([u8; 1200]);

// Volatile accesses keep the compiler from turning these loops into calls of the tested functions.
fn fill(buffer: &mut Buffer, len: usize, value: impl Fn(usize) -> u8) {
    for (i, byte) in buffer.0[..len].iter_mut().enumerate() {
        unsafe { write_volatile(byte, value(i)) };
    }
}

fn check(buffer: &Buffer, len: usize, expected: impl Fn(usize) -> u8) {
    for (i, byte) in buffer.0[..len].iter().enumerate() {
        assert_eq!(unsafe { read_volatile(byte) }, expected(i), "byte {i}");
    }
}

pub fn main() {
    let byte = |i: usize| (i as u8).wrapping_mul(37).wrapping_add((i >> 8) as u8) | 1;
    let mut from = Buffer([0; 1200]);
    let mut to = Buffer([0; 1200]);
    fill(&mut from, 1200, byte);

    // All short lengths, then the ones around each unrolled block.
    let long = [
        120, 127, 128, 129, 136, 137, 191, 192, 193, 200, 255, 256, 257, 263, 264, 265, 320, 511,
        512, 513, 519, 521, 532, 577, 1023, 1024, 1025, 1100,
    ];
    let mut calls = 0u32;
    for len in (0..=100).chain(long) {
        for to_offset in 8..16 {
            let end = to_offset + len;
            for from_offset in 8..16 {
                if len > 100 && (from_offset * 3 + to_offset + len) % 4 != 0 {
                    continue;
                }
                fill(&mut to, end + MARGIN, |_| 0);
                let target = unsafe { to.0.as_mut_ptr().add(to_offset) };
                let source = unsafe { from.0.as_ptr().add(from_offset) };
                let returned =
                    unsafe { memcpy(black_box(target), black_box(source), black_box(len)) };
                assert_eq!(returned, target);
                check(&to, end + MARGIN, |i| {
                    if (to_offset..end).contains(&i) {
                        byte(i - to_offset + from_offset)
                    } else {
                        0
                    }
                });
                calls += 1;
            }
            for value in [0, 0x5a, 0x1ff] {
                fill(&mut to, end + MARGIN, |_| 0x33);
                let target = unsafe { to.0.as_mut_ptr().add(to_offset) };
                let returned =
                    unsafe { memset(black_box(target), black_box(value), black_box(len)) };
                assert_eq!(returned, target);
                check(&to, end + MARGIN, |i| {
                    if (to_offset..end).contains(&i) {
                        value as u8
                    } else {
                        0x33
                    }
                });
                calls += 1;
            }
        }
    }
    sp1_zkvm::io::commit_slice(&calls.to_le_bytes());
}
