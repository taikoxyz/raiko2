//! Fixed Fulu types used solely to construct host-side untrusted witnesses.
//! Consensus-specs `8e7f4dc7128ac850299599a548dcd06a1ca0a8cd` beacon-chain
//! declarations through Fulu, with that revision's mainnet preset SSZ limits.
//! Deployment config is checked separately; types never come from RPC metadata.
use super::ssz::Type;

pub(super) static BEACON_STATE: Type = Type::Container(&[
    ("genesis_time", &UINT64),
    ("genesis_validators_root", &BYTES32),
    ("slot", &UINT64),
    ("fork", &FORK),
    ("latest_block_header", &BEACON_BLOCK_HEADER),
    ("block_roots", &BLOCK_ROOTS),
    ("state_roots", &STATE_ROOTS),
    ("historical_roots", &HISTORICAL_ROOTS),
    ("eth1_data", &ETH1_DATA),
    ("eth1_data_votes", &ETH1_DATA_VOTES),
    ("eth1_deposit_index", &UINT64),
    ("validators", &VALIDATORS),
    ("balances", &BALANCES),
    ("randao_mixes", &RANDAO_MIXES),
    ("slashings", &SLASHINGS),
    ("previous_epoch_participation", &EPOCH_PARTICIPATION),
    ("current_epoch_participation", &EPOCH_PARTICIPATION),
    ("justification_bits", &JUSTIFICATION_BITS),
    ("previous_justified_checkpoint", &CHECKPOINT),
    ("current_justified_checkpoint", &CHECKPOINT),
    ("finalized_checkpoint", &CHECKPOINT),
    ("inactivity_scores", &INACTIVITY_SCORES),
    ("current_sync_committee", &SYNC_COMMITTEE),
    ("next_sync_committee", &SYNC_COMMITTEE),
    ("latest_execution_payload_header", &EXECUTION_PAYLOAD_HEADER),
    ("next_withdrawal_index", &UINT64),
    ("next_withdrawal_validator_index", &UINT64),
    ("historical_summaries", &HISTORICAL_SUMMARIES),
    ("deposit_requests_start_index", &UINT64),
    ("deposit_balance_to_consume", &UINT64),
    ("exit_balance_to_consume", &UINT64),
    ("earliest_exit_epoch", &UINT64),
    ("consolidation_balance_to_consume", &UINT64),
    ("earliest_consolidation_epoch", &UINT64),
    ("pending_deposits", &PENDING_DEPOSITS),
    ("pending_partial_withdrawals", &PENDING_PARTIAL_WITHDRAWALS),
    ("pending_consolidations", &PENDING_CONSOLIDATIONS),
    ("proposer_lookahead", &PROPOSER_LOOKAHEAD),
]);
static UINT64: Type = Type::UInt(8);
static BYTES32: Type = Type::Bytes(32);
pub(super) static FORK: Type = Type::Container(&[
    ("previous_version", &BYTES4),
    ("current_version", &BYTES4),
    ("epoch", &UINT64),
]);
static BYTES4: Type = Type::Bytes(4);
pub(super) static BEACON_BLOCK_HEADER: Type = Type::Container(&[
    ("slot", &UINT64),
    ("proposer_index", &UINT64),
    ("parent_root", &BYTES32),
    ("state_root", &BYTES32),
    ("body_root", &BYTES32),
]);
static BLOCK_ROOTS: Type = Type::Vector(&BYTES32, 8192);
static STATE_ROOTS: Type = Type::Vector(&BYTES32, 8192);
static HISTORICAL_ROOTS: Type = Type::List(&BYTES32, 16_777_216);
static ETH1_DATA: Type = Type::Container(&[
    ("deposit_root", &BYTES32),
    ("deposit_count", &UINT64),
    ("block_hash", &BYTES32),
]);
static ETH1_DATA_VOTES: Type = Type::List(&ETH1_DATA, 2048);
static VALIDATORS: Type = Type::List(&VALIDATOR, 1_099_511_627_776);
static VALIDATOR: Type = Type::Container(&[
    ("pubkey", &BYTES48),
    ("withdrawal_credentials", &BYTES32),
    ("effective_balance", &UINT64),
    ("slashed", &BOOLEAN),
    ("activation_eligibility_epoch", &UINT64),
    ("activation_epoch", &UINT64),
    ("exit_epoch", &UINT64),
    ("withdrawable_epoch", &UINT64),
]);
static BYTES48: Type = Type::Bytes(48);
static BOOLEAN: Type = Type::Bool;
static BALANCES: Type = Type::List(&UINT64, 1_099_511_627_776);
static RANDAO_MIXES: Type = Type::Vector(&BYTES32, 65_536);
static SLASHINGS: Type = Type::Vector(&UINT64, 8192);
static EPOCH_PARTICIPATION: Type = Type::List(&UINT8, 1_099_511_627_776);
static UINT8: Type = Type::UInt(1);
static JUSTIFICATION_BITS: Type = Type::BitVector(4);
static CHECKPOINT: Type = Type::Container(&[("epoch", &UINT64), ("root", &BYTES32)]);
static INACTIVITY_SCORES: Type = Type::List(&UINT64, 1_099_511_627_776);
static SYNC_COMMITTEE: Type = Type::Container(&[
    ("pubkeys", &SYNC_COMMITTEE_PUBKEYS),
    ("aggregate_pubkey", &BYTES48),
]);
static SYNC_COMMITTEE_PUBKEYS: Type = Type::Vector(&BYTES48, 512);
static EXECUTION_PAYLOAD_HEADER: Type = Type::Container(&[
    ("parent_hash", &BYTES32),
    ("fee_recipient", &EXECUTION_ADDRESS),
    ("state_root", &BYTES32),
    ("receipts_root", &BYTES32),
    ("logs_bloom", &LOGS_BLOOM),
    ("prev_randao", &BYTES32),
    ("block_number", &UINT64),
    ("gas_limit", &UINT64),
    ("gas_used", &UINT64),
    ("timestamp", &UINT64),
    ("extra_data", &EXTRA_DATA),
    ("base_fee_per_gas", &UINT256),
    ("block_hash", &BYTES32),
    ("transactions_root", &BYTES32),
    ("withdrawals_root", &BYTES32),
    ("blob_gas_used", &UINT64),
    ("excess_blob_gas", &UINT64),
]);
static EXECUTION_ADDRESS: Type = Type::Bytes(20);
static LOGS_BLOOM: Type = Type::Bytes(256);
static EXTRA_DATA: Type = Type::ByteList(32);
static UINT256: Type = Type::UInt(32);
static HISTORICAL_SUMMARIES: Type = Type::List(&HISTORICAL_SUMMARY, 16_777_216);
static HISTORICAL_SUMMARY: Type = Type::Container(&[
    ("block_summary_root", &BYTES32),
    ("state_summary_root", &BYTES32),
]);
static PENDING_DEPOSITS: Type = Type::List(&PENDING_DEPOSIT, 134_217_728);
static PENDING_DEPOSIT: Type = Type::Container(&[
    ("pubkey", &BYTES48),
    ("withdrawal_credentials", &BYTES32),
    ("amount", &UINT64),
    ("signature", &BYTES96),
    ("slot", &UINT64),
]);
static BYTES96: Type = Type::Bytes(96);
static PENDING_PARTIAL_WITHDRAWALS: Type = Type::List(&PENDING_PARTIAL_WITHDRAWAL, 134_217_728);
static PENDING_PARTIAL_WITHDRAWAL: Type = Type::Container(&[
    ("validator_index", &UINT64),
    ("amount", &UINT64),
    ("withdrawable_epoch", &UINT64),
]);
static PENDING_CONSOLIDATIONS: Type = Type::List(&PENDING_CONSOLIDATION, 262_144);
static PENDING_CONSOLIDATION: Type =
    Type::Container(&[("source_index", &UINT64), ("target_index", &UINT64)]);
static PROPOSER_LOOKAHEAD: Type = Type::Vector(&UINT64, 64);
pub(super) static BEACON_BLOCK: Type = Type::Container(&[
    ("slot", &UINT64),
    ("proposer_index", &UINT64),
    ("parent_root", &BYTES32),
    ("state_root", &BYTES32),
    ("body", &BEACON_BLOCK_BODY),
]);
pub(super) static BEACON_BLOCK_BODY: Type = Type::Container(&[
    ("randao_reveal", &BYTES96),
    ("eth1_data", &ETH1_DATA),
    ("graffiti", &BYTES32),
    ("proposer_slashings", &PROPOSER_SLASHINGS),
    ("attester_slashings", &ATTESTER_SLASHINGS),
    ("attestations", &ATTESTATIONS),
    ("deposits", &DEPOSITS),
    ("voluntary_exits", &VOLUNTARY_EXITS),
    ("sync_aggregate", &SYNC_AGGREGATE),
    ("execution_payload", &EXECUTION_PAYLOAD),
    ("bls_to_execution_changes", &BLSTO_EXECUTION_CHANGES),
    ("blob_kzg_commitments", &BLOB_KZGCOMMITMENTS),
    ("execution_requests", &EXECUTION_REQUESTS),
]);
static PROPOSER_SLASHINGS: Type = Type::List(&PROPOSER_SLASHING, 16);
static PROPOSER_SLASHING: Type = Type::Container(&[
    ("signed_header_1", &SIGNED_BEACON_BLOCK_HEADER),
    ("signed_header_2", &SIGNED_BEACON_BLOCK_HEADER),
]);
static SIGNED_BEACON_BLOCK_HEADER: Type =
    Type::Container(&[("message", &BEACON_BLOCK_HEADER), ("signature", &BYTES96)]);
static ATTESTER_SLASHINGS: Type = Type::List(&ATTESTER_SLASHING, 1);
static ATTESTER_SLASHING: Type = Type::Container(&[
    ("attestation_1", &INDEXED_ATTESTATION),
    ("attestation_2", &INDEXED_ATTESTATION),
]);
static INDEXED_ATTESTATION: Type = Type::Container(&[
    ("attesting_indices", &ATTESTING_INDICES),
    ("data", &ATTESTATION_DATA),
    ("signature", &BYTES96),
]);
static ATTESTING_INDICES: Type = Type::List(&UINT64, 131_072);
static ATTESTATION_DATA: Type = Type::Container(&[
    ("slot", &UINT64),
    ("index", &UINT64),
    ("beacon_block_root", &BYTES32),
    ("source", &CHECKPOINT),
    ("target", &CHECKPOINT),
]);
static ATTESTATIONS: Type = Type::List(&ATTESTATION, 8);
static ATTESTATION: Type = Type::Container(&[
    ("aggregation_bits", &AGGREGATION_BITS),
    ("data", &ATTESTATION_DATA),
    ("signature", &BYTES96),
    ("committee_bits", &COMMITTEE_BITS),
]);
static AGGREGATION_BITS: Type = Type::BitList(131_072);
static COMMITTEE_BITS: Type = Type::BitVector(64);
static DEPOSITS: Type = Type::List(&DEPOSIT, 16);
static DEPOSIT: Type = Type::Container(&[("proof", &DEPOSIT_PROOF), ("data", &DEPOSIT_DATA)]);
static DEPOSIT_PROOF: Type = Type::Vector(&BYTES32, 33);
static DEPOSIT_DATA: Type = Type::Container(&[
    ("pubkey", &BYTES48),
    ("withdrawal_credentials", &BYTES32),
    ("amount", &UINT64),
    ("signature", &BYTES96),
]);
static VOLUNTARY_EXITS: Type = Type::List(&SIGNED_VOLUNTARY_EXIT, 16);
static SIGNED_VOLUNTARY_EXIT: Type =
    Type::Container(&[("message", &VOLUNTARY_EXIT), ("signature", &BYTES96)]);
static VOLUNTARY_EXIT: Type = Type::Container(&[("epoch", &UINT64), ("validator_index", &UINT64)]);
static SYNC_AGGREGATE: Type = Type::Container(&[
    ("sync_committee_bits", &SYNC_COMMITTEE_BITS),
    ("sync_committee_signature", &BYTES96),
]);
static SYNC_COMMITTEE_BITS: Type = Type::BitVector(512);
pub(super) static EXECUTION_PAYLOAD: Type = Type::Container(&[
    ("parent_hash", &BYTES32),
    ("fee_recipient", &EXECUTION_ADDRESS),
    ("state_root", &BYTES32),
    ("receipts_root", &BYTES32),
    ("logs_bloom", &LOGS_BLOOM),
    ("prev_randao", &BYTES32),
    ("block_number", &UINT64),
    ("gas_limit", &UINT64),
    ("gas_used", &UINT64),
    ("timestamp", &UINT64),
    ("extra_data", &EXTRA_DATA),
    ("base_fee_per_gas", &UINT256),
    ("block_hash", &BYTES32),
    ("transactions", &TRANSACTIONS),
    ("withdrawals", &WITHDRAWALS),
    ("blob_gas_used", &UINT64),
    ("excess_blob_gas", &UINT64),
]);
static TRANSACTIONS: Type = Type::List(&TRANSACTION, 1_048_576);
static TRANSACTION: Type = Type::ByteList(1_073_741_824);
static WITHDRAWALS: Type = Type::List(&WITHDRAWAL, 16);
static WITHDRAWAL: Type = Type::Container(&[
    ("index", &UINT64),
    ("validator_index", &UINT64),
    ("address", &EXECUTION_ADDRESS),
    ("amount", &UINT64),
]);
static BLSTO_EXECUTION_CHANGES: Type = Type::List(&SIGNED_BLSTO_EXECUTION_CHANGE, 16);
static SIGNED_BLSTO_EXECUTION_CHANGE: Type = Type::Container(&[
    ("message", &BLSTO_EXECUTION_CHANGE),
    ("signature", &BYTES96),
]);
static BLSTO_EXECUTION_CHANGE: Type = Type::Container(&[
    ("validator_index", &UINT64),
    ("from_bls_pubkey", &BYTES48),
    ("to_execution_address", &EXECUTION_ADDRESS),
]);
static BLOB_KZGCOMMITMENTS: Type = Type::List(&BYTES48, 4096);
static EXECUTION_REQUESTS: Type = Type::Container(&[
    ("deposits", &DEPOSIT_REQUESTS),
    ("withdrawals", &WITHDRAWAL_REQUESTS),
    ("consolidations", &CONSOLIDATION_REQUESTS),
]);
static DEPOSIT_REQUESTS: Type = Type::List(&DEPOSIT_REQUEST, 8192);
static DEPOSIT_REQUEST: Type = Type::Container(&[
    ("pubkey", &BYTES48),
    ("withdrawal_credentials", &BYTES32),
    ("amount", &UINT64),
    ("signature", &BYTES96),
    ("index", &UINT64),
]);
static WITHDRAWAL_REQUESTS: Type = Type::List(&WITHDRAWAL_REQUEST, 16);
static WITHDRAWAL_REQUEST: Type = Type::Container(&[
    ("source_address", &EXECUTION_ADDRESS),
    ("validator_pubkey", &BYTES48),
    ("amount", &UINT64),
]);
static CONSOLIDATION_REQUESTS: Type = Type::List(&CONSOLIDATION_REQUEST, 2);
static CONSOLIDATION_REQUEST: Type = Type::Container(&[
    ("source_address", &EXECUTION_ADDRESS),
    ("source_pubkey", &BYTES48),
    ("target_pubkey", &BYTES48),
]);
