//! This is a basic implementation of custom memory allocation functions that mimic C-style memory management.
//! This implementation is designed to be used in ZkVM where we cross-compile Rust code with C
//! due to the dependency of c-kzg. This modification also requires env var:
//!     $ CC="gcc"
//!     $ CC_riscv64im_succinct_zkvm_elf="riscv64-unknown-elf-gcc"
//! which is set in the build pipeline

use std::{
    alloc::{alloc, handle_alloc_error, Layout},
    ffi::c_void,
};

#[no_mangle]
pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    let layout = Layout::from_size_align(size, 4).expect("unable to allocate more memory");
    let ptr = alloc(layout);

    if ptr.is_null() {
        handle_alloc_error(layout);
    }

    ptr as *mut c_void
}

#[no_mangle]
pub unsafe extern "C" fn calloc(nobj: usize, size: usize) -> *mut c_void {
    malloc(nobj * size)
}

#[no_mangle]
pub unsafe extern "C" fn free(_ptr: *mut c_void) {
    // Intentionally a no-op, since the zkvm allocator is a bump allocator
}

/// LLVM intrinsics that is not available in in the RiscV asm set used in SP1
/// needed by rust_secp256k1
#[no_mangle]
pub extern "C" fn __ctzsi2(x: u32) -> u32 {
    x.trailing_zeros()
}

/// Replaces the `memcmp` the toolchain links by default, which compares one byte at a time.
#[cfg(target_os = "zkvm")]
#[no_mangle]
pub unsafe extern "C" fn memcmp(lhs: *const u8, rhs: *const u8, len: usize) -> i32 {
    raiko2_guest_common::mem::compare_bytes(lhs, rhs, len)
}

/// Keccak-256 entry point that `alloy-primitives` calls under its `native-keccak` feature.
#[cfg(target_os = "zkvm")]
#[no_mangle]
pub unsafe extern "C" fn native_keccak256(bytes: *const u8, len: usize, output: *mut u8) {
    let input = core::slice::from_raw_parts(bytes, len);
    let hash = raiko2_guest_common::keccak::keccak256_with(input, |state| {
        sp1_zkvm::syscalls::syscall_keccak_permute(state);
    });
    let words = output.cast::<[u64; 4]>();
    if words.is_aligned() {
        // Four stores cost less than a call of `memcpy`.
        let (hash, _) = hash.as_chunks::<8>();
        words.write(core::array::from_fn(|i| u64::from_ne_bytes(hash[i])));
    } else {
        output.copy_from_nonoverlapping(hash.as_ptr(), hash.len());
    }
}
