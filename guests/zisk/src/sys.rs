//! C allocation functions for zlib, on top of the guest's global allocator.
use std::{
    alloc::{alloc, alloc_zeroed, Layout},
    ffi::c_void,
};

const C_ALIGNMENT: usize = 16;

fn layout(size: usize) -> Layout {
    Layout::from_size_align(size, C_ALIGNMENT).expect("C allocation is too large")
}

#[no_mangle]
unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    alloc(layout(size)).cast()
}

#[no_mangle]
unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
    alloc_zeroed(layout(
        count.checked_mul(size).expect("C allocation overflows"),
    ))
    .cast()
}

/// zlib frees too little memory to need its size, so `free` keeps the block.
#[no_mangle]
unsafe extern "C" fn free(_: *mut c_void) {}
