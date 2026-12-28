use crate::revm_opcode_lab_impl::execute_bytecode;
use evm2::interpreter::op;

#[test]
fn evm2_distinguishes_jump_destinations_from_push_data() {
    for push in op::PUSH1..=op::PUSH32 {
        let width = push - op::PUSH1 + 1;
        let mut code = vec![op::PUSH1, 4 + width, op::JUMP, push];
        code.extend(std::iter::repeat_n(op::JUMPDEST, usize::from(width) + 1));
        code.push(op::STOP);

        // The last JUMPDEST follows the immediate. The previous byte belongs to PUSH.
        assert_eq!(execute_bytecode(&code, 100_000), (21_012 * 31 + 1) * 31);
        code[1] -= 1;
        assert_eq!(execute_bytecode(&code, 100_000), 100_000 * 31);
    }
}
