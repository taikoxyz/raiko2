//! Behavioral tests for the proof-specific Etna execution projection.
use alloy_consensus::{Header, Signed, TxEnvelope, proofs::calculate_transaction_root};
use alloy_eips::eip2718::{Decodable2718, Encodable2718};
use alloy_primitives::{Address, B256, U256, hex, keccak256};
use etna_core::{
    comet::{
        APP_VERSION,
        codec::decode_canonical_block,
        verify::{data_hash, header_hash},
    },
    domain::{DeploymentDomain, chain_id},
};
use raiko2_protocol_etna::projection::{
    EncodedTransaction, ExecutionProjection, ProjectionContext, ProjectionError,
    verify_execution_projection,
};
use tendermint::Hash;

fn list(items: &[&[u8]]) -> Vec<u8> {
    let mut encoded = Vec::new();
    alloy_rlp::Header {
        list: true,
        payload_length: items.iter().map(|item| item.len()).sum(),
    }
    .encode(&mut encoded);
    for item in items {
        encoded.extend_from_slice(item);
    }
    encoded
}

fn envelope(fields: &[&[u8]]) -> Vec<u8> {
    let mut bytes = vec![6];
    bytes.extend(list(fields));
    bytes
}

fn execution_item(header: &Header, transactions: &[TxEnvelope]) -> Vec<u8> {
    let encoded: Vec<_> = transactions
        .iter()
        .map(|tx| alloy_rlp::encode(tx.encoded_2718().as_slice()))
        .collect();
    let items: Vec<_> = encoded.iter().map(Vec::as_slice).collect();
    list(&[&alloy_rlp::encode(header), &list(&items)])
}

fn signed_transactions() -> [TxEnvelope; 2] {
    // Public signed transactions from Alloy consensus 2.4.2's
    // test_recover_with_buf_multiple_tx_types.
    [
        include_str!("fixtures/projection-legacy.hex"),
        include_str!("fixtures/projection-eip1559.hex"),
    ]
    .map(|encoded| TxEnvelope::decode_2718_exact(&hex::decode(encoded.trim()).unwrap()).unwrap())
}

struct Fixture {
    comet_header: tendermint::block::Header,
    comet_transactions: [Vec<u8>; 1],
    execution_header: Header,
    context: ProjectionContext,
}

impl Fixture {
    fn new(transactions: &[TxEnvelope]) -> Self {
        let domain = DeploymentDomain {
            l1_chain_id: U256::from(1),
            l2_chain_id: U256::from(167_001),
            inbox: Address::repeat_byte(0x11),
            generation: 2,
        };
        let parent_el_hash = B256::repeat_byte(0x20);
        let execution_header = Header {
            number: 18,
            parent_hash: parent_el_hash,
            beneficiary: Address::repeat_byte(0x42),
            extra_data: hex!("6400000000000200000001020300000000000000000000000000000000").into(),
            transactions_root: calculate_transaction_root(transactions),
            ..Default::default()
        };
        let raw = hex::decode(include_str!("fixtures/first-block.hex").trim_end()).unwrap();
        let (_, block) = decode_canonical_block(&raw).unwrap();
        let mut comet_header = block.header;
        comet_header.chain_id = chain_id(&domain).unwrap().parse().unwrap();
        comet_header.height = 18u64.try_into().unwrap();
        comet_header.version.app = APP_VERSION;
        comet_header.last_block_id = None;
        comet_header.app_hash = vec![0x61, 0x62, 0x63].try_into().unwrap();

        let mut fixture = Self {
            comet_header,
            comet_transactions: [Vec::new()],
            execution_header,
            context: ProjectionContext {
                domain,
                origin_height: 17,
                height: 18,
                expected_comet_hash: B256::ZERO,
                parent_comet_hash: B256::repeat_byte(0x30),
                parent_el_hash,
                max_envelope_bytes: 130_000,
            },
        };
        fixture.seal_execution(transactions);
        fixture
    }

    fn seal_execution(&mut self, transactions: &[TxEnvelope]) {
        self.seal_envelope(envelope(&[
            &execution_item(&self.execution_header, transactions),
            &[0xc0],
        ]));
    }

    // Independent test equality context. This fixture does not authenticate a QC.
    fn seal_envelope(&mut self, bytes: Vec<u8>) {
        self.comet_transactions = [bytes];
        self.comet_header.data_hash = Some(data_hash(&self.comet_transactions));
        self.seal_header();
    }

    fn seal_header(&mut self) {
        self.context.expected_comet_hash =
            B256::from_slice(header_hash(&self.comet_header).as_bytes());
    }

    fn verify(
        &self,
        transactions: &[TxEnvelope],
    ) -> Result<ExecutionProjection<'_>, ProjectionError> {
        verify_execution_projection(
            &self.comet_header,
            &self.comet_transactions,
            &self.execution_header,
            transactions,
            &self.context,
        )
    }
}

#[test]
fn recovery_origin_binds_exact_execution_item_with_opaque_app_hash() {
    let fixture = Fixture::new(&[]);
    let projection = fixture
        .verify(&[])
        .expect("recovery origin with a committed non-parent AppHash must bind");
    assert_eq!(
        projection.execution_item_bytes(),
        execution_item(&fixture.execution_header, &[])
    );
    assert_eq!(projection.transaction_bytes(), &[] as &[&[u8]]);
    assert_eq!(
        projection.execution_hash(),
        fixture.execution_header.hash_slow()
    );
    assert_eq!(projection.anchor_number(), 0x01_02_03);
    assert_eq!(projection.anchor_witness(), None);
}

#[test]
fn borrowed_and_typed_transactions_bind_the_same_ordered_envelope_bytes() {
    let transactions = signed_transactions();
    let fixture = Fixture::new(&transactions);
    let encoded = transactions.each_ref().map(Encodable2718::encoded_2718);
    let mut borrowed = encoded.each_ref().map(|tx| EncodedTransaction(tx));
    let verify = |txs: &[EncodedTransaction<'_>]| {
        verify_execution_projection(
            &fixture.comet_header,
            &fixture.comet_transactions,
            &fixture.execution_header,
            txs,
            &fixture.context,
        )
    };
    let projection = verify(&borrowed).unwrap();
    let typed = fixture.verify(&transactions).unwrap();
    for (raw, tx) in projection
        .transaction_bytes()
        .iter()
        .zip(typed.transaction_bytes())
    {
        assert!(core::ptr::eq(*raw, *tx));
    }
    assert_eq!(projection.transaction_bytes().len(), 2);
    borrowed.swap(0, 1);
    assert!(matches!(
        verify(&borrowed),
        Err(ProjectionError::ExecutionTransactions)
    ));
    assert!(matches!(
        verify(&borrowed[1..]),
        Err(ProjectionError::ExecutionTransactions)
    ));
}

#[test]
fn later_height_binds_ordered_legacy_and_typed_transactions() {
    let transactions = signed_transactions();
    let mut fixture = Fixture::new(&transactions);
    fixture.context.origin_height -= 1;
    fixture.comet_header.last_block_id = Some(tendermint::block::Id {
        hash: Hash::Sha256(fixture.context.parent_comet_hash.into()),
        part_set_header: tendermint::block::parts::Header::default(),
    });
    fixture.seal_header();
    let projection = fixture.verify(&transactions).unwrap();
    assert_eq!(
        projection.execution_item_bytes(),
        execution_item(&fixture.execution_header, &transactions)
    );
    let [legacy, typed] = &transactions;
    assert_eq!(
        projection.transaction_bytes(),
        &[
            legacy.encoded_2718().as_slice(),
            typed.encoded_2718().as_slice()
        ]
    );
    let reordered = [transactions[1].clone(), transactions[0].clone()];
    assert!(matches!(
        fixture.verify(&reordered),
        Err(ProjectionError::ExecutionTransactions)
    ));
    assert!(matches!(
        fixture.verify(&transactions[..1]),
        Err(ProjectionError::ExecutionTransactions)
    ));
    let extra = [
        transactions[0].clone(),
        transactions[1].clone(),
        transactions[0].clone(),
    ];
    assert!(matches!(
        fixture.verify(&extra),
        Err(ProjectionError::ExecutionTransactions)
    ));

    fixture.context.parent_comet_hash = B256::repeat_byte(0x31);
    assert!(matches!(
        fixture.verify(&transactions),
        Err(ProjectionError::CometParent)
    ));
}

#[test]
fn later_height_requires_a_comet_parent() {
    let mut fixture = Fixture::new(&[]);
    fixture.context.origin_height -= 1;
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::CometParent)
    ));
}

#[test]
fn generation_first_height_rejects_even_a_matching_comet_parent() {
    let mut fixture = Fixture::new(&[]);
    fixture.comet_header.last_block_id = Some(tendermint::block::Id {
        hash: Hash::Sha256(fixture.context.parent_comet_hash.into()),
        part_set_header: tendermint::block::parts::Header::default(),
    });
    fixture.seal_header();
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::CometParent)
    ));
}

#[test]
fn returns_committed_transaction_bytes_with_an_untrusted_cached_hash() {
    let [_, canonical] = signed_transactions();
    let fixture = Fixture::new(core::slice::from_ref(&canonical));
    let expected_bytes =
        hex::decode(include_str!("fixtures/projection-eip1559.hex").trim()).unwrap();
    let original_span = fixture.comet_transactions[0]
        .windows(expected_bytes.len())
        .find(|bytes| *bytes == expected_bytes.as_slice())
        .expect("the fixture must include the original signed transaction");
    let TxEnvelope::Eip1559(signed) = &canonical else {
        panic!("expected a typed transaction fixture");
    };
    let supplied = TxEnvelope::Eip1559(Signed::new_unchecked(
        signed.tx().clone(),
        *signed.signature(),
        B256::repeat_byte(0xa5),
    ));
    assert_eq!(supplied.encoded_2718(), expected_bytes);
    assert_ne!(supplied.tx_hash(), canonical.tx_hash());

    let projection = fixture.verify(core::slice::from_ref(&supplied)).unwrap();
    let spans = projection.transaction_bytes();
    assert_eq!(spans, &[original_span]);
    assert!(core::ptr::eq(spans[0], original_span));
    assert_eq!(keccak256(spans[0]), *canonical.tx_hash());
    assert_ne!(keccak256(spans[0]), *supplied.tx_hash());
}

#[test]
fn rejects_a_changed_committed_transaction_payload() {
    let [_, typed] = signed_transactions();
    let mut fixture = Fixture::new(core::slice::from_ref(&typed));
    let mut changed = typed.encoded_2718();
    *changed.last_mut().unwrap() ^= 1;
    let item = list(&[
        &alloy_rlp::encode(&fixture.execution_header),
        &list(&[&alloy_rlp::encode(changed.as_slice())]),
    ]);
    fixture.seal_envelope(envelope(&[&item, &[0xc0]]));
    assert!(matches!(
        fixture.verify(core::slice::from_ref(&typed)),
        Err(ProjectionError::ExecutionTransactions)
    ));
}

#[test]
fn projection_binds_committed_bytes_with_an_invalid_transaction_root() {
    let transactions = signed_transactions();
    let mut fixture = Fixture::new(&transactions);
    fixture.execution_header.transactions_root = B256::ZERO;
    fixture.seal_execution(&transactions);

    // Projection establishes no execution validity. The composing verifier
    // must run strict EL validation on this same header and transaction list.
    let projection = fixture
        .verify(&transactions)
        .expect("the precisely committed execution item must bind");
    assert_eq!(
        projection.execution_item_bytes(),
        execution_item(&fixture.execution_header, &transactions)
    );
}

#[test]
fn legacy_transaction_requires_byte_string_wrapper() {
    let [legacy, _] = signed_transactions();
    let mut fixture = Fixture::new(core::slice::from_ref(&legacy));
    let item = list(&[
        &alloy_rlp::encode(&fixture.execution_header),
        &list(&[&legacy.encoded_2718()]),
    ]);
    fixture.seal_envelope(envelope(&[&item, &[0xc0]]));
    assert!(matches!(
        fixture.verify(&[legacy]),
        Err(ProjectionError::Rlp(_))
    ));
}

#[test]
fn witness_substitution_requires_new_data_and_header_commitments() {
    let mut fixture = Fixture::new(&[]);
    let original_hash = fixture.context.expected_comet_hash;
    let item = execution_item(&fixture.execution_header, &[]);
    let replacement = envelope(&[&item, &[0xc1, 0xc0]]);
    fixture.comet_transactions = [replacement.clone()];
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::DataHash)
    ));

    fixture.seal_envelope(replacement);
    fixture.context.expected_comet_hash = original_hash;
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::CometHash)
    ));
}

#[test]
fn nested_witness_fields_are_returned_opaque_for_strict_verification() {
    let mut fixture = Fixture::new(&[]);
    let item = execution_item(&fixture.execution_header, &[]);
    // The inner list boundary is valid, but its single byte cannot begin a complete item.
    let malformed_inner = [0xc1, 0xb8];
    let optional = list(&[&malformed_inner]);
    fixture.seal_envelope(envelope(&[&item, &optional]));
    let projection = fixture.verify(&[]).unwrap();
    assert_eq!(
        projection.anchor_witness(),
        Some(malformed_inner.as_slice())
    );
}

#[test]
fn two_field_envelope_preserves_original_anchor_span() {
    let mut fixture = Fixture::new(&[]);
    let item = execution_item(&fixture.execution_header, &[]);
    let anchor = [0xc1, 0x11];
    fixture.seal_envelope(envelope(&[&item, &list(&[&anchor])]));
    let projection = fixture.verify(&[]).unwrap();
    let original = &fixture.comet_transactions[0];
    let span = original
        .windows(anchor.len())
        .find(|bytes| *bytes == anchor)
        .unwrap();
    assert!(core::ptr::eq(projection.anchor_witness().unwrap(), span));
    assert_eq!(projection.execution_item_bytes(), item);
}

#[test]
fn bounds_complete_anchor_list_including_its_rlp_header() {
    let mut fixture = Fixture::new(&[]);
    let item = execution_item(&fixture.execution_header, &[]);
    for size in [262_144, 262_145] {
        // Both lists have four-byte headers. Each 0x01 is a separate one-byte RLP node.
        let witness = list(&[&vec![0x01; size - 8]]);
        let anchor = list(&[&witness]);
        assert_eq!(anchor.len(), size);
        fixture.seal_envelope(envelope(&[&item, &anchor]));
        fixture.context.max_envelope_bytes = fixture.comet_transactions[0].len();
        if size == 262_144 {
            assert_eq!(
                fixture.verify(&[]).unwrap().anchor_witness(),
                Some(witness.as_slice())
            );
        } else {
            assert!(matches!(
                fixture.verify(&[]),
                Err(ProjectionError::AnchorItemSize)
            ));
        }
    }
}

#[test]
fn rejects_oversized_anchor_before_decoding_witness_framing() {
    let mut fixture = Fixture::new(&[]);
    let item = execution_item(&fixture.execution_header, &[]);
    // Many one-byte strings in place of a single witness list would otherwise fail RLP decoding.
    let anchor = list(&[&vec![0x01; 300_000]]);
    fixture.seal_envelope(envelope(&[&item, &anchor]));
    fixture.context.max_envelope_bytes = fixture.comet_transactions[0].len();
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::AnchorItemSize)
    ));
}

#[test]
fn rejects_superseded_three_field_envelopes_even_with_empty_third_field() {
    let mut fixture = Fixture::new(&[]);
    let item = execution_item(&fixture.execution_header, &[]);
    let present = [0xc1, 0xc0];
    for anchor in [&[0xc0][..], &present] {
        for forced in [&[0xc0][..], &present] {
            fixture.seal_envelope(envelope(&[&item, anchor, forced]));
            assert!(matches!(
                fixture.verify(&[]),
                Err(ProjectionError::TrailingData)
            ));
        }
    }
}

#[test]
fn rejects_wrong_boundary_kinds_arity_and_noncanonical_lengths() {
    let mut fixture = Fixture::new(&[]);
    let header = alloy_rlp::encode(&fixture.execution_header);
    let item = execution_item(&fixture.execution_header, &[]);
    let empty = &[0xc0];
    let wanted = envelope(&[&item, empty]);
    let mut trailing = wanted.clone();
    trailing.push(0xc0);
    let mut wrong_version = wanted;
    wrong_version[0] = 5;
    for malformed in [
        wrong_version,
        trailing,
        vec![6, 0x80],
        vec![6, 0xf8, 0xff],
        envelope(&[&item]),
        envelope(&[&item, empty, empty, empty]),
        envelope(&[&item, empty, empty, empty, empty]),
        envelope(&[&item, &[0x80]]),
        envelope(&[&item, &[0xc1, 0x80]]),
        envelope(&[&item, &[0xc2, 0xc0, 0xc0]]),
        envelope(&[&item, &[0xf8, 0]]),
        envelope(&[&item, &[0xc1, 0xc1]]),
        envelope(&[&list(&[&header]), empty]),
        envelope(&[&list(&[&header, empty, empty]), empty]),
        envelope(&[&list(&[&header, &[0x80]]), empty]),
        envelope(&[&list(&[&[0x80], empty]), empty]),
    ] {
        fixture.seal_envelope(malformed);
        assert!(fixture.verify(&[]).is_err());
    }
}

#[test]
fn typed_header_must_match_and_round_trip_with_positional_suffix() {
    let mut fixture = Fixture::new(&[]);
    fixture.execution_header.beneficiary = Address::repeat_byte(0x43);
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::ExecutionHeader)
    ));

    // The encoder packs the excess blob gas in the blob-gas-used position.
    fixture.execution_header.base_fee_per_gas = Some(1);
    fixture.execution_header.withdrawals_root = Some(B256::ZERO);
    fixture.execution_header.excess_blob_gas = Some(1);
    fixture.seal_execution(&[]);
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::HeaderRoundTrip)
    ));
}

#[test]
fn committed_headers_still_require_expected_context() {
    let mut fixture = Fixture::new(&[]);
    fixture.comet_header.version.app += 1;
    fixture.seal_header();
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::AppVersion)
    ));

    fixture.comet_header.version.app = APP_VERSION;
    fixture.comet_header.chain_id = "another-chain".parse().unwrap();
    fixture.seal_header();
    assert!(matches!(fixture.verify(&[]), Err(ProjectionError::ChainId)));

    let mut fixture = Fixture::new(&[]);
    fixture.comet_header.height = 19u64.try_into().unwrap();
    fixture.seal_header();
    assert!(matches!(fixture.verify(&[]), Err(ProjectionError::Height)));

    let mut fixture = Fixture::new(&[]);
    fixture.execution_header.number += 1;
    fixture.seal_execution(&[]);
    assert!(matches!(fixture.verify(&[]), Err(ProjectionError::Height)));

    let mut fixture = Fixture::new(&[]);
    fixture.execution_header.parent_hash = B256::ZERO;
    fixture.seal_execution(&[]);
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::ExecutionParent)
    ));

    let mut fixture = Fixture::new(&[]);
    for malformed in [
        hex!("63000000000002000000010203").to_vec(),
        hex!("64000000000003000000010203").to_vec(),
        hex!("640000000000020000000102").to_vec(),
        vec![0x64; 124_001],
    ] {
        fixture.execution_header.extra_data = malformed.into();
        assert!(matches!(
            fixture.verify(&[]),
            Err(ProjectionError::ExtraData)
        ));
    }
}

#[test]
fn projects_zero_generation_and_anchor() {
    let mut fixture = Fixture::new(&[]);
    fixture.context.domain.generation = 0;
    fixture.comet_header.chain_id = chain_id(&fixture.context.domain).unwrap().parse().unwrap();
    fixture.execution_header.extra_data =
        hex!("6400000000000000000000000000000000000000000000000000000000").into();
    fixture.seal_execution(&[]);

    assert_eq!(fixture.verify(&[]).unwrap().anchor_number(), 0);
}

#[test]
fn uint48_limits_apply_without_truncation() {
    let max = (1 << 48) - 1;
    let mut fixture = Fixture::new(&[]);
    fixture.context.origin_height = max - 1;
    fixture.context.height = max;
    fixture.context.domain.generation = max;
    fixture.comet_header.height = max.try_into().unwrap();
    fixture.comet_header.chain_id = chain_id(&fixture.context.domain).unwrap().parse().unwrap();
    fixture.execution_header.number = max;
    fixture.execution_header.extra_data =
        hex!("64ffffffffffffffffffffffff00000000000000000000000000000000").into();
    fixture.seal_execution(&[]);
    assert_eq!(fixture.verify(&[]).unwrap().anchor_number(), max);

    fixture.context.domain.generation = max + 1;
    assert!(matches!(
        fixture.verify(&[]),
        Err(ProjectionError::Domain(_))
    ));
    fixture.context.height = max + 1;
    assert!(matches!(fixture.verify(&[]), Err(ProjectionError::Height)));
    fixture.context.origin_height = u64::MAX;
    assert!(matches!(fixture.verify(&[]), Err(ProjectionError::Height)));
}

#[test]
fn rejects_a_matching_height_above_uint48_max() {
    let mut fixture = Fixture::new(&[]);
    let max = (1 << 48) - 1;
    let height = max + 1;
    fixture.context.origin_height = max;
    fixture.context.height = height;
    fixture.comet_header.height = height.try_into().unwrap();
    fixture.execution_header.number = height;
    fixture.seal_execution(&[]);
    assert!(matches!(fixture.verify(&[]), Err(ProjectionError::Height)));
}

#[test]
fn bounds_complete_execution_item_and_envelope_independently() {
    let [_, TxEnvelope::Eip1559(mut signed)] = signed_transactions() else {
        panic!("expected a typed transaction fixture");
    };
    let mut fixture = Fixture::new(&[]);
    // A long calldata string keeps all affected RLP prefix widths stable. The
    // signature bytes are carried for codec tests, without any signer assertion.
    signed.tx_mut().input = vec![0xa5; 120_000].into();
    let probe = execution_item(
        &fixture.execution_header,
        &[TxEnvelope::Eip1559(signed.clone())],
    );
    let at_limit = 120_000 + (124_000 - probe.len());

    for (size, data_len) in [(124_000, at_limit), (124_001, at_limit + 1)] {
        signed.tx_mut().input = vec![0xa5; data_len].into();
        let transactions = [TxEnvelope::Eip1559(signed.clone())];
        fixture.execution_header.transactions_root = calculate_transaction_root(&transactions);
        let item = execution_item(&fixture.execution_header, &transactions);
        assert_eq!(item.len(), size);
        fixture.seal_execution(&transactions);
        fixture.context.max_envelope_bytes = fixture.comet_transactions[0].len();
        if size == 124_000 {
            assert_eq!(
                fixture
                    .verify(&transactions)
                    .unwrap()
                    .execution_item_bytes(),
                item
            );
            fixture.context.max_envelope_bytes -= 1;
            assert!(matches!(
                fixture.verify(&transactions),
                Err(ProjectionError::EnvelopeSize)
            ));
        } else {
            assert!(matches!(
                fixture.verify(&transactions),
                Err(ProjectionError::ExecutionItemSize)
            ));
        }
    }
}

#[test]
fn rejects_empty_and_multiple_comet_transactions() {
    let fixture = Fixture::new(&[]);
    let duplicate = [
        fixture.comet_transactions[0].clone(),
        fixture.comet_transactions[0].clone(),
    ];
    for supplied in [&[][..], &duplicate[..]] {
        assert!(matches!(
            verify_execution_projection::<TxEnvelope>(
                &fixture.comet_header,
                supplied,
                &fixture.execution_header,
                &[],
                &fixture.context,
            ),
            Err(ProjectionError::CometTransactionCount)
        ));
    }
}

#[test]
fn etna_extra_data_binds_the_complete_29_byte_layout() {
    let mut fixture = Fixture::new(&[]);
    assert_eq!(fixture.execution_header.extra_data.len(), 29);
    for bitmap in [0u128, 1, 1 << 127, u128::MAX] {
        let mut extra = fixture.execution_header.extra_data.to_vec();
        extra[13..].copy_from_slice(&bitmap.to_be_bytes());
        fixture.execution_header.extra_data = extra.into();
        fixture.seal_execution(&[]);
        assert_eq!(fixture.verify(&[]).unwrap().anchor_number(), 0x0001_0203);
    }
    // No bitmap policy is invented here: byte equality binds all 128 bits;
    // external committee/QC rules remain separately authenticated authority.
    for len in [7, 13, 28, 30] {
        let mut extra = fixture.execution_header.extra_data.to_vec();
        extra.resize(len, 0);
        fixture.execution_header.extra_data = extra.into();
        fixture.seal_execution(&[]);
        assert!(matches!(
            fixture.verify(&[]),
            Err(ProjectionError::ExtraData)
        ));
    }
}

#[test]
fn etna_projection_rejects_old_thirteen_byte_layout_and_wrong_29_byte_fields() {
    let mut fixture = Fixture::new(&[]);
    let canonical = fixture.execution_header.extra_data.to_vec();
    for altered in [
        canonical[..13].to_vec(),
        {
            let mut bytes = canonical.clone();
            bytes[0] = 99;
            bytes
        },
        {
            let mut bytes = canonical.clone();
            bytes[6] ^= 1;
            bytes
        },
    ] {
        fixture.execution_header.extra_data = altered.into();
        fixture.seal_execution(&[]);
        assert!(matches!(
            fixture.verify(&[]),
            Err(ProjectionError::ExtraData)
        ));
    }
}

#[test]
fn independent_superseded_four_field_envelopes_reject_even_with_empty_committee() {
    let mut fixture = Fixture::new(&[]);
    let item = execution_item(&fixture.execution_header, &[]);
    let marker = list(&[&alloy_rlp::encode(23u64)]);
    let present = list(&[&marker]);
    for committee in [&[0xc0][..], present.as_slice()] {
        // Rebind DataHash and expected header hash: an old-format rejection must
        // come from the wire format, not from stale outer commitments.
        fixture.seal_envelope(envelope(&[&item, &[0xc0], committee, &[0xc0]]));
        assert!(fixture.verify(&[]).is_err());
        fixture.seal_envelope(envelope(&[&item, &[0xc0], committee, &present]));
        assert!(fixture.verify(&[]).is_err());
    }
}
