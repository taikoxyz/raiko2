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
pub unsafe extern "C" fn free(_size: *const c_void) {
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
    output.copy_from_nonoverlapping(hash.as_ptr(), hash.len());
}

/// Defines the libatomic entry points of one integer width as plain loads and stores.
///
/// The guest build lowers atomics with `-C passes=lower-atomic`, but rustc leaves that pass out
/// of the merged LTO module. The atomics in std's bitcode then reach the RISC-V backend, which
/// has no atomic instructions on this target and emits these calls. The guest runs one thread.
///
/// std's `fence` instructions survive the same way and no library call stands in for them. SP1
/// cannot execute a `fence`, so the guest must never reach one.
#[cfg(target_os = "zkvm")]
macro_rules! single_threaded_atomics {
    ($int:ty: $load:ident $store:ident $exchange:ident $compare_exchange:ident
        $add:ident $sub:ident $and:ident $or:ident $xor:ident) => {
        #[no_mangle]
        pub unsafe extern "C" fn $load(target: *const $int, _order: i32) -> $int {
            target.read()
        }

        #[no_mangle]
        pub unsafe extern "C" fn $store(target: *mut $int, value: $int, _order: i32) {
            target.write(value);
        }

        #[no_mangle]
        pub unsafe extern "C" fn $exchange(target: *mut $int, value: $int, _order: i32) -> $int {
            target.replace(value)
        }

        #[no_mangle]
        pub unsafe extern "C" fn $compare_exchange(
            target: *mut $int,
            expected: *mut $int,
            desired: $int,
            _success: i32,
            _failure: i32,
        ) -> bool {
            let current = target.read();
            if current == expected.read() {
                target.write(desired);
                true
            } else {
                expected.write(current);
                false
            }
        }

        single_threaded_atomics!(@fetch $int: $add wrapping_add, $sub wrapping_sub);
        single_threaded_atomics!(@fetch $int: $and bitand, $or bitor, $xor bitxor);
    };
    (@fetch $int:ty: $($name:ident $op:ident),+) => {
        $(
            #[no_mangle]
            pub unsafe extern "C" fn $name(target: *mut $int, value: $int, _order: i32) -> $int {
                #[allow(unused_imports)]
                use core::ops::{BitAnd, BitOr, BitXor};
                target.replace(target.read().$op(value))
            }
        )+
    };
}

#[cfg(target_os = "zkvm")]
single_threaded_atomics!(u8: __atomic_load_1 __atomic_store_1 __atomic_exchange_1
    __atomic_compare_exchange_1 __atomic_fetch_add_1 __atomic_fetch_sub_1 __atomic_fetch_and_1
    __atomic_fetch_or_1 __atomic_fetch_xor_1);
#[cfg(target_os = "zkvm")]
single_threaded_atomics!(u16: __atomic_load_2 __atomic_store_2 __atomic_exchange_2
    __atomic_compare_exchange_2 __atomic_fetch_add_2 __atomic_fetch_sub_2 __atomic_fetch_and_2
    __atomic_fetch_or_2 __atomic_fetch_xor_2);
#[cfg(target_os = "zkvm")]
single_threaded_atomics!(u32: __atomic_load_4 __atomic_store_4 __atomic_exchange_4
    __atomic_compare_exchange_4 __atomic_fetch_add_4 __atomic_fetch_sub_4 __atomic_fetch_and_4
    __atomic_fetch_or_4 __atomic_fetch_xor_4);
#[cfg(target_os = "zkvm")]
single_threaded_atomics!(u64: __atomic_load_8 __atomic_store_8 __atomic_exchange_8
    __atomic_compare_exchange_8 __atomic_fetch_add_8 __atomic_fetch_sub_8 __atomic_fetch_and_8
    __atomic_fetch_or_8 __atomic_fetch_xor_8);
