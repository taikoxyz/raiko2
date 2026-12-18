//! Golden ABI vectors for the Etna land statement and cuts.

use alloy_primitives::{B256, U256, address, b256, hex};
use alloy_sol_types::SolValue;
use etna_core::params::UINT48_MAX;
use raiko2_protocol_etna::statement::{
    LandInput, LandStatement, LandStatementError, config_hash, cut_hash, cut_leaf,
};

const FIRST_LEAF: B256 = b256!("bb2fbc782dacc68548f5f07274eb0ae5f80463fe6a32f24f64aed67e6efc82cd");
const SECOND_LEAF: B256 = b256!("0f8ed56124bdedf4e4c9b798acf0f2d19955ad80461f15f3d55211ddd95aafa3");
const LEAVES: [B256; 2] = [FIRST_LEAF, SECOND_LEAF];
const TWO_LEAF_CUT: B256 =
    b256!("b2025195b0ef05b71a04d15351b201aa680a83593a20e302e9d2be2bcc8a1540");

const BLOBS: [B256; 2] = [
    b256!("0177777777777777777777777777777777777777777777777777777777777777"),
    b256!("0188888888888888888888888888888888888888888888888888888888888888"),
];

fn wide_uint(bit: usize, low: u64) -> U256 {
    (U256::from(1) << bit) + U256::from(low)
}

// The high bits exercise the ABI widths independently of the validity of a
// deployment or settlement range.
fn vector_statement() -> LandStatement<'static> {
    LandStatement {
        l1_chain_id: wide_uint(255, 0x11),
        l2_chain_id: wide_uint(192, 0x12),
        inbox: address!("0102030405060708090a0b0c0d0e0f1011121314"),
        generation: wide_uint(235, 0x15),
        parent_hash: B256::repeat_byte(0x17),
        parent_comet_hash: B256::repeat_byte(0x18),
        config_hash: B256::repeat_byte(0x19),
        input: LandInput {
            parent_height: wide_uint(208, 0x16),
            last_height: wide_uint(208, 0x19),
            last_block_hash: B256::repeat_byte(0x1b),
            last_comet_hash: B256::repeat_byte(0x1c),
            last_state_root: B256::repeat_byte(0x1d),
            l1_reference_block_number: wide_uint(224, 0x1e),
        },
        l1_reference_block_hash: B256::repeat_byte(0x1f),
        blob_hashes: &BLOBS,
        cut_leaves: &LEAVES,
    }
}

fn fixture(text: &str) -> Vec<u8> {
    hex::decode(text.lines().collect::<String>()).unwrap()
}

fn statement_for_range(parent: u64, last: u64, cut_leaves: &[B256]) -> LandStatement<'_> {
    let mut statement = vector_statement();
    statement.input.parent_height = U256::from(parent);
    statement.input.last_height = U256::from(last);
    LandStatement {
        cut_leaves,
        ..statement
    }
}

#[test]
fn checked_digest_rejects_a_missing_interior_cut_leaf() {
    let statement = statement_for_range(1000, 1003, &LEAVES[..1]);

    assert_eq!(statement.try_digest(), Err(LandStatementError::CutCount));
}

#[test]
fn checked_digest_matches_raw_for_a_valid_range_and_cut_count() {
    let statement = statement_for_range(1000, 1003, &LEAVES);

    assert_eq!(statement.try_digest(), Ok(statement.digest()));
}

#[test]
fn checked_digest_accepts_one_block_with_no_cuts() {
    for parent in [0, UINT48_MAX - 1] {
        let statement = statement_for_range(parent, parent + 1, &[]);

        assert_eq!(statement.try_digest(), Ok(statement.digest()));
    }
}

#[test]
fn checked_digest_rejects_an_extra_endpoint_cut_leaf() {
    let cuts = [1000, 1001, 1002, 1003].map(|height| {
        cut_leaf(
            U256::from(height),
            B256::repeat_byte(0x51),
            B256::repeat_byte(0x52),
        )
    });
    for leaves in [&cuts[..3], &cuts[1..]] {
        let statement = statement_for_range(1000, 1003, leaves);

        assert_eq!(statement.try_digest(), Err(LandStatementError::CutCount));
    }
}

#[test]
fn checked_digest_rejects_invalid_height_ranges() {
    for (parent, last) in [
        (1000, 1000),
        (1001, 1000),
        (UINT48_MAX, UINT48_MAX + 1),
        (UINT48_MAX + 1, UINT48_MAX + 2),
    ] {
        let statement = statement_for_range(parent, last, &[]);

        assert_eq!(
            statement.try_digest(),
            Err(LandStatementError::InvalidRange)
        );
    }
    assert_eq!(
        vector_statement().try_digest(),
        Err(LandStatementError::InvalidRange)
    );
}

#[test]
fn checked_digest_rejects_cut_count_that_would_truncate_on_32_bit() {
    let statement = statement_for_range(0, (1_u64 << 32) + 3, &LEAVES);

    assert_eq!(statement.try_digest(), Err(LandStatementError::CutCount));
}

#[test]
fn encodes_the_exact_15_word_statement_preimage() {
    let expected = fixture(include_str!("fixtures/land-statement.hex"));
    let preimage: [u8; 480] = vector_statement().preimage();

    assert_eq!(preimage.as_slice(), expected);
}

#[test]
fn hashes_the_statement_preimage_with_the_v1_layout() {
    let digest = vector_statement().digest();

    assert_eq!(
        digest,
        b256!("5d41f0a7e5148b5d98238854e164e8615946e0a22357bfe0e66bf86690a871e4")
    );
    assert_ne!(
        digest,
        b256!("7062e5fdc81bd092cca282f1365ab36674624bcf33c5d4b3a421de2dbfe293b8")
    );
}

#[test]
fn encodes_the_six_field_land_input() {
    let expected = fixture(include_str!("fixtures/land-input.hex"));

    assert_eq!(vector_statement().input.abi_encode(), expected);
}

#[test]
fn config_hash_opens_exactly_the_chain_staking_and_window_words() {
    let chain = 167_001_u64;
    let staking = address!("0102030405060708090a0b0c0d0e0f1011121314");
    let window = 151_200_u64;
    // Construct the four ABI words directly, independently of the production encoder.
    let mut preimage = [0_u8; 128];
    preimage[..14].copy_from_slice(b"ETNA_CONFIG_V1");
    preimage[32..64].copy_from_slice(&U256::from(chain).to_be_bytes::<32>());
    preimage[76..96].copy_from_slice(staking.as_slice());
    preimage[96..128].copy_from_slice(&U256::from(window).to_be_bytes::<32>());
    assert_eq!(
        config_hash(chain, staking, window),
        alloy_primitives::keccak256(preimage)
    );
    for changed in [
        config_hash(chain + 1, staking, window),
        config_hash(chain, alloy_primitives::Address::ZERO, window),
        config_hash(chain, staking, window + 1),
    ] {
        assert_ne!(changed, config_hash(chain, staking, window));
    }
}

#[test]
fn statement_binds_generation_config_and_both_range_endpoints() {
    let original = statement_for_range(1000, 1003, &LEAVES);
    let digest = original.digest();
    for index in 0..8 {
        let mut changed = statement_for_range(1000, 1003, &LEAVES);
        match index {
            0 => changed.generation += U256::ONE,
            1 => changed.config_hash = B256::ZERO,
            2 => changed.input.parent_height += U256::ONE,
            3 => changed.parent_hash = B256::ZERO,
            4 => changed.parent_comet_hash = B256::ZERO,
            5 => changed.input.last_height += U256::ONE,
            6 => changed.input.last_block_hash = B256::ZERO,
            7 => changed.input.last_comet_hash = B256::ZERO,
            _ => unreachable!(),
        }
        assert_ne!(changed.digest(), digest, "mutation {index}");
    }
}

#[test]
fn hashes_the_three_word_cut_leaves() {
    assert_eq!(
        cut_leaf(
            wide_uint(208, 0x17),
            B256::repeat_byte(0x51),
            B256::repeat_byte(0x52),
        ),
        FIRST_LEAF,
    );
    assert_eq!(
        cut_leaf(
            wide_uint(208, 0x18),
            B256::repeat_byte(0x61),
            B256::repeat_byte(0x62),
        ),
        SECOND_LEAF,
    );
}

#[test]
fn hashes_packed_cut_leaves_in_slice_order() {
    assert_eq!(
        cut_hash(&[]),
        b256!("c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"),
    );
    assert_eq!(
        cut_hash(&[FIRST_LEAF]),
        b256!("c7360d6d14c38d5c44a6acc217179c69320ef9abf8884f5abf30defb04414a5c"),
    );
    assert_eq!(cut_hash(&LEAVES), TWO_LEAF_CUT);
    assert_eq!(
        cut_hash(&[SECOND_LEAF, FIRST_LEAF]),
        b256!("4bcee735c94d584d7e576ebe628838efc3eec9f2ce850957f7d6140d76991293"),
    );
}

/// Etna Inbox schema 13 contract vectors for (6, 18] and (0, 18].
#[test]
fn matches_published_landing_preimage_and_digests() {
    let word = |n: u64| B256::from(U256::from(n));
    let leaves = (1_u64..18)
        .map(|height| cut_leaf(U256::from(height), word(100 + height), word(200 + height)))
        .collect::<Vec<_>>();
    assert_eq!(
        leaves[6],
        b256!("f5181deaae710840fa4e58d050358ea48aa136895c7627c4e6657fa408862edb")
    );
    let blobs = [
        b256!("01aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        b256!("01bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
    ];
    let statement = LandStatement {
        l1_chain_id: U256::ONE,
        l2_chain_id: U256::from(167_001),
        inbox: address!("1111111111111111111111111111111111111111"),
        generation: U256::ONE,
        parent_hash: word(106),
        parent_comet_hash: word(206),
        config_hash: b256!("ce98efd6a337c78d7b268a407f9cd0dbfeee0e8724f07bc924087437497b4650"),
        input: LandInput {
            parent_height: U256::from(6),
            last_height: U256::from(18),
            last_block_hash: word(118),
            last_comet_hash: word(218),
            last_state_root: word(318),
            l1_reference_block_number: U256::from(19_000_000),
        },
        l1_reference_block_hash: word(68),
        blob_hashes: &blobs,
        cut_leaves: &leaves[6..],
    };
    let expected = fixture(include_str!("fixtures/land-client.hex"));
    assert_eq!(statement.preimage().as_slice(), expected);
    assert_eq!(
        statement.try_digest().unwrap(),
        b256!("a40b66e891ddf469037c7164c2dd4a6c637d4f383dd60ca5d42bda579c0fdf53")
    );

    let genesis = LandStatement {
        generation: U256::ZERO,
        parent_hash: word(100),
        parent_comet_hash: B256::ZERO,
        input: LandInput {
            parent_height: U256::ZERO,
            ..statement.input
        },
        cut_leaves: &leaves,
        ..statement
    };
    assert_eq!(
        genesis.try_digest().unwrap(),
        b256!("21643dc54916dfdd664d6cafec191b7d5663966e433b0f05accb34135c064fc6")
    );
}
