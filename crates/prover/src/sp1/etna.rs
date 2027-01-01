//! Etna range proofs and the wrapper that the landing contract verifies.

use super::{
    LocalSp1Client, LocalSp1Target, ProverMode, Sp1Config, Sp1ProgramSetup, Sp1ProofError,
    Sp1Prover, Sp1RequestContext, Sp1Response, blocking_sp1_join_error, build_network_prover,
    encode_sp1_aggregation_proof_payload, finished_sp1_proof, load_sp1_checkpoint, load_sp1_resume,
    prove_program_with_client, request_network_proof, sent_sp1_config,
    sp1_image_id_words_from_uuid, sp1_vk_digest, verify_network_aggregation_proof,
    with_sp1_network_metadata, write_compressed_subproofs,
};
use crate::{
    EtnaProveError, ProverProgressObserver,
    remote_prover::{Raiko2EtnaRequest, etna_encoding_error},
};
use alloy_primitives::{Address, B256};
use raiko2_pipeline::{ProofStage, forks::etna::Sp1EtnaBackend};
use raiko2_primitives::{AggregationGuestInput, Proof, ProverConfig, RaikoError, RaikoResult};
use raiko2_primitives_shasta::instance::sp1_contract_block_program_id;
use raiko2_protocol_shasta::libhash::{hash_public_input, hash_two_values};
use sp1_sdk::{HashableKey, NetworkProver, Prover as _, SP1ProofWithPublicValues, SP1Stdin};
use std::{sync::Arc, time::Duration};

const RANGE_COLLECT_TIMEOUT: Duration = Duration::from_secs(300);

/// The journal that the range program commits for one statement.
pub(crate) fn range_input(statement_hash: B256, l2_chain_id: u64, verifier: Address) -> B256 {
    hash_public_input(statement_hash, l2_chain_id, verifier, Address::ZERO)
}

/// Range program stdin and the journal that program must commit.
pub struct EncodedSp1Range {
    stdin: Vec<u8>,
    range_pi: B256,
}

impl EncodedSp1Range {
    pub(crate) fn new(request: Raiko2EtnaRequest) -> RaikoResult<Self> {
        let payload = &request.payload;
        let chain_id = u64::try_from(payload.input.range.statement.l2_chain_id).map_err(|_| {
            RaikoError::InvalidRequestConfig("Etna L2 chain ID exceeds uint64".to_owned())
        })?;
        if payload.verifier_address.is_zero() {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna SP1 verifier address must be nonzero".to_owned(),
            ));
        }
        let range_pi = range_input(
            payload.expected_statement_hash,
            chain_id,
            payload.verifier_address,
        );
        let stdin = request
            .encode_sp1()
            .map_err(|error| etna_encoding_error(&error, RaikoError::InvalidRequestConfig))?;
        Ok(Self { stdin, range_pi })
    }
}

/// Proves Etna ranges and wraps each one into the proof that lands on L1.
#[derive(Clone)]
pub struct Sp1EtnaProver {
    prover: Sp1Prover,
    range: Arc<Sp1ProgramSetup>,
    wrapper: Arc<Sp1ProgramSetup>,
}

impl Sp1EtnaProver {
    /// # Errors
    ///
    /// Returns an error if a program or its verifying key cannot be loaded.
    pub fn new(config: Sp1Config, backend: &Sp1EtnaBackend) -> RaikoResult<Self> {
        let prover = Sp1Prover::new_with_backend(config, backend)?;
        Ok(Self {
            range: prover.setup_for_stage(backend, ProofStage::Proposal)?,
            wrapper: prover.setup_for_stage(backend, ProofStage::Aggregation)?,
            prover,
        })
    }

    /// Verifying key hashes of the range program and the wrapper.
    #[must_use]
    pub fn program_hashes(&self) -> [B256; 2] {
        [&self.range, &self.wrapper].map(|setup| setup.vk.hash_bytes().into())
    }

    pub(crate) async fn prove_range(
        &self,
        input: EncodedSp1Range,
        config: &ProverConfig,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<Proof, EtnaProveError> {
        let config = self.prover.resolve_config_for_request(
            config,
            Sp1RequestContext::ProposalBatch { aggregate: true },
        )?;
        let mut stdin = SP1Stdin::new();
        stdin.write_vec(input.stdin);
        let (proof, extra_data) = self
            .prove_stage(ProofStage::Proposal, stdin, &config, observer)
            .await?;
        self.range_response(proof, input.range_pi, extra_data)
    }

    /// Returns the proof of a paid range that the network already finished.
    ///
    /// The range was sent only after native validation, and the task identity pins its job, policy
    /// and program, so its proof needs no new witnesses. A final refusal needs none either. Any
    /// other answer leaves the range to the normal stages, which resume the same request.
    pub(crate) async fn finished_range(
        &self,
        range_pi: B256,
        config: &ProverConfig,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<Option<Proof>, EtnaProveError> {
        // The SDK downloads a finished proof without a time limit of its own.
        let collect = self.collect_range(range_pi, config, observer);
        let collected = tokio::time::timeout(RANGE_COLLECT_TIMEOUT, collect)
            .await
            .unwrap_or_else(|elapsed| Err(RaikoError::Guest(elapsed.to_string()).into()));
        keep_final_answer(collected)
    }

    async fn collect_range(
        &self,
        range_pi: B256,
        config: &ProverConfig,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<Option<Proof>, EtnaProveError> {
        let config = self.prover.resolve_config_for_request(
            config,
            Sp1RequestContext::ProposalBatch { aggregate: true },
        )?;
        if config.prover != ProverMode::Network {
            return Ok(None);
        }
        let stage = ProofStage::Proposal;
        let checkpoint = load_sp1_checkpoint(observer.as_ref()).await?;
        let (_, _, stored) =
            load_sp1_resume(checkpoint, &config).map_err(|error| etna_proof_error(stage, error))?;
        let Some(stored) = stored else {
            return Ok(None);
        };
        let request_id = &stored.provider_request_id;
        let guest_error = |error: String| RaikoError::Guest(format!("{request_id}: {error}"));
        let id = request_id
            .parse()
            .map_err(|error| guest_error(format!("invalid request id: {error}")))?;
        let client = build_network_prover(&config).await?;
        let (status, proof) = client
            .get_proof_status(id)
            .await
            .map_err(|error| guest_error(error.to_string()))?;
        let finished = finished_sp1_proof(&status, proof, stage_name(stage))
            .map_err(|error| etna_proof_error(stage, error))?;
        let Some(proof) = finished else {
            return Ok(None);
        };
        let proof = self.verify_range(client, proof).await?;
        let sent = sent_sp1_config(&config, Some(&stored));
        let extra_data = with_sp1_network_metadata(None, request_id.clone(), &sent)?;
        tracing::info!(request_id, "Collected a finished SP1 Etna range");
        self.range_response(proof, range_pi, extra_data).map(Some)
    }

    /// The contract cannot check a compressed proof, and the wrapper costs money.
    async fn verify_range(
        &self,
        client: NetworkProver,
        proof: SP1ProofWithPublicValues,
    ) -> RaikoResult<SP1ProofWithPublicValues> {
        let name = stage_name(ProofStage::Proposal);
        let setup = Arc::clone(&self.range);
        tokio::task::spawn_blocking(move || {
            client
                .verify(&proof, &setup.vk, None)
                .map(|()| proof)
                .map_err(|error| {
                    RaikoError::Guest(format!("SP1 {name} proof verification failed: {error}"))
                })
        })
        .await
        .map_err(|error| blocking_sp1_join_error(name, &error))?
    }

    fn range_response(
        &self,
        proof: SP1ProofWithPublicValues,
        range_pi: B256,
        extra_data: Option<serde_json::Value>,
    ) -> Result<Proof, EtnaProveError> {
        ensure_journal(ProofStage::Proposal, &proof, range_pi)?;
        let vk = &self.range.vk;
        Ok(Sp1Response {
            proof: None,
            vkey_hash: Some(sp1_vk_digest(vk)),
            input: range_pi,
            sp1_proof: Some(proof),
            vkey: Some(vk.clone()),
            extra_data,
        }
        .into())
    }

    pub(crate) async fn wrap_range(
        &self,
        input: AggregationGuestInput,
        config: &ProverConfig,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<Proof, EtnaProveError> {
        let config = self
            .prover
            .resolve_config_for_request(config, Sp1RequestContext::Aggregation)?;
        let (range_vk, wrapper_vk) = (&self.range.vk, &self.wrapper.vk);
        let [range] = input.proofs.as_slice() else {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna wrapper requires exactly one range proof".to_owned(),
            )
            .into());
        };
        let image_id = range_vk.hash_u32();
        if range.uuid.as_deref().map(sp1_image_id_words_from_uuid) != Some(Ok(image_id)) {
            return Err(RaikoError::InvalidRequestConfig(
                "Etna range proof belongs to another SP1 program".to_owned(),
            )
            .into());
        }
        let range_pi = range.input.ok_or_else(|| {
            RaikoError::InvalidRequestConfig("Etna range proof has no public input".to_owned())
        })?;

        let (mut stdin, aggregation_pi) = wrapper_statement(image_id, range_pi);
        write_compressed_subproofs(&mut stdin, &input.proofs, range_vk)?;
        let (proof, extra_data) = self
            .prove_stage(ProofStage::Aggregation, stdin, &config, observer)
            .await?;
        ensure_journal(ProofStage::Aggregation, &proof, aggregation_pi)?;
        Ok(Sp1Response {
            proof: encode_sp1_aggregation_proof_payload(&proof, wrapper_vk, range_vk),
            vkey_hash: Some(sp1_vk_digest(wrapper_vk)),
            input: aggregation_pi,
            sp1_proof: Some(proof),
            vkey: Some(wrapper_vk.clone()),
            extra_data,
        }
        .into())
    }

    async fn prove_stage(
        &self,
        stage: ProofStage,
        stdin: SP1Stdin,
        config: &Sp1Config,
        observer: Option<Arc<dyn ProverProgressObserver>>,
    ) -> Result<(SP1ProofWithPublicValues, Option<serde_json::Value>), EtnaProveError> {
        let setup = Arc::clone(match stage {
            ProofStage::Proposal => &self.range,
            ProofStage::Aggregation => &self.wrapper,
        });
        let name = stage_name(stage);
        let proof_mode = config.recursion.into();
        if config.prover != ProverMode::Network {
            let target = LocalSp1Target {
                // The wrapper input has a fixed size, so a timeout means that the GPU hung. A
                // repost has the same input and would fail until the process restarts.
                retry_cuda_timeouts: stage == ProofStage::Aggregation,
                ..LocalSp1Target::from_config(config)
            };
            let (cycle_limit, verify) = (config.cycle_limit, config.verify);
            let proof = tokio::task::spawn_blocking(move || {
                let client = LocalSp1Client::for_proving(target)?;
                prove_program_with_client(
                    &client,
                    &setup,
                    stdin,
                    proof_mode,
                    cycle_limit,
                    verify,
                    name,
                )
            })
            .await
            .map_err(|error| blocking_sp1_join_error(name, &error))?
            .map_err(|error| etna_proof_error(stage, error))?;
            return Ok((proof, None));
        }

        let client = build_network_prover(config).await?;
        let status_tracker = self.prover.network_status_tracker(config, &client)?;
        let result = request_network_proof(
            &client,
            &status_tracker,
            &self.prover.network_status_registry,
            &setup.pk,
            stdin,
            proof_mode,
            config,
            observer,
            name,
        )
        .await
        .map_err(|error| etna_proof_error(stage, error))?;
        let proof = match stage {
            ProofStage::Proposal => self.verify_range(client, result.proof).await?,
            ProofStage::Aggregation => {
                if config.verify {
                    verify_network_aggregation_proof(&result.config, &result.proof, &setup.vk)
                        .await?;
                }
                result.proof
            }
        };
        Ok((
            proof,
            with_sp1_network_metadata(None, result.request_id, &result.config)?,
        ))
    }
}

/// Wrapper stdin without its range proof, and the journal that the wrapper must commit.
fn wrapper_statement(image_id: [u32; 8], range_pi: B256) -> (SP1Stdin, B256) {
    let mut stdin = SP1Stdin::new();
    stdin.write(&(image_id, range_pi.0));
    (
        stdin,
        hash_two_values(sp1_contract_block_program_id(&image_id), range_pi),
    )
}

const fn stage_name(stage: ProofStage) -> &'static str {
    match stage {
        ProofStage::Proposal => "Etna range",
        ProofStage::Aggregation => "Etna wrapper",
    }
}

fn ensure_journal(
    stage: ProofStage,
    proof: &SP1ProofWithPublicValues,
    expected: B256,
) -> RaikoResult<()> {
    let journal = proof.public_values.as_slice();
    if journal != expected.as_slice() {
        return Err(RaikoError::Guest(format!(
            "SP1 {} public values mismatch: expected {expected}, got 0x{}",
            stage_name(stage),
            alloy_primitives::hex::encode(journal)
        )));
    }
    Ok(())
}

/// Only a proof, a dead request or a range that is too large settles a collection.
fn keep_final_answer(
    collected: Result<Option<Proof>, EtnaProveError>,
) -> Result<Option<Proof>, EtnaProveError> {
    match collected {
        Err(EtnaProveError::Other(error)) if !matches!(error, RaikoError::EtnaResourceLimit(_)) => {
            tracing::warn!(%error, "could not collect a paid Etna range before preflight");
            Ok(None)
        }
        settled => settled,
    }
}

/// A smaller range can fix an unexecutable range program. It cannot fix the wrapper, whose input
/// has a fixed size, so that request is only useless.
fn etna_proof_error(stage: ProofStage, error: Sp1ProofError) -> EtnaProveError {
    match (stage, error) {
        (ProofStage::Proposal, Sp1ProofError::Unexecutable(message)) => {
            RaikoError::EtnaResourceLimit(message).into()
        }
        (_, Sp1ProofError::Abandoned(message) | Sp1ProofError::Unexecutable(message)) => {
            EtnaProveError::SubmissionAbandoned(message)
        }
        (_, Sp1ProofError::Other(error)) => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Prover as _,
        etna::EtnaProver,
        sp1::{
            ProverMode, cuda_support::LocalProveError, local_sp1_failure, sp1_network_failure,
            sp1_vk_uuid,
        },
    };
    use raiko2_pipeline::{NativeBackend, forks::etna::load_sp1_etna_backend};
    use sp1_sdk::{
        ProvingKey as _, SP1ProofMode,
        blocking::{Prover as _, ProverClient},
    };

    const VERIFIER: Address = Address::repeat_byte(0x99);

    fn prover(prover: ProverMode) -> Sp1EtnaProver {
        let config = Sp1Config {
            prover,
            ..Default::default()
        };
        Sp1EtnaProver::new(config, &load_sp1_etna_backend().unwrap()).unwrap()
    }

    fn wrapper_input(proofs: Vec<Proof>) -> AggregationGuestInput {
        AggregationGuestInput { proofs }
    }

    async fn wrap_error(prover: &Sp1EtnaProver, proofs: Vec<Proof>) -> String {
        prover
            .wrap_range(wrapper_input(proofs), &ProverConfig::default(), None)
            .await
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn wrong_journal_is_refused_for_both_stages() {
        let prover = prover(ProverMode::Mock);
        let expected = B256::repeat_byte(1);
        for (stage, setup, mode, name) in [
            (
                ProofStage::Proposal,
                &prover.range,
                SP1ProofMode::Compressed,
                "Etna range",
            ),
            (
                ProofStage::Aggregation,
                &prover.wrapper,
                SP1ProofMode::Plonk,
                "Etna wrapper",
            ),
        ] {
            let proof = |journal: &[u8]| {
                SP1ProofWithPublicValues::create_mock_proof(
                    &setup.vk,
                    sp1_sdk::SP1PublicValues::from(journal),
                    mode,
                    "test",
                )
            };
            ensure_journal(stage, &proof(expected.as_slice()), expected).unwrap();
            let long = [expected.as_slice(), &[0]].concat();
            for journal in [B256::repeat_byte(2).as_slice(), &[], &long] {
                let error = ensure_journal(stage, &proof(journal), expected).unwrap_err();
                assert!(matches!(error, RaikoError::Guest(_)), "{error}");
                assert!(error.to_string().contains(name), "{error}");
            }
        }
    }

    #[test]
    fn wrapper_program_commits_the_expected_public_input() {
        let prover = prover(ProverMode::Mock);
        let (stdin, aggregation_pi) =
            wrapper_statement(prover.range.vk.hash_u32(), B256::repeat_byte(5));
        let (journal, _) = ProverClient::builder()
            .mock()
            .build()
            .execute(prover.wrapper.pk.elf().clone(), stdin)
            .deferred_proof_verification(false)
            .run()
            .unwrap();
        assert_eq!(journal.as_slice(), aggregation_pi.as_slice());
    }

    #[tokio::test]
    async fn wrapper_accepts_only_one_range_of_the_configured_program() {
        let prover = prover(ProverMode::Mock);
        let range = Proof {
            input: Some(B256::repeat_byte(1)),
            uuid: Some(sp1_vk_uuid(&prover.range.vk)),
            ..Default::default()
        };
        assert!(wrap_error(&prover, vec![]).await.contains("exactly one"));
        let pair = vec![range.clone(), range.clone()];
        assert!(wrap_error(&prover, pair).await.contains("exactly one"));
        for uuid in [None, Some(sp1_vk_uuid(&prover.wrapper.vk))] {
            let foreign = Proof {
                uuid,
                ..range.clone()
            };
            let error = wrap_error(&prover, vec![foreign]).await;
            assert!(error.contains("another SP1 program"), "{error}");
        }
        let unbound = Proof {
            input: None,
            ..range
        };
        let error = wrap_error(&prover, vec![unbound]).await;
        assert!(error.contains("no public input"), "{error}");
    }

    #[tokio::test]
    async fn only_the_typed_wrapper_call_reaches_the_wrapper() {
        let config = ProverConfig::default();
        let etna = EtnaProver::Sp1(prover(ProverMode::Mock));
        let wrapped = etna.wrap_etna_range(wrapper_input(vec![]), &config, None);
        let error = wrapped.await.unwrap_err().to_string();
        assert!(error.contains("exactly one"), "{error}");
        let aggregated = etna.aggregate(wrapper_input(vec![]), &config, &NativeBackend);
        let error = aggregated.await.unwrap_err().to_string();
        assert!(error.contains("aggregation is unsupported"), "{error}");
    }

    #[tokio::test]
    async fn range_without_a_stored_request_is_left_to_the_normal_stages() {
        for mode in [ProverMode::Local, ProverMode::Mock, ProverMode::Network] {
            let found = prover(mode)
                .collect_range(B256::repeat_byte(1), &ProverConfig::default(), None)
                .await;
            assert!(found.unwrap().is_none());
        }
    }

    #[test]
    fn only_final_answers_settle_a_collection() {
        let limit = || RaikoError::EtnaResourceLimit("gas".to_owned()).into();
        let dead = || EtnaProveError::SubmissionAbandoned("gone".to_owned());
        assert!(keep_final_answer(Ok(Some(Proof::default()))).is_ok_and(|proof| proof.is_some()));
        assert!(keep_final_answer(Err(limit())).is_err());
        assert!(keep_final_answer(Err(dead())).is_err());
        let unsure = Err(RaikoError::Guest("rpc down".to_owned()).into());
        assert!(keep_final_answer(unsure).is_ok_and(|proof| proof.is_none()));
    }

    #[test]
    fn local_limits_ask_for_a_smaller_range() {
        let failure = |error| local_sp1_failure(error, stage_name(ProofStage::Proposal));
        for (error, limit) in [
            (LocalProveError::TooLarge("cycles".to_owned()), true),
            (LocalProveError::Other("device".to_owned()), false),
        ] {
            let error = etna_proof_error(ProofStage::Proposal, failure(error));
            assert_eq!(
                matches!(
                    error,
                    EtnaProveError::Other(RaikoError::EtnaResourceLimit(_))
                ),
                limit,
                "{error}"
            );
        }
        // Shasta keeps its text.
        let shasta = local_sp1_failure(LocalProveError::TooLarge("cycles".to_owned()), "proposal");
        assert_eq!(
            RaikoError::from(shasta).to_string(),
            "There was an error with a guest prover: SP1 proposal proof generation failed: cycles"
        );
    }

    #[test]
    fn network_failures_are_classified_for_both_stages() {
        use super::super::Sp1TerminalOutcome::{TimedOut, Unexecutable};
        let classify = |stage, error| etna_proof_error(stage, error);
        let unexecutable = || sp1_network_failure(Some(Unexecutable), "Etna", "no gas");
        let abandoned = || Sp1ProofError::Abandoned("exhausted".to_owned());

        let error = classify(ProofStage::Proposal, unexecutable());
        assert!(
            matches!(
                error,
                EtnaProveError::Other(RaikoError::EtnaResourceLimit(_))
            ),
            "{error}"
        );
        for error in [
            classify(ProofStage::Aggregation, unexecutable()),
            classify(ProofStage::Proposal, abandoned()),
            classify(ProofStage::Aggregation, abandoned()),
        ] {
            assert!(
                matches!(error, EtnaProveError::SubmissionAbandoned(_)),
                "{error}"
            );
        }
        for stage in [ProofStage::Proposal, ProofStage::Aggregation] {
            for outcome in [None, Some(TimedOut)] {
                let error = classify(stage, sp1_network_failure(outcome, "Etna", "rpc down"));
                assert!(
                    matches!(error, EtnaProveError::Other(RaikoError::Guest(_))),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn one_status_check_tells_finished_from_unexecutable_requests() {
        use sp1_sdk::network::proto::types::{
            ExecutionStatus::{self, Executed, Unexecutable},
            FulfillmentStatus::{self, Assigned, Fulfilled, Unfulfillable},
            GetProofRequestStatusResponse,
        };
        let proof = SP1ProofWithPublicValues::create_mock_proof(
            &prover(ProverMode::Mock).range.vk,
            sp1_sdk::SP1PublicValues::from(&[1][..]),
            SP1ProofMode::Compressed,
            "test",
        );
        let check = |fulfillment: FulfillmentStatus, execution: ExecutionStatus, proof| {
            let status = GetProofRequestStatusResponse {
                fulfillment_status: fulfillment.into(),
                execution_status: execution.into(),
                ..Default::default()
            };
            finished_sp1_proof(&status.into(), proof, "Etna range")
        };
        let finished = check(Fulfilled, Executed, Some(proof.clone())).unwrap();
        assert!(finished.is_some());
        for (fulfillment, proof) in [(Assigned, Some(proof)), (Fulfilled, None)] {
            assert!(check(fulfillment, Executed, proof).unwrap().is_none());
        }
        let error = check(Unfulfillable, Unexecutable, None).unwrap_err();
        let error = etna_proof_error(ProofStage::Proposal, error);
        assert!(
            matches!(
                error,
                EtnaProveError::Other(RaikoError::EtnaResourceLimit(_))
            ),
            "{error}"
        );
    }

    /// Run `native_acceptance_verifies_genuine_ranges_and_exports_sgx_request` in
    /// raiko2-guest-common with the same variable to write the packet.
    fn exported_request() -> (Raiko2EtnaRequest, B256) {
        let path = std::env::var_os("RAIKO2_ETNA_SINGLE_BLOCK_TEST_REQUEST_OUTPUT")
            .expect("RAIKO2_ETNA_SINGLE_BLOCK_TEST_REQUEST_OUTPUT names the exported packet");
        let mut request = Raiko2EtnaRequest::decode_owned(std::fs::read(path).unwrap()).unwrap();
        request.payload.verifier_address = VERIFIER;
        let range_pi = hash_public_input(
            request.payload.expected_statement_hash,
            request.payload.input.range.statement.l2_chain_id.to(),
            VERIFIER,
            Address::ZERO,
        );
        (request, range_pi)
    }

    #[tokio::test]
    #[ignore = "needs RAIKO2_ETNA_SINGLE_BLOCK_TEST_REQUEST_OUTPUT"]
    async fn genuine_range_commits_the_expected_public_input() {
        let (request, range_pi) = exported_request();
        let sp1 = prover(ProverMode::Mock);
        let config = ProverConfig::default();
        let etna = EtnaProver::Sp1(sp1.clone());
        let encoded = etna.encode_etna(request.clone()).unwrap();
        let range = etna.prove_etna_encoded(encoded, &config, None).await;
        assert_eq!(range.unwrap().input, Some(range_pi));

        let wrong = EncodedSp1Range {
            range_pi: B256::repeat_byte(7),
            ..EncodedSp1Range::new(request).unwrap()
        };
        let error = sp1.prove_range(wrong, &config, None).await.unwrap_err();
        assert!(
            error.to_string().contains("public values mismatch"),
            "{error}"
        );
    }
}
