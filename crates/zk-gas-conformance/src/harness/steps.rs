//! Compare the ordinary Unzen path against a real inspector, including the SP1 engine
//! overrides. Keep trace disabled in the SP1 run so the loop can defer cursor publication.

use super::*;
use alethia_reth_evm::evm::TaikoEvmTypes;
use evm2::{
    Inspector, TxResult,
    interpreter::{Interpreter, op},
};

#[derive(Default)]
struct Observer {
    steps: Vec<(usize, u8)>,
    ends: usize,
}

impl Inspector<TaikoEvmTypes> for Observer {
    fn step(&mut self, interp: &mut Interpreter<'_, '_, TaikoEvmTypes>) {
        self.steps.push((interp.pc(), interp.opcode()));
    }

    fn step_end(&mut self, _: &mut Interpreter<'_, '_, TaikoEvmTypes>) {
        self.ends += 1;
    }
}

fn run(
    code: &[u8],
    gas: u64,
    budget: u64,
    observe: bool,
) -> (Option<TxResult<TaikoEvmTypes>>, u64) {
    let to = Address::repeat_byte(0x22);
    let account = AllocAccount {
        code: Bytes::copy_from_slice(code),
        balance: U256::ZERO,
        nonce: U64::ZERO,
        storage: BTreeMap::new(),
    };
    let input = HarnessInput {
        alloc: BTreeMap::from([(to, account)]),
        caller: Address::repeat_byte(0x11),
        to,
        frame_gas: U64::from(gas),
        zk_block_limit: U64::from(BLOCK_ZK_GAS_LIMIT),
        number: U256::from(200),
        timestamp: U256::from(12),
        coinbase: Address::ZERO,
    };
    let mut evm = factory_evm(&input).unwrap();
    evm.meter_mut()
        .unwrap()
        .reserve_block_budget(BLOCK_ZK_GAS_LIMIT - budget)
        .unwrap();
    if observe {
        evm.set_inspector(Observer::default());
    }
    let result = match evm.call_tx(&harness_tx(&input).unwrap()) {
        Ok(result) => Some(result),
        Err(error) if ZkGasLimitExceeded::matches(&error) => None,
        Err(error) => panic!("unexpected execution failure: {error}"),
    };
    if observe {
        let observer = evm.inspector_mut::<Observer>().unwrap();
        assert_eq!(observer.steps.first(), Some(&(0, code[0])));
        assert_eq!(observer.steps.len(), observer.ends);
        for &(pc, opcode) in &observer.steps {
            assert_eq!(opcode, code[pc], "inspector PC {pc}");
        }
    }
    (result, evm.meter().unwrap().tx_zk_gas_used())
}

fn compare(code: &[u8], gas: u64, budget: u64) -> (Option<TxResult<TaikoEvmTypes>>, u64) {
    let expected = run(code, gas, budget, true);
    let actual = run(code, gas, budget, false);
    assert_eq!(
        actual, expected,
        "code={code:02x?} gas={gas} budget={budget}"
    );
    actual
}

#[test]
fn ordinary_steps_preserve_cursor_halts_and_budget() {
    for opcode in 0..op::LOG0 {
        // Exercise both missing operands and a full DUP/SWAP window. The suffix returns
        // the cursor after the tested opcode, including any immediate bytes.
        for depth in [0, 18] {
            let mut code = vec![op::PUSH0; depth];
            code.push(opcode);
            if (op::PUSH1..=op::PUSH32).contains(&opcode) {
                code.extend(std::iter::repeat_n(0x35, usize::from(opcode - op::PUSH0)));
            }
            let next_pc = code.len();
            code.extend([
                op::PC,
                op::PUSH0,
                op::MSTORE,
                op::PUSH1,
                32,
                op::PUSH0,
                op::RETURN,
            ]);
            let (result, used) = compare(&code, 100_000, BLOCK_ZK_GAS_LIMIT);
            let result = result.unwrap();
            if result.stop == evm2::interpreter::InstrStop::Return {
                assert_eq!(U256::from_be_slice(&result.output), U256::from(next_pc));
            }
            let (exact, charged) = compare(&code, 100_000, used);
            assert_eq!(exact.as_ref(), Some(&result));
            assert_eq!(charged, used);
            if used > 0 {
                assert!(compare(&code, 100_000, used - 1).0.is_none());
            }
        }
    }
}

#[test]
fn ordinary_steps_preserve_length_recovery_and_log_boundary() {
    // Basic OOG, invalid length after two zero offsets, then an observable LOG.
    let (halted, _) = compare(
        &[op::PUSH0, op::PUSH0, op::ADD, op::STOP],
        5,
        BLOCK_ZK_GAS_LIMIT,
    );
    assert_eq!(halted.unwrap().stop, evm2::interpreter::InstrStop::OutOfGas);
    // Length 33 must be captured before the invalid destination offset is popped.
    let mut code = vec![op::PUSH1, 33, op::PUSH0, op::PUSH32];
    code.extend([0xff; 32]);
    code.extend([op::CALLDATACOPY, op::STOP]);
    let (result, _) = compare(&code, 100_000, BLOCK_ZK_GAS_LIMIT);
    assert!(result.unwrap().stop.is_out_of_gas());

    let code = [op::PUSH0, op::PUSH0, op::LOG0, op::PUSH0, op::POP, op::STOP];
    assert_eq!(
        compare(&code, 100_000, BLOCK_ZK_GAS_LIMIT)
            .0
            .unwrap()
            .logs
            .len(),
        1
    );
}

#[test]
fn precompile_dispatch_preserves_the_parent_step() {
    // STATICCALL to identity with empty input and output. Resume in the parent and
    // return the success flag. A rejected charge must abort the whole transaction.
    let code = [
        op::PUSH0,
        op::PUSH0,
        op::PUSH0,
        op::PUSH0,
        op::PUSH1,
        4,
        op::PUSH2,
        1,
        0,
        op::STATICCALL,
        op::PUSH0,
        op::MSTORE,
        op::PUSH1,
        32,
        op::PUSH0,
        op::RETURN,
    ];
    let (result, used) = compare(&code, 100_000, BLOCK_ZK_GAS_LIMIT);
    assert_eq!(U256::from_be_slice(&result.unwrap().output), U256::ONE);
    assert!(compare(&code, 100_000, used - 1).0.is_none());
}
