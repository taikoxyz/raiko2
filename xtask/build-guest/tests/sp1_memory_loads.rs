//! Runs `memcpy` and `memcmp` of the committed SP1 programs in a small RV64I interpreter.
//!
//! Both functions load whole words, so a load can hold bytes next to the source. That is safe while
//! each load is aligned and its 8-byte word holds a source byte, because SP1 reads the same word
//! for a single byte. The SP1 executor does not report such loads, so this test checks each one.
//! Review it when SP1 changes its memory words.
#![allow(clippy::cast_possible_truncation)]

use std::{mem::replace, ops::Range, slice::from_ref};

use object::{Object, ObjectSection, ObjectSymbol};
use xtask_build_guest::repo_root;

const SOURCE: u64 = 0x10_000;
const TARGET: u64 = 0x20_000;
const MEMORY: Range<u64> = SOURCE..0x30_000;

/// The code of one function that calls no other function and uses no stack.
#[derive(PartialEq)]
struct Function(Vec<u32>);

impl Function {
    fn load(elf: &[u8], name: &str) -> Option<Self> {
        let elf = object::File::parse(elf).unwrap();
        let symbol = elf.symbol_by_name(name)?;
        let range = (symbol.address(), symbol.size());
        let code = elf
            .sections()
            .find_map(|section| section.data_range(range.0, range.1).unwrap())
            .unwrap();
        let (words, rest) = code.as_chunks();
        assert!(rest.is_empty(), "{name} has compressed instructions");
        Some(Self(
            words.iter().copied().map(u32::from_le_bytes).collect(),
        ))
    }

    /// Calls the function and returns its result. Panics on a load that no word of `sources` holds
    /// and on a store outside `target`.
    fn call(
        &self,
        args: [u64; 3],
        memory: &mut [u8],
        sources: &[Range<u64>],
        target: &Range<u64>,
    ) -> u64 {
        const RETURN: u64 = u64::MAX - 3;
        let mut x = [0u64; 32];
        x[1] = RETURN;
        x[10..13].copy_from_slice(&args);
        let mut pc = 0u64;
        while pc != RETURN {
            let word = self.0[pc as usize / 4];
            let bits = |from: u32, count: u32| (word >> from) & ((1 << count) - 1);
            let (funct3, immediate) = (bits(12, 3), signed(bits(20, 12), 12));
            let (a, b) = (x[bits(15, 5) as usize], x[bits(20, 5) as usize]);
            let (mut rd, mut next) = (bits(7, 5) as usize, pc + 4);
            let result = match bits(0, 7) {
                // Loads.
                0x03 => {
                    let (address, size) = (a.wrapping_add(immediate), 1 << (funct3 & 3));
                    let word = address & !7;
                    let held = |s: &Range<u64>| !s.is_empty() && word < s.end && word + 8 > s.start;
                    assert!(
                        address % size == 0 && sources.iter().any(held),
                        "load of {size} bytes at {address:#x}, sources {sources:x?}"
                    );
                    let mut bytes = [0; 8];
                    let from = &memory[index(&(address..address + size))];
                    bytes[..from.len()].copy_from_slice(from);
                    let value = u64::from_le_bytes(bytes);
                    let unused = 64 - 8 * size as u32;
                    if funct3 < 4 {
                        ((value << unused).cast_signed() >> unused).cast_unsigned()
                    } else {
                        value
                    }
                }
                // Stores.
                0x23 => {
                    let offset = signed(bits(25, 7) << 5 | bits(7, 5), 12);
                    let (address, size) = (a.wrapping_add(offset), 1 << funct3);
                    assert!(
                        address % size == 0
                            && target.start <= address
                            && address + size <= target.end,
                        "store of {size} bytes at {address:#x}, target {target:x?}"
                    );
                    let to = &mut memory[index(&(address..address + size))];
                    to.copy_from_slice(&b.to_le_bytes()[..size as usize]);
                    rd = 0;
                    0
                }
                // Branches.
                0x63 => {
                    let holds = match funct3 & 6 {
                        0 => a == b,
                        4 => a.cast_signed() < b.cast_signed(),
                        _ => a < b,
                    };
                    if holds == (funct3 & 1 == 0) {
                        let high = bits(31, 1) << 12 | bits(7, 1) << 11;
                        let offset = high | bits(25, 6) << 5 | bits(8, 4) << 1;
                        next = pc.wrapping_add(signed(offset, 13));
                    }
                    rd = 0;
                    0
                }
                // Operations with an immediate, then with two registers except M ones.
                0x13 => alu(funct3, a, immediate, funct3 == 5 && bits(30, 1) == 1),
                0x33 if bits(25, 1) == 0 => alu(funct3, a, b, bits(30, 1) == 1),
                // ADDIW.
                0x1b if funct3 == 0 => signed(a.wrapping_add(immediate) as u32, 32),
                // LUI and AUIPC.
                0x37 => signed(word & !0xfff, 32),
                0x17 => pc.wrapping_add(signed(word & !0xfff, 32)),
                // JAL and JALR.
                0x6f => {
                    let high = bits(31, 1) << 20 | bits(12, 8) << 12;
                    let offset = high | bits(20, 1) << 11 | bits(21, 10) << 1;
                    replace(&mut next, pc.wrapping_add(signed(offset, 21)))
                }
                0x67 => replace(&mut next, a.wrapping_add(immediate) & !1),
                _ => panic!("the interpreter does not know instruction {word:#010x}"),
            };
            if rd != 0 {
                x[rd] = result;
            }
            pc = next;
        }
        x[10]
    }
}

/// Extends the sign of the low `width` bits.
fn signed(value: u32, width: u32) -> u64 {
    i64::from((value << (32 - width)).cast_signed() >> (32 - width)).cast_unsigned()
}

/// `alternative` selects SUB and SRA.
fn alu(funct3: u32, a: u64, b: u64, alternative: bool) -> u64 {
    let shift = b & 63;
    match (funct3, alternative) {
        (0, false) => a.wrapping_add(b),
        (0, true) => a.wrapping_sub(b),
        (1, _) => a << shift,
        (2, _) => u64::from(a.cast_signed() < b.cast_signed()),
        (3, _) => u64::from(a < b),
        (4, _) => a ^ b,
        (5, false) => a >> shift,
        (5, true) => (a.cast_signed() >> shift).cast_unsigned(),
        (6, _) => a | b,
        _ => a & b,
    }
}

/// The different versions of a function in the SP1 programs. Linking does not change their code.
fn versions(name: &str) -> Vec<Function> {
    let mut versions = Vec::new();
    for entry in std::fs::read_dir(repo_root().join("crates/guests/elf")).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_str().unwrap();
        if !file.starts_with("sp1_") || path.extension().is_none_or(|e| e != "elf") {
            continue;
        }
        let function = Function::load(&std::fs::read(path).unwrap(), name);
        versions.extend(function.filter(|f| !versions.contains(f)));
    }
    assert!(!versions.is_empty(), "no program has {name}");
    versions
}

/// Every length around the unrolled blocks with every alignment of both ranges.
fn ranges() -> impl Iterator<Item = (Range<u64>, Range<u64>)> {
    let lengths = (0..=600).chain(1016..=1040).chain([4099]);
    lengths.flat_map(|len| {
        (0..64).map(move |offsets| {
            let (source, target) = (SOURCE + 64 + offsets / 8, TARGET + 64 + offsets % 8);
            (source..source + len, target..target + len)
        })
    })
}

fn memory() -> Vec<u8> {
    let byte = |i: u64| (i.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as u8;
    MEMORY.map(byte).collect()
}

fn index(range: &Range<u64>) -> Range<usize> {
    (range.start - MEMORY.start) as usize..(range.end - MEMORY.start) as usize
}

#[test]
fn memcpy_loads_only_words_that_hold_a_source_byte() {
    let original = memory();
    let mut memory = original.clone();
    for memcpy in versions("memcpy") {
        for (source, target) in ranges() {
            let args = [target.start, source.start, source.end - source.start];
            let returned = memcpy.call(args, &mut memory, from_ref(&source), &target);
            assert_eq!(returned, target.start);
            let copy = &mut memory[index(&target)];
            assert!(*copy == original[index(&source)], "{source:x?} {target:x?}");
            copy.copy_from_slice(&original[index(&target)]);
        }
    }
}

#[test]
fn memcmp_loads_only_words_that_hold_a_source_byte() {
    let mut memory = memory();
    for memcmp in versions("memcmp") {
        for (lhs, rhs) in ranges() {
            memory.copy_within(index(&lhs), index(&rhs).start);
            let args = [lhs.start, rhs.start, lhs.end - lhs.start];
            let sources = [lhs, rhs];
            let compare = |memory: &mut [u8]| {
                let result = memcmp.call(args, memory, &sources, &(0..0));
                (result as u32).cast_signed().signum()
            };
            assert_eq!(compare(&mut memory), 0, "{sources:x?}");
            let Range { start, end } = index(&sources[1]);
            // A difference in the first, a middle or the last byte.
            for at in [start, start.midpoint(end), end - 1] {
                if !(start..end).contains(&at) {
                    continue;
                }
                let byte = memory[at];
                memory[at] = byte.wrapping_add(0x55);
                let order = byte.cmp(&memory[at]) as i32;
                assert_eq!(compare(&mut memory), order, "{sources:x?} {at:#x}");
                memory[at] = byte;
            }
        }
    }
}

/// Runs a function that loads only the word at `SOURCE + 8`.
fn load_second_word(source: &Range<u64>) {
    // ld a0, 8(a0), then ret.
    let code = Function(vec![0x0085_3503, 0x0000_8067]);
    code.call([SOURCE, 0, 0], &mut memory(), from_ref(source), &(0..0));
}

#[test]
#[should_panic(expected = "load of 8 bytes at 0x10008")]
fn a_load_of_a_word_without_a_source_byte_fails() {
    load_second_word(&(SOURCE..SOURCE + 8));
}

#[test]
#[should_panic(expected = "load of 8 bytes at 0x10008")]
fn a_load_for_an_empty_source_fails() {
    load_second_word(&(SOURCE + 9..SOURCE + 9));
}
