//! Offline end-to-end composition fixtures. Blocks use genuine EVM execution and MPT roots;
//! Comet/DA/L1-history context is synthetic and does not authenticate a real committee or QC.
use super::*;
use crate::etna::{
    verify_blob_range_statement_execution, EtnaExecutionWitnesses, Raiko2EtnaExecutionWitness,
};
use alethia_reth_block::{
    config::{TaikoEvmConfig, TaikoNextBlockEnvAttributes},
    derived_block::{assemble_filtered_block, DerivedBlockExecutionOutcome},
    executor::TaikoBlockExecutor,
};
use alethia_reth_chainspec::{spec::TaikoDevnetConfigExt, TAIKO_DEVNET};
use alethia_reth_consensus::eip4396::{calculate_next_block_eip4396_base_fee, MIN_BASE_FEE};
use alethia_reth_primitives::addresses::etna_staking_address;
use alloy_consensus::{SignableTransaction, TrieAccount, TxEip1559};
use alloy_eips_execution::{
    eip2718::Encodable2718,
    eip2935::{HISTORY_STORAGE_ADDRESS, HISTORY_STORAGE_CODE},
    eip4788::{BEACON_ROOTS_ADDRESS, BEACON_ROOTS_CODE},
    eip7928::bal::Bal,
};
use alloy_primitives::{keccak256, Bytes, TxKind};
use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use raiko2_primitives::{ExecutionWitness, WitnessHeader, WitnessStateNode};
use reth_ethereum_primitives::{Block, BlockBody};
use reth_evm::ConfigureEvm;
use reth_primitives_traits::{RecoveredBlock, SealedHeader, SignerRecoverable};
use reth_revm::{
    db::{states::bundle_state::BundleRetention, InMemoryDB},
    state::{AccountInfo, Bytecode},
    State,
};
use reth_trie_common::{HashedPostState, KeccakKeyHasher};
use risc0_ethereum_trie::Trie;
use std::{collections::BTreeMap, sync::Arc};

const TARGET: Address = Address::with_last_byte(0x22);
const STAKING: Address = alloy_primitives::address!("1670010000000000000000000000000000010003");

fn staking() -> Address {
    etna_staking_address(L2_CHAIN_ID.get()).unwrap()
}

fn config() -> TaikoEvmConfig {
    let mut spec = TAIKO_DEVNET.clone_with_devnet_etna_timestamp(100).unwrap();
    spec.inner.chain = L2_CHAIN_ID.get().into();
    TaikoEvmConfig::new(Arc::new(spec))
}

fn transaction(nonce: u64) -> TransactionSigned {
    signed_call(nonce, 40_000, TARGET, U256::ZERO)
}

fn signed_call(nonce: u64, gas_limit: u64, to: Address, value: U256) -> TransactionSigned {
    let tx = TxEip1559 {
        chain_id: L2_CHAIN_ID.get(),
        nonce,
        gas_limit,
        max_fee_per_gas: 25_000_000,
        max_priority_fee_per_gas: 0,
        to: TxKind::Call(to),
        value,
        access_list: Default::default(),
        input: Bytes::new(),
    };
    let signer = PrivateKeySigner::from_bytes(&B256::repeat_byte(0x11)).unwrap();
    let signature = signer.sign_hash_sync(&tx.signature_hash()).unwrap();
    tx.into_signed(signature).into()
}

struct ExecutingRange {
    authenticated: AuthenticatedRangeFixture,
    witnesses: Vec<Raiko2EtnaExecutionWitness>,
    headers: Vec<Header>,
}

impl ExecutingRange {
    fn new(count: usize, with_transactions: bool) -> Self {
        let mut range = RangeFixture::new(count);
        for (index, block) in range.blocks.iter_mut().enumerate() {
            block.transactions.clear();
            if with_transactions {
                block.transactions.extend(
                    (0..3).map(|offset| transaction(u64::try_from(index).unwrap() * 3 + offset)),
                );
            }
        }
        Self::from_range(range, None, &[], vec![])
    }

    fn from_range(
        mut range: RangeFixture,
        staking_code: Option<Bytes>,
        staking_storage: &[(U256, U256)],
        mut headers: Vec<Header>,
    ) -> Self {
        let config = config();
        let count = range.blocks.len();
        let explicit_environment = range
            .blocks
            .first()
            .filter(|block| block.execution.gas_limit != 0)
            .map(|block| (block.execution.timestamp, block.execution.gas_limit));
        let first_timestamp = explicit_environment.map_or(100, |profile| profile.0);
        let block_gas_limit = explicit_environment.map_or(30_000_000, |profile| profile.1);
        let mut db = InMemoryDB::default();
        let mut state_trie = Trie::default();
        let mut storage_tries = BTreeMap::<Address, Trie>::new();
        let codes = vec![
            // Ordinary first transaction reverts and is nevertheless a valid listed transaction.
            Bytes::from_static(&[0x60, 0, 0x60, 0, 0xfd]),
            HISTORY_STORAGE_CODE.clone(),
            BEACON_ROOTS_CODE.clone(),
            staking_code.unwrap_or_else(|| {
                Bytes::from_static(&[
                    0x60, 4, 0x35, 0x60, 0, 0x55, 0x60, 36, 0x35, 0x60, 1, 0x55, 0,
                ])
            }),
        ];
        for (address, code) in [
            TARGET,
            HISTORY_STORAGE_ADDRESS,
            BEACON_ROOTS_ADDRESS,
            staking(),
        ]
        .into_iter()
        .zip(&codes)
        {
            let info = AccountInfo {
                nonce: 1,
                balance: U256::ZERO,
                code_hash: keccak256(code),
                code: Some(Bytecode::new_raw(code.clone())),
                ..Default::default()
            };
            let storage_root = if address == staking() && !staking_storage.is_empty() {
                let storage = storage_tries.entry(address).or_default();
                for &(slot, value) in staking_storage {
                    if !value.is_zero() {
                        storage.insert(keccak256(B256::from(slot)), alloy_rlp::encode(value));
                    }
                    db.insert_account_storage(address, slot, value).unwrap();
                }
                storage.hash_slow()
            } else {
                alloy_trie::EMPTY_ROOT_HASH
            };
            state_trie.insert(
                keccak256(address),
                alloy_rlp::encode(TrieAccount {
                    nonce: info.nonce,
                    balance: info.balance,
                    storage_root,
                    code_hash: info.code_hash,
                }),
            );
            db.insert_account_info(address, info);
        }
        let signer = transaction(0).recover_signer().unwrap();
        let info = AccountInfo {
            balance: U256::from(1_000_000_000_000_000_000u64),
            ..Default::default()
        };
        db.insert_account_info(signer, info.clone());
        state_trie.insert(
            keccak256(signer),
            alloy_rlp::encode(TrieAccount {
                nonce: 0,
                balance: info.balance,
                storage_root: alloy_trie::EMPTY_ROOT_HASH,
                code_hash: info.code_hash,
            }),
        );
        for header in &headers {
            db.cache
                .block_hashes
                .insert(U256::from(header.number), header.hash_slow());
        }
        range.parent = Header {
            number: headers.len().try_into().unwrap(),
            parent_hash: headers.last().map_or(B256::ZERO, Header::hash_slow),
            timestamp: first_timestamp.checked_sub(1).unwrap(),
            gas_limit: block_gas_limit,
            base_fee_per_gas: Some(25_000_000),
            state_root: state_trie.hash_slow(),
            ..Default::default()
        };
        headers.push(range.parent.clone());
        let mut witnesses = Vec::new();
        for (index, fixture) in range.blocks.iter_mut().enumerate() {
            let parent = headers.last().unwrap().clone();
            let mut nodes = state_trie.rlp_nodes();
            for storage in storage_tries.values() {
                nodes.extend(storage.rlp_nodes());
            }
            witnesses.push(ExecutionWitness {
                state: nodes
                    .into_iter()
                    .map(WitnessStateNode::from_bytes)
                    .collect(),
                codes: codes.clone(),
                ..Default::default()
            });
            let parent_block_time = if parent.number == 0 {
                1
            } else {
                parent.timestamp - headers[headers.len() - 2].timestamp
            };
            let base_fee = if parent.number == 0 {
                25_000_000
            } else {
                calculate_next_block_eip4396_base_fee(
                    &parent,
                    parent_block_time,
                    4,
                    parent.base_fee_per_gas.unwrap(),
                    MIN_BASE_FEE,
                )
            };
            let prev_randao = if explicit_environment.is_some() {
                let mut words = [0u8; 64];
                words[..32].copy_from_slice(&parent.difficulty.to_be_bytes::<32>());
                words[32..].copy_from_slice(
                    &U256::from(parent.number.checked_add(1).unwrap()).to_be_bytes::<32>(),
                );
                keccak256(words)
            } else {
                B256::ZERO
            };
            let attrs = TaikoNextBlockEnvAttributes {
                timestamp: explicit_environment
                    .map_or(100 + u64::try_from(index).unwrap() * 4, |_| {
                        fixture.execution.timestamp
                    }),
                suggested_fee_recipient: Address::with_last_byte(0x44),
                prev_randao,
                gas_limit: explicit_environment.map_or(30_000_000, |_| fixture.execution.gas_limit),
                extra_data: fixture.execution.extra_data.clone(),
                base_fee_per_gas: base_fee,
                parent_beacon_block_root: fixture.execution.parent_beacon_block_root,
            };
            let transactions = &fixture.transactions;
            let recovered = transactions
                .iter()
                .cloned()
                .map(|tx| tx.try_into_recovered().unwrap())
                .collect::<Vec<_>>();
            let sealed = SealedHeader::seal_slow(parent);
            db.cache
                .block_hashes
                .insert(U256::from(sealed.number), sealed.hash());
            let mut state = State::builder()
                .with_database(&mut db)
                .with_bundle_update()
                .with_bal_builder()
                .build();
            let env = config.next_evm_env(&sealed, &attrs).unwrap();
            let ctx = config
                .context_for_next_block(&sealed, attrs.clone())
                .unwrap();
            let finalized = ctx.finalized_block_zk_gas.clone();
            let evm = config.evm_with_env(&mut state, env);
            // Use the upstream builder's transaction indices and require the exact input list.
            let committed = TaikoBlockExecutor::new(
                evm,
                ctx,
                config.executor_factory.spec().clone(),
                config.executor_factory.receipt_builder(),
            )
            .execute_block_with_committed_transactions(
                recovered.iter().map(|tx| tx.as_recovered_ref()),
            )
            .unwrap();
            assert_eq!(committed.committed_transactions, recovered);
            let output = committed.execution_result;
            assert_eq!(output.receipts.len(), transactions.len());
            if let Some(receipt) = output.receipts.first() {
                // TARGET always reverts. The ordinary account transfers succeed.
                let recipient = alloy_consensus::Transaction::to(&transactions[0]);
                assert_eq!(
                    alloy_consensus::TxReceipt::status(receipt),
                    recipient != Some(TARGET)
                );
            }
            state.merge_transitions(BundleRetention::Reverts);
            let bundle = state.take_bundle();
            let bal = Bal::from(state.take_built_alloy_bal().unwrap());
            bal.validate_gas_limit(attrs.gas_limit).unwrap();
            drop(state);
            // Independently apply real EVM state changes to complete test tries. Production
            // verification still uses the existing sparse witnessed trie and its own mutation.
            for (address, account) in bundle.state() {
                let Some(info) = &account.info else {
                    state_trie.remove(keccak256(address));
                    continue;
                };
                assert!(!account.was_destroyed(), "fixture has no destruction");
                let storage = storage_tries.entry(*address).or_default();
                for (slot, value) in &account.storage {
                    let key = keccak256(B256::from(*slot));
                    if value.present_value.is_zero() {
                        storage.remove(key);
                    } else {
                        storage.insert(key, alloy_rlp::encode(value.present_value));
                    }
                    db.insert_account_storage(*address, *slot, value.present_value)
                        .unwrap();
                }
                db.insert_account_info(*address, info.clone());
                state_trie.insert(
                    keccak256(address),
                    alloy_rlp::encode(TrieAccount {
                        nonce: info.nonce,
                        balance: info.balance,
                        code_hash: info.code_hash,
                        storage_root: storage.hash_slow(),
                    }),
                );
            }
            let template = RecoveredBlock::new_unhashed(
                Block {
                    header: Header {
                        number: sealed.number + 1,
                        timestamp: attrs.timestamp,
                        beneficiary: attrs.suggested_fee_recipient,
                        gas_limit: attrs.gas_limit,
                        mix_hash: attrs.prev_randao,
                        extra_data: attrs.extra_data,
                        base_fee_per_gas: Some(attrs.base_fee_per_gas),
                        parent_beacon_block_root: attrs.parent_beacon_block_root,
                        ..Default::default()
                    },
                    body: BlockBody::default(),
                },
                vec![],
            );
            let block = assemble_filtered_block(
                &config,
                &sealed,
                &template,
                DerivedBlockExecutionOutcome {
                    committed_transactions: committed.committed_transactions,
                    execution_result: output,
                    hashed_state: HashedPostState::from_bundle_state::<KeccakKeyHasher>(
                        bundle.state(),
                    ),
                    block_access_list_hash: Some(bal.compute_hash()),
                    finalized_block_zk_gas: finalized.load(std::sync::atomic::Ordering::Relaxed),
                },
                state_trie.hash_slow(),
            )
            .unwrap();
            assert_eq!(block.header().mix_hash, attrs.prev_randao);
            assert_eq!(block.header().slot_number, Some(sealed.number + 1));
            fixture.execution = block.header().clone();
            let encoded: Vec<_> = fixture
                .transactions
                .iter()
                .map(|tx| {
                    alloy_rlp::encode(
                        alloy_eips_execution::eip2718::Encodable2718::encoded_2718(tx).as_slice(),
                    )
                })
                .collect();
            let encoded_refs: Vec<_> = encoded.iter().map(Vec::as_slice).collect();
            fixture.item = list(&[&alloy_rlp::encode(&fixture.execution), &list(&encoded_refs)]);
            fixture.comet.header.height = fixture.execution.number.try_into().unwrap();
            headers.push(fixture.execution.clone());
        }
        range.context.origin_height = range.parent.number;
        range.context.parent_height = range.parent.number;
        range.context.last_height = range.parent.number + u64::try_from(count).unwrap();
        range.context.parent_el_hash = range.parent.hash_slow();
        range.context.last_el_hash = range.blocks.last().unwrap().execution.hash_slow();
        range.reseal();
        let (source, hashes) = prove_blobs(pack(&v6_payload(
            &range.decoded_payload(),
            Compression::default(),
        )));
        Self {
            authenticated: AuthenticatedRangeFixture {
                range,
                source,
                hashes,
            },
            witnesses: witnesses
                .into_iter()
                .map(|witness| Raiko2EtnaExecutionWitness {
                    witness,
                    code_indices: Vec::new(),
                })
                .collect(),
            headers,
        }
    }

    fn resources(&self, start: usize) -> EtnaExecutionWitnesses<'_> {
        let parent = usize::try_from(self.authenticated.range.parent.number).unwrap() + start;
        EtnaExecutionWitnesses {
            blocks: &self.witnesses[start..],
            ancestor_headers: &self.headers[parent.saturating_sub(255)..parent],
            shared_state_nodes: &[],
            shared_codes: crate::etna::EtnaCodeFrames::Raw(&[]),
        }
    }

    fn rebind(&mut self) {
        let range = &mut self.authenticated.range;
        for block in &mut range.blocks {
            let encoded: Vec<_> = block
                .transactions
                .iter()
                .map(|tx| {
                    alloy_rlp::encode(
                        alloy_eips_execution::eip2718::Encodable2718::encoded_2718(tx).as_slice(),
                    )
                })
                .collect();
            let encoded_refs: Vec<_> = encoded.iter().map(Vec::as_slice).collect();
            block.item = list(&[&alloy_rlp::encode(&block.execution), &list(&encoded_refs)]);
        }
        self.rebind_items();
    }

    fn rebind_items(&mut self) {
        let range = &mut self.authenticated.range;
        rebuild_execution_items(range);
        let (source, hashes) = prove_blobs(pack(&v6_payload(
            &range.decoded_payload(),
            Compression::default(),
        )));
        self.authenticated.source = source;
        self.authenticated.hashes = hashes;
    }

    fn verify(&self) -> anyhow::Result<B256> {
        self.verify_with(&config(), self.resources(0))
    }

    fn verify_with(
        &self,
        execution_config: &TaikoEvmConfig,
        resources: EtnaExecutionWitnesses<'_>,
    ) -> anyhow::Result<B256> {
        let fixture = &self.authenticated;
        let range = &fixture.range;
        let leaves = range.cut_leaves();
        let statement = range.statement(&fixture.hashes, &leaves);
        verify_blob_range_statement_execution(
            &fixture.source,
            &range.inputs(),
            &range.context,
            &statement,
            &range.parent,
            range.l1_proof(&range.openings(&range.l1_headers)),
            resources,
            execution_config,
        )
    }
}

#[test]
fn native_etna_executes_authenticated_empty_and_full_two_block_ranges() {
    for count in [1, 2] {
        for with_transactions in [false, true] {
            let fixture = ExecutingRange::new(count, with_transactions);
            let range = &fixture.authenticated.range;
            let leaves = range.cut_leaves();
            let statement = range.statement(&fixture.authenticated.hashes, &leaves);
            assert_eq!(fixture.verify().unwrap(), statement.try_digest().unwrap());
        }
    }
}

fn range_after_history(
    heights: impl IntoIterator<Item = u64>,
    code: Option<Bytes>,
) -> ExecutingRange {
    let mut parent_hash = B256::ZERO;
    let headers = heights
        .into_iter()
        .map(|number| {
            let header = Header {
                number,
                parent_hash,
                timestamp: number * 4,
                ..Header::default()
            };
            parent_hash = header.hash_slow();
            header
        })
        .collect();
    let mut range = RangeFixture::new(2);
    for (index, block) in range.blocks.iter_mut().enumerate() {
        block.transactions.clear();
        block.execution.timestamp = 2000 + u64::try_from(index).unwrap() * 4;
        block.execution.gas_limit = 30_000_000;
    }
    ExecutingRange::from_range(range, code, &[], headers)
}

#[test]
fn native_etna_rolls_the_full_blockhash_window_after_each_verified_block() {
    let store_oldest_and_latest_blockhashes = Bytes::from_static(&[
        0x61, 1, 0, 0x43, 0x03, 0x40, 0x60, 0, 0x55, 0x60, 1, 0x43, 0x03, 0x40, 0x60, 1, 0x55, 0,
    ]);
    let fixture = range_after_history(0..256, Some(store_oldest_and_latest_blockhashes));
    let input = fixture.input();
    let first_state = raiko2_stateless::read_storage_batch_with_witness_resources(
        input.blocks[0].execution_header.state_root,
        &[(STAKING, U256::ZERO), (STAKING, U256::ONE)],
        &fixture.witnesses[1].witness,
        &[],
    )
    .unwrap();
    assert_eq!(B256::from(first_state[0]), fixture.headers[1].hash_slow());
    assert_eq!(
        B256::from(first_state[1]),
        input.parent_execution_header.hash_slow()
    );
    assert_eq!(
        fixture.verify_input(&input).unwrap(),
        input.statement.as_statement().try_digest().unwrap()
    );
}

#[test]
fn native_etna_requires_exact_history_even_without_blockhash() {
    for parent_height in [0, 3, 255, 256] {
        let fixture = range_after_history(0..parent_height, None);
        fixture.verify().unwrap();
        let resources = fixture.resources(0);
        let extra = &fixture.headers[..=resources.ancestor_headers.len()];
        for ancestor_headers in std::iter::once(extra).chain(resources.ancestor_headers.get(1..)) {
            let error = fixture
                .verify_with(
                    &config(),
                    EtnaExecutionWitnesses {
                        ancestor_headers,
                        ..resources
                    },
                )
                .unwrap_err();
            assert!(
                error.to_string().contains("ancestor headers before"),
                "{error:#}"
            );
        }
    }
}

#[test]
fn native_etna_rejects_broken_links_and_height_gaps_in_shared_history() {
    let mut fixture = range_after_history(0..3, None);
    fixture.verify().unwrap();
    for index in [0, 2] {
        let original = fixture.headers[index].state_root;
        fixture.headers[index].state_root = B256::repeat_byte(0xeb);
        assert!(fixture.verify().is_err());
        fixture.headers[index].state_root = original;
    }
    fixture.headers.swap(0, 1);
    assert!(fixture.verify().is_err());

    let gap = range_after_history([0, 0, 2], None);
    let error = gap.verify().unwrap_err();
    assert!(error.to_string().contains("contiguous"), "{error:#}");
}

#[test]
fn native_etna_rejects_per_block_history_even_if_the_headers_are_correct() {
    let mut fixture = ExecutingRange::new(2, false);
    for index in [0, 1] {
        let header = WitnessHeader::from_header(fixture.headers[index].clone());
        fixture.witnesses[index].witness.headers.push(header);
        let error = fixture.verify().unwrap_err();
        assert!(
            error.to_string().contains("shared ancestor history"),
            "{error:#}"
        );
        fixture.witnesses[index].witness.headers.clear();
    }
}

#[test]
fn native_etna_uses_shared_state_nodes_with_the_verified_interior_parent() {
    let mut fixture = ExecutingRange::new(2, true);
    let expected = fixture.verify().unwrap();
    let witness = &mut fixture.witnesses[1].witness;
    let shared = std::mem::take(&mut witness.state);
    witness.state_indices = (0..u32::try_from(shared.len()).unwrap()).collect();
    let resources = EtnaExecutionWitnesses {
        shared_state_nodes: &shared,
        ..fixture.resources(0)
    };
    assert_eq!(fixture.verify_with(&config(), resources).unwrap(), expected);
    assert!(fixture.verify().is_err());
}

#[test]
fn native_etna_rejects_missing_witnesses_and_bad_pre_state() {
    let mut fixture = ExecutingRange::new(2, false);
    fixture.witnesses.pop();
    assert!(fixture
        .verify()
        .unwrap_err()
        .to_string()
        .contains("witness count"));
    let mut fixture = ExecutingRange::new(1, true);
    fixture.witnesses[0].witness.state.clear();
    assert!(fixture.verify().is_err());
}

#[test]
fn native_etna_derives_transaction_identity_from_committed_bytes() {
    use alloy_consensus::Signed;
    let mut fixture = ExecutingRange::new(1, true);
    let tx = fixture.authenticated.range.blocks[0].transactions[0].clone();
    let hash = B256::repeat_byte(0xab);
    let TransactionSigned::Eip1559(signed) = tx else {
        panic!("expected EIP1559 fixture");
    };
    fixture.authenticated.range.blocks[0].transactions[0] = TransactionSigned::Eip1559(
        Signed::new_unchecked(signed.tx().clone(), *signed.signature(), hash),
    );
    assert!(
        fixture.verify().is_ok(),
        "typed transaction cached hash must not determine execution identity"
    );
}

#[test]
fn native_etna_rejects_committed_invalid_interior_transaction_without_filtering() {
    let mut fixture = ExecutingRange::new(1, true);
    let block = &mut fixture.authenticated.range.blocks[0];
    block.transactions[1] = transaction(99);
    block.execution.transactions_root = calculate_transaction_root(&block.transactions);
    fixture.rebind();
    let error = fixture.verify().unwrap_err();
    assert!(
        format!("{error:#}").to_lowercase().contains("nonce"),
        "{error:?}"
    );
}

#[test]
fn native_etna_rejects_da_bound_wrong_post_state_and_body_commitments() {
    for mutation in ["state", "transactions", "receipts", "withdrawals"] {
        let mut fixture = ExecutingRange::new(1, true);
        let header = &mut fixture.authenticated.range.blocks[0].execution;
        match mutation {
            "state" => header.state_root = B256::repeat_byte(0xcc),
            "transactions" => header.transactions_root = B256::repeat_byte(0xcc),
            "receipts" => header.receipts_root = B256::repeat_byte(0xcc),
            "withdrawals" => header.withdrawals_root = Some(B256::repeat_byte(0xcc)),
            _ => unreachable!(),
        }
        fixture.rebind();
        // Coherently rebind header, envelope, DA, statement and Comet identity. Projection
        // succeeds; only complete execution/body checking may prevent the digest.
        let range = &fixture.authenticated.range;
        let leaves = range.cut_leaves();
        let statement = range.statement(&fixture.authenticated.hashes, &leaves);
        fixture.authenticated.verify_statement(&statement).unwrap();
        assert!(fixture.verify().is_err(), "{mutation}");
    }
}

#[test]
fn native_etna_uses_only_the_trusted_fork_schedule() {
    let fixture = ExecutingRange::new(1, false);
    let legacy = TaikoEvmConfig::new(TAIKO_DEVNET.clone());
    assert!(fixture
        .verify_with(&legacy, fixture.resources(0))
        .unwrap_err()
        .to_string()
        .contains("Etna is not active"));
}

#[test]
fn native_etna_recovers_signers_from_original_transaction_signatures() {
    use alloy_consensus::Signed;
    let mut fixture = ExecutingRange::new(1, true);
    let tx = fixture.authenticated.range.blocks[0].transactions[0].clone();
    let TransactionSigned::Eip1559(signed) = tx else {
        panic!("expected EIP1559 fixture");
    };
    fixture.authenticated.range.blocks[0].transactions[0] =
        TransactionSigned::Eip1559(Signed::new_unhashed(
            signed.tx().clone(),
            alloy_primitives::Signature::new(U256::ZERO, U256::ZERO, false),
        ));
    let block = &mut fixture.authenticated.range.blocks[0];
    block.execution.transactions_root = calculate_transaction_root(&block.transactions);
    fixture.rebind();
    let error = fixture.verify().unwrap_err();
    assert!(
        format!("{error:#}").to_lowercase().contains("signer"),
        "{error:?}"
    );
}

impl ExecutingRange {
    fn input(&self) -> raiko2_protocol_etna::input::RangeInput {
        use raiko2_protocol_etna::input::{
            AnchoredL1Blocks, LandStatementInput, RangeBlockInput, RangeInput,
        };
        let range = &self.authenticated.range;
        let cuts = range.cut_leaves();
        let statement = range.statement(&self.authenticated.hashes, &cuts);
        RangeInput {
            blocks: range
                .blocks
                .iter()
                .map(|block| RangeBlockInput {
                    comet_header: block.comet.header.clone(),
                    comet_transactions: block.comet.data.clone(),
                    execution_header: block.execution.clone(),
                    execution_transactions: block
                        .transactions
                        .iter()
                        .map(Encodable2718::encoded_2718)
                        .collect(),
                })
                .collect(),
            statement: LandStatementInput::from(&statement),
            parent_execution_header: range.parent.clone(),
            l1_history: AnchoredL1Blocks::from(range.l1_proof(&range.openings(&range.l1_headers))),
        }
    }

    fn verify_input(
        &self,
        input: &raiko2_protocol_etna::input::RangeInput,
    ) -> anyhow::Result<B256> {
        crate::etna::verify_range_input_execution(
            input,
            &self.authenticated.source,
            &self.authenticated.range.context,
            self.resources(0),
            L1HistoryLimits {
                max_headers: 131_072,
                max_proof_nodes: 128,
            },
            &config(),
        )
    }
}

#[test]
fn native_etna_owned_input_roundtrip_replays_original_range() {
    for (count, transactions) in [(1, false), (1, true), (2, true)] {
        let fixture = ExecutingRange::new(count, transactions);
        let input = fixture.input();
        let encoded = serde_json::to_vec(&input).unwrap();
        let decoded = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            fixture.verify_input(&decoded).unwrap(),
            fixture.verify().unwrap()
        );
        assert_eq!(serde_json::to_vec(&decoded).unwrap(), encoded);
    }
}

#[test]
fn matching_malformed_transaction_is_rejected_during_strict_replay() {
    // Give the witness, envelope and blob the same malformed transaction. Byte
    // equality alone must never let it through or silently drop it.
    let mut fixture = ExecutingRange::new(2, true);
    let mut encoded = fixture.input().blocks[1].execution_transactions.clone();
    encoded[1].push(0);
    let items: Vec<_> = encoded
        .iter()
        .map(|tx| alloy_rlp::encode(tx.as_slice()))
        .collect();
    let refs: Vec<_> = items.iter().map(Vec::as_slice).collect();
    let block = &mut fixture.authenticated.range.blocks[1];
    block.item = list(&[&alloy_rlp::encode(&block.execution), &list(&refs)]);
    fixture.rebind_items();

    let mut input = fixture.input();
    input.blocks[1].execution_transactions = encoded;
    let err = fixture.verify_input(&input).unwrap_err();
    assert!(
        format!("{err:#}").contains("invalid committed Etna transaction 1"),
        "{err:?}"
    );
}

#[test]
fn native_etna_owned_input_rejects_changed_original_and_interior_transactions() {
    let fixture = ExecutingRange::new(2, true);
    for block in 0..2 {
        let mut encoded = serde_json::to_value(fixture.input()).unwrap();
        encoded["blocks"][block]["execution_transactions"][0] =
            serde_json::to_value(transaction(99).encoded_2718()).unwrap();
        let decoded = serde_json::from_value(encoded).unwrap();
        assert!(fixture.verify_input(&decoded).is_err(), "block {block}");
    }
    for malformed in [vec![], vec![0x02], {
        let mut raw = transaction(0).encoded_2718();
        raw.push(0);
        raw
    }] {
        let mut input = fixture.input();
        input.blocks[0].execution_transactions[0] = malformed;
        let decoded = serde_json::from_slice(&serde_json::to_vec(&input).unwrap()).unwrap();
        assert!(fixture.verify_input(&decoded).is_err());
    }
}

#[test]
fn native_etna_owned_input_rejects_raw_header_and_statement_reference_mutations() {
    let fixture = ExecutingRange::new(2, true);
    for mutation in [
        "reference",
        "anchor",
        "q_number",
        "q_hash",
        "comet_bytes",
        "execution_header",
        "parent_execution_header",
    ] {
        let mut input = fixture.input();
        match mutation {
            "reference" => input.l1_history.reference_header[0] ^= 1,
            "anchor" => input.l1_history.anchors[0].raw_header[0] ^= 1,
            "q_number" => input.statement.input.l1_reference_block_number += U256::ONE,
            "q_hash" => input.statement.l1_reference_block_hash = B256::ZERO,
            "comet_bytes" => input.blocks[0].comet_transactions[0][0] ^= 1,
            "execution_header" => input.blocks[0].execution_header.state_root = B256::ZERO,
            "parent_execution_header" => input.parent_execution_header.state_root = B256::ZERO,
            _ => unreachable!(),
        }
        let decoded = serde_json::from_slice(&serde_json::to_vec(&input).unwrap()).unwrap();
        assert!(fixture.verify_input(&decoded).is_err(), "{mutation}");
    }
}

#[test]
fn native_etna_owned_input_rejects_missing_extra_blocks_and_witnesses() {
    let mut fixture = ExecutingRange::new(2, true);
    for extra in [false, true] {
        let mut input = fixture.input();
        if extra {
            input.blocks.push(input.blocks[0].clone());
        } else {
            input.blocks.pop();
        }
        let decoded = serde_json::from_slice(&serde_json::to_vec(&input).unwrap()).unwrap();
        assert!(fixture.verify_input(&decoded).is_err());
    }
    let decoded = serde_json::from_slice(&serde_json::to_vec(&fixture.input()).unwrap()).unwrap();
    fixture.witnesses.push(fixture.witnesses[0].clone());
    assert!(fixture.verify_input(&decoded).is_err());
    fixture.witnesses.truncate(1);
    assert!(fixture.verify_input(&decoded).is_err());
}

#[test]
fn native_etna_owned_input_cannot_supply_authority_or_limits() {
    let fixture = ExecutingRange::new(1, false);
    for field in ["context", "limits", "config", "host_verified"] {
        let mut encoded = serde_json::to_value(fixture.input()).unwrap();
        encoded[field] = serde_json::json!({"max_headers": usize::MAX});
        assert!(
            serde_json::from_value::<raiko2_protocol_etna::input::RangeInput>(encoded).is_err(),
            "{field}"
        );
    }
    let mut encoded = serde_json::to_value(fixture.input()).unwrap();
    encoded["l1_history"]["limits"] = serde_json::json!({"max_headers": usize::MAX});
    assert!(serde_json::from_value::<raiko2_protocol_etna::input::RangeInput>(encoded).is_err());
}

#[test]
fn native_etna_owned_input_preflights_counts_and_transaction_byte_budget() {
    let fixture = ExecutingRange::new(2, true);
    let input = fixture.input();
    let mut context = fixture.authenticated.range.context;
    context.max_envelope_bytes = 0;
    let error = crate::etna::verify_range_input_execution(
        &input,
        &fixture.authenticated.source,
        &context,
        fixture.resources(0),
        L1HistoryLimits {
            max_headers: 131_072,
            max_proof_nodes: 128,
        },
        &config(),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("trusted envelope limit"),
        "{error:?}"
    );
    let mut input = input;
    input.blocks.pop();
    input.blocks[0].execution_transactions[0] = vec![0x02];
    let error = fixture.verify_input(&input).unwrap_err();
    assert!(error.to_string().contains("block count"), "{error:?}");
}

// Independent regressions reuse the existing genuine EVM/MPT fixture.

fn independent_roundtrip(
    input: &raiko2_protocol_etna::input::RangeInput,
) -> raiko2_protocol_etna::input::RangeInput {
    serde_json::from_slice(&serde_json::to_vec(input).unwrap()).unwrap()
}

#[test]
fn owned_input_independent_rejects_all_list_count_mismatches() {
    let fixture = ExecutingRange::new(2, true);
    let original = fixture.input();
    assert!(fixture
        .verify_input(&independent_roundtrip(&original))
        .is_ok());
    for mutation in [
        "block_missing",
        "block_extra",
        "tx_missing",
        "tx_extra",
        "comet_missing",
        "comet_extra",
        "cut_missing",
        "cut_extra",
    ] {
        let mut input = independent_roundtrip(&original);
        match mutation {
            "block_missing" => {
                input.blocks.pop();
            }
            "block_extra" => {
                input
                    .blocks
                    .push(independent_roundtrip(&original).blocks.remove(1));
            }
            "tx_missing" => {
                input.blocks[1].execution_transactions.pop();
            }
            "tx_extra" => {
                let tx = input.blocks[1].execution_transactions[0].clone();
                input.blocks[1].execution_transactions.push(tx);
            }
            "comet_missing" => {
                input.blocks[1].comet_transactions.pop();
            }
            "comet_extra" => {
                let tx = input.blocks[1].comet_transactions[0].clone();
                input.blocks[1].comet_transactions.push(tx);
            }
            "cut_missing" => {
                input.statement.cut_leaves.pop();
            }
            "cut_extra" => input.statement.cut_leaves.push(B256::ZERO),
            _ => unreachable!(),
        }
        assert!(fixture.verify_input(&input).is_err(), "{mutation}");
    }
}

#[test]
fn owned_input_independent_rejects_malformed_first_and_interior_transaction_bytes() {
    let fixture = ExecutingRange::new(2, true);
    let original = fixture.input();
    for block_index in [0, 1] {
        for mutation in ["empty", "truncated", "trailing", "type"] {
            let mut input = independent_roundtrip(&original);
            let bytes = &mut input.blocks[block_index].execution_transactions[1];
            match mutation {
                "empty" => bytes.clear(),
                "truncated" => {
                    bytes.pop();
                }
                "trailing" => bytes.push(0),
                "type" => bytes[0] = 0x7f,
                _ => unreachable!(),
            }
            assert!(
                fixture.verify_input(&input).is_err(),
                "block {block_index}, {mutation}"
            );
        }
    }
}

#[test]
fn owned_input_independent_preserves_selected_q_and_rejects_replacement() {
    let fixture = ExecutingRange::new(2, true);
    let original = fixture.input();
    for mutation in ["statement_number", "statement_hash", "raw_q", "raw_anchor"] {
        let mut input = independent_roundtrip(&original);
        match mutation {
            "statement_number" => input.statement.input.l1_reference_block_number += U256::ONE,
            "statement_hash" => input.statement.l1_reference_block_hash = B256::repeat_byte(0x91),
            "raw_q" => input.l1_history.reference_header.push(0),
            "raw_anchor" => input.l1_history.anchors[0].raw_header.push(0),
            _ => unreachable!(),
        }
        assert!(fixture.verify_input(&input).is_err(), "{mutation}");
    }
}

#[test]
fn owned_input_independent_rejects_foreign_authority_json() {
    use raiko2_protocol_etna::input::RangeInput;
    let fixture = ExecutingRange::new(1, false);
    let original = serde_json::to_value(fixture.input()).unwrap();
    for field in [
        "context",
        "domain",
        "limits",
        "config",
        "execution_config",
        "authenticated",
        "host_verified",
        "skip",
        "max_blocks",
        "max_envelope_bytes",
    ] {
        let mut value = original.clone();
        value[field] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<RangeInput>(value).is_err(),
            "{field}"
        );
    }
    for target in ["block", "statement"] {
        let mut value = original.clone();
        let object = if target == "block" {
            &mut value["blocks"][0]
        } else {
            &mut value["statement"]
        };
        object["host_verified"] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<RangeInput>(value).is_err(),
            "{target}"
        );
    }
    for value in [
        serde_json::json!(-1),
        serde_json::json!(256),
        serde_json::json!("0"),
    ] {
        let mut encoded = original.clone();
        encoded["l1_history"]["reference_header"][0] = value;
        assert!(serde_json::from_value::<RangeInput>(encoded).is_err());
    }
}

mod consensus;
