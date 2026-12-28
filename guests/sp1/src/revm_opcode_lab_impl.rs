use alloy_consensus::TxLegacy;
use alloy_primitives::{Address, Bytes, TxKind, U256};
use evm2::{
    bytecode::Bytecode,
    env::BlockEnvExt,
    ethereum::{ethereum_tx_registry, RecoveredTxEnvelope, TxEnvelope},
    evm::InMemoryDB,
    AccountInfo, BaseEvmTypes, Evm, Precompiles, SpecId,
};

pub fn execute_bytecode(bytecode: &[u8], gas_limit: u64) -> u64 {
    // Retain the Prague benchmark transaction, account balances and output digest.
    let caller = Address::repeat_byte(0xee);
    let target = Address::repeat_byte(0xff);
    let account = AccountInfo::default().with_balance(U256::from(10_000_000_000_000_000u64));
    let mut db = InMemoryDB::default();
    db.insert_account_info(&caller, account.clone());
    db.insert_account_info(
        &target,
        account
            .with_nonce(1)
            .with_code(Bytecode::new_legacy(Bytes::copy_from_slice(bytecode))),
    );

    let spec = SpecId::PRAGUE;
    let mut evm = Evm::<BaseEvmTypes>::new(
        spec,
        BlockEnvExt::default(),
        ethereum_tx_registry(spec),
        db,
        Precompiles::base(spec),
    );
    let tx = RecoveredTxEnvelope::new_unchecked(
        TxEnvelope::Legacy(TxLegacy {
            to: TxKind::Call(target),
            gas_limit: gas_limit.max(100_000),
            ..Default::default()
        }),
        caller,
    );
    let result = evm
        .transact(&tx)
        .expect("evm2 opcode lab execution")
        .discard();

    let mut accumulator = result
        .tx_gas_used()
        .wrapping_mul(31)
        .wrapping_add(u64::from(result.is_success()));
    if !result.is_halt() {
        let output = &result.output;
        accumulator = accumulator
            .wrapping_mul(31)
            .wrapping_add(output.len() as u64);
        for byte in output.iter().take(32) {
            accumulator = accumulator.wrapping_mul(31).wrapping_add(u64::from(*byte));
        }
    }
    accumulator
}
