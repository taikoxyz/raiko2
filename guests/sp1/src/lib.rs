#![allow(missing_docs)]

pub mod crypto;
pub mod opcode_lab_impl;
pub mod precompile_lab_impl;
pub mod revm_opcode_lab_impl;

#[cfg(test)]
mod alloc_tests;
#[cfg(test)]
mod jump_tests;

#[cfg(test)]
mod tests {
    use crate::revm_opcode_lab_impl::execute_revm_bytecode;

    #[test]
    fn revm_opcode_lab_executes_simple_bytecode() {
        let bytecode = [0x60, 0x02, 0x60, 0x03, 0x01, 0x00];
        assert_ne!(execute_revm_bytecode(&bytecode, 100_000), 0);
    }

    #[test]
    fn revm_opcode_lab_treats_truncated_ef01_as_invalid_opcode() {
        assert_eq!(
            execute_revm_bytecode(&[0xef, 0x01], 1_000_000),
            execute_revm_bytecode(&[0xfe], 1_000_000)
        );
    }

    #[test]
    fn revm_opcode_lab_treats_eip7702_designation_as_invalid_opcode() {
        let mut designation = [0; 23];
        designation[..3].copy_from_slice(&[0xef, 0x01, 0x00]);
        assert_eq!(
            execute_revm_bytecode(&designation, 1_000_000),
            execute_revm_bytecode(&[0xfe], 1_000_000)
        );
    }
}
