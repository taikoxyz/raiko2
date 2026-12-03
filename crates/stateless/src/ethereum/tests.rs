use super::*;
use alloy_consensus::{
    Header, SignableTransaction, TrieAccount, TxEip1559, TxReceipt, TxType, proofs,
};
use alloy_eips::{
    eip4788::BEACON_ROOTS_ADDRESS,
    eip4895::{Withdrawal, Withdrawals},
    eip7685::EMPTY_REQUESTS_HASH,
};
use alloy_primitives::{
    Address, Bloom, Bytes, Signature, TxKind, U256, keccak256, map::AddressMap,
};
use alloy_signer_local::PrivateKeySigner;
use alloy_trie::root::{state_root_unhashed, storage_root_unhashed};
use raiko2_primitives::{
    ChainSpec, ExecutionWitness, WitnessHeader, WitnessStateNode, chain_spec::Eip1559Constants,
};
use reth_consensus::ConsensusError;
use reth_ethereum_primitives::{BlockBody, TransactionSigned};
use reth_revm::primitives::hardfork::SpecId;
use risc0_ethereum_trie::Trie;

const BEACON_ROOT: B256 = B256::repeat_byte(5);

fn signed_transfer(
    signer: &PrivateKeySigner,
    recipient: Address,
    signature: Option<Signature>,
) -> TransactionSigned {
    let transaction = TxEip1559 {
        chain_id: 1,
        gas_limit: 21_000,
        max_fee_per_gas: 9,
        max_priority_fee_per_gas: 2,
        to: TxKind::Call(recipient),
        value: U256::from(17),
        ..Default::default()
    };
    let signature = signature.unwrap_or_else(|| {
        // Seeded test identity. Real benchmark transactions retain their original signatures.
        let (signature, parity) = signer
            .credential()
            .sign_prehash_recoverable(transaction.signature_hash().as_slice())
            .unwrap();
        Signature::from_signature_and_parity(signature, parity.is_y_odd())
    });
    transaction.into_signed(signature).into()
}

fn fixture(signature: Option<Signature>) -> StatelessInput {
    let signer = PrivateKeySigner::from_bytes(&B256::repeat_byte(1)).unwrap();
    let sender = signer.address();
    let recipient = Address::repeat_byte(2);
    let beneficiary = Address::repeat_byte(3);
    let withdrawer = Address::repeat_byte(4);
    let body = BlockBody {
        transactions: vec![signed_transfer(&signer, recipient, signature)],
        withdrawals: Some(
            vec![Withdrawal {
                index: 4,
                validator_index: 12,
                address: withdrawer,
                amount: 3,
            }]
            .into(),
        ),
        ..Default::default()
    };

    let sender_account = TrieAccount {
        balance: U256::from(1_000_000),
        ..Default::default()
    };
    // The synthetic EIP-4788 contract stores its 32-byte calldata in slot zero.
    // PUSH0 CALLDATALOAD PUSH0 SSTORE STOP
    let beacon_code = Bytes::from_static(&[0x5f, 0x35, 0x5f, 0x55, 0x00]);
    let beacon_account = TrieAccount {
        nonce: 1,
        code_hash: keccak256(&beacon_code),
        ..Default::default()
    };
    let accounts = [
        (sender, sender_account),
        (BEACON_ROOTS_ADDRESS, beacon_account),
    ];
    let mut prestate = Trie::default();
    for (address, account) in accounts {
        prestate.insert(keccak256(address), alloy_rlp::encode(account));
    }
    let prestate_root = state_root_unhashed(accounts);
    let poststate_root =
        expected_poststate_root(sender, recipient, beneficiary, withdrawer, beacon_account);
    let receipt = Receipt {
        tx_type: TxType::Eip1559,
        success: true,
        cumulative_gas_used: 21_000,
        logs: Vec::new(),
    };
    let oldest = Header {
        number: 22_500_000,
        timestamp: 1_748_000_000,
        gas_limit: 30_000_000,
        gas_used: 15_000_000,
        base_fee_per_gas: Some(5),
        withdrawals_root: Some(alloy_trie::EMPTY_ROOT_HASH),
        blob_gas_used: Some(0),
        excess_blob_gas: Some(0),
        parent_beacon_block_root: Some(BEACON_ROOT),
        requests_hash: Some(EMPTY_REQUESTS_HASH),
        state_root: prestate_root,
        ..Default::default()
    };
    let parent = Header {
        number: oldest.number + 1,
        timestamp: oldest.timestamp + 12,
        parent_hash: oldest.hash_slow(),
        ..oldest.clone()
    };
    let header = Header {
        number: parent.number + 1,
        timestamp: parent.timestamp + 12,
        parent_hash: parent.hash_slow(),
        beneficiary,
        gas_used: 21_000,
        transactions_root: proofs::calculate_transaction_root(&body.transactions),
        receipts_root: proofs::calculate_receipt_root(&[receipt.with_bloom_ref()]),
        withdrawals_root: body.calculate_withdrawals_root(),
        state_root: poststate_root,
        ..parent.clone()
    };
    StatelessInput {
        block: Block { header, body },
        // Execution must use pinned MAINNET, even with incompatible configured fork metadata.
        chain_spec: ChainSpec::new_single(
            "mainnet".into(),
            1,
            SpecId::FRONTIER,
            Eip1559Constants::default(),
            false,
        ),
        witness: ExecutionWitness {
            state: prestate
                .rlp_nodes()
                .into_iter()
                .map(WitnessStateNode::from_bytes)
                .collect(),
            codes: vec![beacon_code],
            headers: vec![
                WitnessHeader::from_header(oldest),
                WitnessHeader::from_header(parent),
            ],
            ..Default::default()
        },
        accounts: AddressMap::default(),
    }
}

fn expected_poststate_root(
    sender: Address,
    recipient: Address,
    beneficiary: Address,
    withdrawer: Address,
    beacon_account: TrieAccount,
) -> B256 {
    // Independently derive the expected state, including burned base fee, beneficiary tip,
    // and the withdrawal amount converted from Gwei to wei.
    state_root_unhashed([
        (
            BEACON_ROOTS_ADDRESS,
            TrieAccount {
                storage_root: storage_root_unhashed([(
                    B256::ZERO,
                    U256::from_be_bytes(BEACON_ROOT.0),
                )]),
                ..beacon_account
            },
        ),
        (
            sender,
            TrieAccount {
                balance: U256::from(1_000_000 - 7 * 21_000 - 17),
                nonce: 1,
                ..Default::default()
            },
        ),
        (
            recipient,
            TrieAccount {
                balance: U256::from(17),
                ..Default::default()
            },
        ),
        (
            beneficiary,
            TrieAccount {
                balance: U256::from(2 * 21_000),
                ..Default::default()
            },
        ),
        (
            withdrawer,
            TrieAccount {
                balance: U256::from(3_000_000_000u64),
                ..Default::default()
            },
        ),
    ])
}

fn validate(input: StatelessInput) -> Result<EthereumBlockResult, StatelessValidationError> {
    let hash = input.block.header.hash_slow();
    validate_ethereum_block(input, hash)
}

#[test]
fn signed_transfer_withdrawal_and_beacon_root_replay_with_pinned_mainnet_rules() {
    let input = fixture(None);
    let hash = input.block.header.hash_slow();
    let state_root = input.block.header.state_root;
    let bytes = bincode::serialize(&input).unwrap();
    let decoded = bincode::deserialize(&bytes).unwrap();
    assert_eq!(bincode::serialize(&decoded).unwrap(), bytes);
    let result = validate_ethereum_block(decoded, hash).unwrap();
    assert_eq!(
        result,
        EthereumBlockResult {
            chain_id: 1,
            block_number: 22_500_002,
            block_hash: hash,
            state_root,
            gas_used: 21_000,
            transaction_count: 1,
        }
    );
    let result_bytes = bincode::serialize(&result).unwrap();
    assert_eq!(
        bincode::deserialize::<EthereumBlockResult>(&result_bytes).unwrap(),
        result
    );
}

#[test]
fn rejects_wrong_pinned_hash_and_invalid_signature() {
    assert!(validate_ethereum_block(fixture(None), B256::ZERO).is_err());
    let invalid = fixture(Some(Signature::new(U256::ZERO, U256::ZERO, false)));
    assert!(matches!(
        validate(invalid),
        Err(StatelessValidationError::SignerRecovery)
    ));
}

#[test]
fn rejects_tampered_body() {
    let mut missing_transaction = fixture(None);
    missing_transaction.block.body.transactions.clear();
    assert!(matches!(
        validate(missing_transaction),
        Err(StatelessValidationError::ConsensusValidationFailed(
            ConsensusError::BodyTransactionRootDiff(_),
        ))
    ));

    let mut missing_withdrawal = fixture(None);
    missing_withdrawal.block.body.withdrawals = Some(Withdrawals::default());
    assert!(matches!(
        validate(missing_withdrawal),
        Err(StatelessValidationError::ConsensusValidationFailed(
            ConsensusError::BodyWithdrawalsRootDiff(_),
        ))
    ));
}

#[test]
fn rejects_forged_parent_and_ancestor_payload() {
    let mut forged_parent = fixture(None);
    forged_parent.block.header.parent_hash = B256::ZERO;
    assert!(matches!(
        validate(forged_parent),
        Err(StatelessValidationError::InvalidAncestorChain)
    ));

    let mut forged_oldest = fixture(None);
    forged_oldest.witness.headers[0]
        .header
        .as_mut()
        .unwrap()
        .state_root = B256::ZERO;
    assert!(matches!(
        validate(forged_oldest),
        Err(StatelessValidationError::InvalidAncestorChain)
    ));

    let mut compact_parent = fixture(None);
    compact_parent
        .witness
        .headers
        .last_mut()
        .unwrap()
        .compact_in_place();
    assert!(matches!(
        validate(compact_parent),
        Err(StatelessValidationError::CompactAncestorHeaderUnsupported)
    ));
}

#[test]
fn rejects_unwitnessed_state_and_incorrect_poststate() {
    let mut missing_state = fixture(None);
    missing_state.witness.state.clear();
    assert!(validate(missing_state).is_err());

    let mut bad_root = fixture(None);
    bad_root.block.header.state_root = B256::ZERO;
    assert!(matches!(
        validate(bad_root),
        Err(StatelessValidationError::PostStateRootMismatch { .. })
    ));
}

#[test]
fn validates_execution_commitments() {
    let mut wrong_gas = fixture(None);
    wrong_gas.block.header.gas_used += 1;
    assert!(matches!(
        validate(wrong_gas),
        Err(StatelessValidationError::ConsensusValidationFailed(
            ConsensusError::BlockGasUsed { .. },
        ))
    ));

    let mut wrong_receipts = fixture(None);
    wrong_receipts.block.header.receipts_root = B256::ZERO;
    assert!(matches!(
        validate(wrong_receipts),
        Err(StatelessValidationError::ConsensusValidationFailed(
            ConsensusError::BodyReceiptRootDiff(_),
        ))
    ));

    let mut wrong_bloom = fixture(None);
    wrong_bloom.block.header.logs_bloom = Bloom::repeat_byte(0xff);
    assert!(matches!(
        validate(wrong_bloom),
        Err(StatelessValidationError::ConsensusValidationFailed(
            ConsensusError::BodyBloomLogDiff(_),
        ))
    ));

    let mut wrong_requests = fixture(None);
    wrong_requests.block.header.requests_hash = Some(B256::ZERO);
    assert!(matches!(
        validate(wrong_requests),
        Err(StatelessValidationError::ConsensusValidationFailed(
            ConsensusError::BodyRequestsHashDiff(_),
        ))
    ));
}

#[test]
fn rejects_unsupported_input_metadata_and_forks() {
    let mut wrong_chain = fixture(None);
    wrong_chain.chain_spec.chain_id = 2;
    assert!(validate(wrong_chain).is_err());

    let mut rpc = fixture(None);
    rpc.chain_spec.rpc = "https://example.invalid".into();
    assert!(validate(rpc).is_err());

    let mut untrusted_account = fixture(None);
    untrusted_account
        .accounts
        .insert(Address::ZERO, TrieAccount::default());
    assert!(validate(untrusted_account).is_err());

    let mut shared_state_pool = fixture(None);
    shared_state_pool.witness.state_indices = vec![0];
    assert!(validate(shared_state_pool).is_err());

    let mut pre_cancun = fixture(None);
    pre_cancun.block.header.timestamp = 1_700_000_000;
    assert!(validate(pre_cancun).is_err());

    let mut bal = fixture(None);
    bal.block.header.block_access_list_hash = Some(B256::ZERO);
    assert!(validate(bal).is_err());

    let mut slot = fixture(None);
    slot.block.header.slot_number = Some(0);
    assert!(validate(slot).is_err());
}

struct InjectedExecutor {
    modify_output: fn(&mut BlockExecutionOutput<Receipt>),
}

impl EthereumBlockExecutor for InjectedExecutor {
    fn execute<DB: Database + Debug>(
        &mut self,
        config: &EthEvmConfig,
        block: &RecoveredBlock<Block>,
        db: DB,
    ) -> Result<BlockExecutionOutput<Receipt>, BlockExecutionError> {
        let mut output = config.executor(db).execute(block)?;
        (self.modify_output)(&mut output);
        Ok(output)
    }
}

#[test]
fn injected_executor_shares_plain_replay_validation() {
    let input = fixture(None);
    let hash = input.block.header.hash_slow();
    let expected = validate(input.clone()).unwrap();
    let mut observer = InjectedExecutor {
        modify_output: |_| {},
    };
    assert_eq!(
        validate_ethereum_block_with_executor(input.clone(), hash, &mut observer).unwrap(),
        expected,
    );

    let mut corrupted = InjectedExecutor {
        modify_output: |output| output.state.state.clear(),
    };
    assert!(matches!(
        validate_ethereum_block_with_executor(input, hash, &mut corrupted),
        Err(StatelessValidationError::PostStateRootMismatch { .. })
    ));
}

#[test]
fn rejects_storage_wipe_of_recreated_prestate_account() {
    use reth_revm::db::states::AccountStatus;

    let input = fixture(None);
    let hash = input.block.header.hash_slow();
    let mut wipe = InjectedExecutor {
        modify_output: |output| {
            let account = output
                .state
                .state
                .values_mut()
                .find(|account| account.original_info.is_some())
                .expect("existing witnessed account");
            account.status = AccountStatus::DestroyedChanged;
        },
    };
    assert!(matches!(
        validate_ethereum_block_with_executor(input, hash, &mut wipe),
        Err(StatelessValidationError::Custom(
            "Ethereum replay does not support wiping storage of a surviving account"
        ))
    ));
}

#[test]
#[ignore = "exports the synthetic benchmark control to ETHEREUM_CONTROL_OUTPUT"]
fn export_ethereum_control_fixture() -> Result<(), Box<dyn std::error::Error>> {
    use std::{fs::File, io::Write};

    let destination =
        std::env::var_os("ETHEREUM_CONTROL_OUTPUT").ok_or("set ETHEREUM_CONTROL_OUTPUT")?;
    let input = fixture(None);
    validate(input.clone())?;

    let bytes = bincode::serialize(&input)?;
    File::create_new(destination)?.write_all(&bytes)?;
    Ok(())
}
