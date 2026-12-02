//! Compact Etna host proving request.

use alloy_eips::eip4844::BYTES_PER_BLOB;
use alloy_primitives::{B256, Bytes, U256, aliases::U48};
use raiko2_primitives::{
    RaikoError, RaikoResult,
    blob::util::{blob_to_commitment, blob_to_proof_of_equivalence, commitment_to_version_hash},
};
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::input::LandStatementInput;
use serde::{Deserialize, Serialize};

/// Schema identifier for the compact host request.
pub const RAIKO2_ETNA_HOST_REQUEST_SCHEMA: &str = "raiko2-etna-host-request-v1";

/// Maximum JSON size for the caller compact job, including six original blobs.
pub const RAIKO2_ETNA_MAX_COMPACT_BYTES: usize = 2 * 1024 * 1024;

/// Reserved object reference prefix for durable Etna input bytes.
pub const ETNA_INPUT_REF_PREFIX: &str = "etna-input-";

// The guest enforces the same Etna payload limit independently.
const MAX_BLOBS: usize = 6;

/// Host input for a conditional proof of the caller-selected range `(p, h]`.
///
/// The caller may choose a parent that has yet to land on L1. The caller supplies
/// the exact original blobs to prove the range before landing. Apply an encoded
/// request size limit before deserializing this type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EtnaHostRequest {
    /// The compact host request schema.
    pub schema: String,
    /// Exact public landing statement, including the range and L1 reference Q.
    pub statement: LandStatementInput,
    /// Original EIP-4844 blob bytes in statement order.
    pub original_blobs: Vec<Bytes>,
    /// Expected bare landing digest supplied by the caller.
    pub expected_statement_hash: B256,
}

impl EtnaHostRequest {
    /// Checks the schema, statement identity, resource limits and blob shape.
    ///
    /// Use [`Self::prepare_data_source`] to bind the blob bytes to the statement.
    ///
    /// # Errors
    ///
    /// Returns an error if the request violates the Etna shape rules, exceeds
    /// the trusted block budget, or names a different digest.
    pub fn validate(&self, max_blocks: usize) -> RaikoResult<()> {
        if self.schema != RAIKO2_ETNA_HOST_REQUEST_SCHEMA {
            return Err(RaikoError::InvalidRequestConfig(
                "unsupported Etna host request schema".to_owned(),
            ));
        }

        let input = &self.statement.input;
        // Bound the amount of statement data to hash using the full-width input words.
        let block_count = input
            .last_height
            .checked_sub(input.parent_height)
            .filter(|count| !count.is_zero())
            .ok_or_else(|| {
                RaikoError::InvalidRequestConfig(
                    "invalid Etna landing statement height range".to_owned(),
                )
            })?;
        if block_count > U256::from(max_blocks) {
            return Err(RaikoError::InvalidRequestConfig(format!(
                "Etna range contains {block_count} blocks, exceeding the block budget of {max_blocks}"
            )));
        }
        let uint48_max = U256::from(U48::MAX);
        if self.statement.generation > uint48_max || input.l1_reference_block_number > uint48_max {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna statement generation or L1 reference number exceeds uint48".to_owned(),
            ));
        }

        let blob_count = self.original_blobs.len();
        if !(1..=MAX_BLOBS).contains(&blob_count) {
            return Err(RaikoError::InvalidRequestConfig(format!(
                "Etna blob count must be between 1 and {MAX_BLOBS}, got {blob_count}"
            )));
        }
        if self.statement.blob_hashes.len() != blob_count {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna original blob count differs from the statement blob hash count".to_owned(),
            ));
        }
        for (index, blob) in self.original_blobs.iter().enumerate() {
            if blob.len() != BYTES_PER_BLOB {
                return Err(RaikoError::InvalidRequestConfig(format!(
                    "Etna blob width at index {index} must be {BYTES_PER_BLOB} bytes, got {}",
                    blob.len()
                )));
            }
        }

        let digest = self
            .statement
            .as_statement()
            .try_digest()
            .map_err(|err| RaikoError::InvalidRequestConfig(err.to_string()))?;
        if digest != self.expected_statement_hash {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna statement digest differs from the expected statement hash".to_owned(),
            ));
        }
        Ok(())
    }

    /// Binds each original blob to its ordered statement hash and generates the
    /// point-evaluation proof used by the Etna guest.
    ///
    /// # Errors
    ///
    /// Returns an error if request validation fails, a blob does not match its
    /// statement hash, or KZG commitment or proof generation fails.
    pub fn prepare_data_source(&self, max_blocks: usize) -> RaikoResult<InputDataSource> {
        self.validate(max_blocks)?;

        let mut commitments = Vec::with_capacity(self.original_blobs.len());
        for (index, (blob, expected_hash)) in self
            .original_blobs
            .iter()
            .zip(&self.statement.blob_hashes)
            .enumerate()
        {
            let commitment = blob_to_commitment(blob)?;
            if commitment_to_version_hash(&commitment) != *expected_hash {
                return Err(RaikoError::InvalidBlobOption(format!(
                    "Etna blob {index} versioned hash mismatch"
                )));
            }
            commitments.push(commitment);
        }

        let blob_proofs = self
            .original_blobs
            .iter()
            .zip(&commitments)
            .map(|(blob, commitment)| {
                blob_to_proof_of_equivalence(blob, commitment).map(|proof| proof.to_vec())
            })
            .collect::<RaikoResult<_>>()?;

        Ok(InputDataSource {
            tx_data_from_blob: self
                .original_blobs
                .iter()
                .map(|blob| blob.to_vec())
                .collect(),
            blob_commitments: commitments
                .iter()
                .map(|commitment| commitment.to_vec())
                .collect(),
            blob_proofs,
            ..InputDataSource::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_eips::eip4844::BYTES_PER_BLOB;
    use alloy_primitives::{Address, U256, aliases::U48, b256};
    use raiko2_primitives::{
        RaikoError,
        blob::util::{
            KzgCommitmentBytes, blob_to_commitment, commitment_to_version_hash,
            verify_blob_proof_of_equivalence,
        },
    };
    use raiko2_protocol_etna::statement::LandInput;

    // The all-zero polynomial commits to the canonical compressed point at infinity.
    const ZERO_BLOB_HASH: B256 =
        b256!("010657f37554c781402a22917dee2f75def7ab966d7b770905398eba3c444014");

    fn request() -> EtnaHostRequest {
        let statement = LandStatementInput {
            l1_chain_id: U256::from(1),
            l2_chain_id: U256::from(2),
            inbox: Address::repeat_byte(3),
            generation: U256::from(4),
            parent_hash: B256::repeat_byte(5),
            parent_comet_hash: B256::repeat_byte(6),
            config_hash: B256::repeat_byte(7),
            input: LandInput {
                parent_height: U256::from(1234),
                last_height: U256::from(1236),
                last_block_hash: B256::repeat_byte(8),
                last_comet_hash: B256::repeat_byte(9),
                last_state_root: B256::repeat_byte(10),
                l1_reference_block_number: U256::from(42),
                forced_inclusion_head: U256::ZERO,
            },
            l1_reference_block_hash: B256::repeat_byte(11),
            blob_hashes: vec![ZERO_BLOB_HASH],
            forced_inclusion_head_before: U256::ZERO,
            cut_leaves: vec![B256::repeat_byte(12)],
        };
        EtnaHostRequest {
            schema: "raiko2-etna-host-request-v1".to_owned(),
            expected_statement_hash: statement.as_statement().try_digest().unwrap(),
            statement,
            original_blobs: vec![Bytes::from(vec![0; BYTES_PER_BLOB])],
        }
    }

    fn assert_request_error(result: &RaikoResult<()>, expected: &str) {
        assert!(
            matches!(result, Err(RaikoError::InvalidRequestConfig(reason)) if reason.contains(expected)),
            "expected invalid request for {expected}, got {result:?}"
        );
    }

    #[test]
    fn accepts_caller_selected_parent_without_checkpoint_context() {
        let mut request = request();
        request.validate(2).unwrap();

        // The maximum protocol height is still a valid endpoint for a one-block range.
        request.statement.input.last_height = U256::from(U48::MAX);
        request.statement.input.parent_height = request.statement.input.last_height - U256::ONE;
        request.statement.cut_leaves.clear();
        request.expected_statement_hash = request.statement.as_statement().try_digest().unwrap();
        request.validate(1).unwrap();
    }

    #[test]
    fn rejects_invalid_ranges_and_zero_or_exceeded_budget() {
        let mut request = request();
        assert_request_error(&request.validate(0), "block budget");
        assert_request_error(&request.validate(1), "block budget");

        let original_parent = request.statement.input.parent_height;
        let original_last = request.statement.input.last_height;
        for (parent, last) in [
            (original_last, original_last),
            (original_last, original_parent),
            (
                U256::from(U48::MAX) - U256::ONE,
                U256::from(U48::MAX) + U256::ONE,
            ),
            (
                original_parent + (U256::ONE << 64),
                original_last + (U256::ONE << 64),
            ),
        ] {
            request.statement.input.parent_height = parent;
            request.statement.input.last_height = last;
            assert_request_error(&request.validate(2), "height range");
        }
    }

    #[test]
    fn rejects_q_or_generation_outside_uint48() {
        for (generation, reference_number) in [
            (U256::from(4), U256::ONE << 48),
            (U256::ONE << 64, U256::from(42)),
        ] {
            let mut request = request();
            request.statement.generation = generation;
            request.statement.input.l1_reference_block_number = reference_number;
            request.expected_statement_hash =
                request.statement.as_statement().try_digest().unwrap();
            assert_request_error(&request.validate(2), "uint48");
        }
    }

    #[test]
    fn rejects_missing_cut() {
        let mut request = request();
        request.statement.cut_leaves.clear();
        assert_request_error(&request.validate(2), "leaf");
    }

    #[test]
    fn rejects_wrong_statement_digest_before_kzg() {
        let mut request = request();
        request.expected_statement_hash = B256::ZERO;
        // Invalid field elements would cause KZG to fail if it ran before digest validation.
        request.original_blobs[0] = Bytes::from(vec![0xff; BYTES_PER_BLOB]);
        assert_request_error(
            &request.prepare_data_source(2).map(|_| ()),
            "statement digest",
        );
    }

    #[test]
    fn rejects_invalid_blob_count_and_width() {
        let mut request = request();
        let original_blob = request.original_blobs[0].clone();
        request.original_blobs.clear();
        assert_request_error(&request.validate(2), "blob count");

        request.original_blobs = vec![original_blob.clone(); 7];
        request.statement.blob_hashes = vec![ZERO_BLOB_HASH; 7];
        request.expected_statement_hash = request.statement.as_statement().try_digest().unwrap();
        assert_request_error(&request.validate(2), "blob count");

        request.original_blobs = vec![original_blob.clone()];
        assert_request_error(&request.validate(2), "blob count");
        request.statement.blob_hashes = vec![ZERO_BLOB_HASH];
        request.expected_statement_hash = request.statement.as_statement().try_digest().unwrap();
        for width in [BYTES_PER_BLOB - 1, BYTES_PER_BLOB + 1] {
            request.original_blobs[0] = Bytes::from(vec![0; width]);
            assert_request_error(&request.validate(2), "blob width");
        }
    }

    #[test]
    fn prepares_original_blobs_and_their_proofs() {
        let mut request = request();
        let mut second_blob = vec![0; BYTES_PER_BLOB];
        second_blob[31] = 1;
        let second_commitment = blob_to_commitment(&second_blob).unwrap();
        request.original_blobs.push(second_blob.into());
        request
            .statement
            .blob_hashes
            .push(commitment_to_version_hash(&second_commitment));
        request.expected_statement_hash = request.statement.as_statement().try_digest().unwrap();

        let source = request.prepare_data_source(2).unwrap();
        assert!(!source.is_forced_inclusion);
        assert_eq!(source.tx_data_from_calldata, [] as [u8; 0]);
        assert_eq!(source.tx_data_from_blob.len(), 2);
        assert_eq!(source.blob_commitments.len(), 2);
        assert_eq!(source.blob_proofs.len(), 2);
        for (index, blob) in source.tx_data_from_blob.iter().enumerate() {
            let commitment: &KzgCommitmentBytes = source.blob_commitments[index]
                .as_slice()
                .try_into()
                .unwrap();
            let proof: &KzgCommitmentBytes =
                source.blob_proofs[index].as_slice().try_into().unwrap();
            assert_eq!(blob.as_slice(), request.original_blobs[index].as_ref());
            assert_eq!(
                commitment_to_version_hash(commitment),
                request.statement.blob_hashes[index]
            );
            verify_blob_proof_of_equivalence(blob, commitment, proof).unwrap();
        }

        request.original_blobs.swap(0, 1);
        assert!(matches!(
            request.prepare_data_source(2),
            Err(RaikoError::InvalidBlobOption(reason)) if reason.contains("versioned hash")
        ));
    }

    #[test]
    fn rejects_changed_blob_with_unchanged_statement() {
        let mut request = request();
        let mut replacement = vec![0; BYTES_PER_BLOB];
        replacement[31] = 1;
        request.original_blobs[0] = replacement.into();
        assert!(matches!(
            request.prepare_data_source(2),
            Err(RaikoError::InvalidBlobOption(reason)) if reason.contains("versioned hash")
        ));
    }

    #[test]
    fn rejects_wrong_schema() {
        let mut request = request();
        request.schema = "raiko2-etna-request-v1".to_owned();
        assert_request_error(&request.validate(2), "schema");
    }

    #[test]
    fn rejects_unknown_fields_including_duplicate_range_information() {
        let mut json = serde_json::to_value(request()).unwrap();
        assert!(serde_json::from_value::<EtnaHostRequest>(json.clone()).is_ok());
        json["parent_height"] = serde_json::json!("0x4d2");
        assert!(serde_json::from_value::<EtnaHostRequest>(json).is_err());
    }
}
