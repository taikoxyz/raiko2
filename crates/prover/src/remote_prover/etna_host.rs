//! Assemble an Etna v7 packet from a caller's compact conditional job.

use alloy_primitives::Address;
use raiko2_guest_common::etna::{
    EtnaAcceptancePolicy, SP1_ETNA_MAX_BLOCKS, etna_devnet_config, verify_range_input_acceptance,
    wire::SP1_ETNA_MAX_REQUEST_BYTES,
};
use raiko2_pipeline::forks::etna::{EtnaHostResources, collect_etna_host_resources};
use raiko2_primitives::{RaikoError, RaikoResult, WitnessStateNode};
use tokio::sync::Semaphore;

pub use raiko2_pipeline::forks::etna::EtnaHostSources;

use super::protocol::{
    EtnaHostRequest, RAIKO2_ETNA_MAX_REQUEST_BYTES, RAIKO2_ETNA_REQUEST_SCHEMA,
    Raiko2EtnaExecutionWitness, Raiko2EtnaPayload, Raiko2EtnaRequest,
};

// Network collection can interleave across jobs, but only two pure preparation jobs may
// occupy blocking workers or wait in Tokio's blocking queue across the process.
static ETNA_PREFLIGHT_CPU: Semaphore = Semaphore::const_new(2);

/// Binds the original blobs and fetches guest resources for the exact caller statement.
///
/// The operator provides the sources, acceptance policy and concrete SGX child verifier.
/// The returned packet can be passed to the existing native acceptance and SGX sender.
///
/// # Errors
/// Returns an error for invalid requests, missing or inconsistent resources, and a packet
/// exceeding the existing backend body cap.
pub async fn prepare_etna_request(
    job: &EtnaHostRequest,
    sources: &EtnaHostSources<'_>,
    policy: &EtnaAcceptancePolicy,
    verifier_address: Address,
) -> RaikoResult<Raiko2EtnaRequest> {
    assemble(
        job,
        sources,
        policy,
        verifier_address,
        RAIKO2_ETNA_MAX_REQUEST_BYTES,
        |request| {
            request.encoded_len().map_err(|err| {
                RaikoError::Preflight(format!("Etna backend request encoding: {err}"))
            })?;
            Ok(request)
        },
    )
    .await
}

/// Prepare the offline SP1 packet and its native replay input in one pass.
///
/// # Errors
/// Rejects an unsupported block budget, invalid resources or oversized v7 frames.
pub async fn prepare_etna_sp1_request(
    job: &EtnaHostRequest,
    sources: &EtnaHostSources<'_>,
    policy: &EtnaAcceptancePolicy,
    verifier_address: Address,
) -> RaikoResult<(Raiko2EtnaRequest, Vec<u8>)> {
    if policy.max_blocks > SP1_ETNA_MAX_BLOCKS {
        return Err(RaikoError::InvalidRequestConfig(format!(
            "Etna SP1 range limit exceeds {SP1_ETNA_MAX_BLOCKS} blocks"
        )));
    }
    assemble(
        job,
        sources,
        policy,
        verifier_address,
        SP1_ETNA_MAX_REQUEST_BYTES,
        |request| {
            let packet = request.encode_sp1().map_err(|err| {
                RaikoError::Preflight(format!("Etna SP1 request encoding: {err}"))
            })?;
            Ok((request, packet))
        },
    )
    .await
}

async fn assemble<T: Send + 'static>(
    job: &EtnaHostRequest,
    sources: &EtnaHostSources<'_>,
    policy: &EtnaAcceptancePolicy,
    verifier_address: Address,
    max_bytes: usize,
    finish: impl FnOnce(Raiko2EtnaRequest) -> RaikoResult<T> + Send + 'static,
) -> RaikoResult<T> {
    if verifier_address.is_zero() {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna child verifier address must be nonzero".to_owned(),
        ));
    }
    let max_blocks = policy.max_blocks;
    // Check the borrowed job before cloning its bounded descriptor and shared blob bytes.
    job.validate(max_blocks)?;
    let blob_job = job.clone();
    let data_source = run_preflight_cpu(&ETNA_PREFLIGHT_CPU, move || {
        blob_job.prepare_data_source(max_blocks)
    })
    .await?;
    let EtnaHostResources {
        input,
        witnesses,
        ancestor_headers,
    } = collect_etna_host_resources(&job.statement, sources, policy, max_bytes).await?;
    let executions = witnesses
        .into_iter()
        .map(|witness| Raiko2EtnaExecutionWitness {
            witness,
            code_indices: Vec::new(),
        })
        .collect();
    let mut request = Raiko2EtnaRequest {
        schema: RAIKO2_ETNA_REQUEST_SCHEMA.to_owned(),
        payload: Raiko2EtnaPayload {
            input,
            data_source,
            executions,
            ancestor_headers,
            shared_state_nodes: Vec::new(),
            shared_codes: Vec::new(),
            staking: policy.chain.staking,
            unsettled_limit: policy.chain.unsettled_limit,
            verifier_address,
            expected_statement_hash: job.expected_statement_hash,
        },
    };
    run_preflight_cpu(&ETNA_PREFLIGHT_CPU, move || {
        request.payload.shared_state_nodes =
            compact_execution_state(&mut request.payload.executions)?;
        request
            .payload
            .compact_execution_codes()
            .map_err(|err| RaikoError::Preflight(format!("Etna code pool: {err}")))?;
        finish(request)
    })
    .await
}

fn compact_execution_state(
    executions: &mut [Raiko2EtnaExecutionWitness],
) -> RaikoResult<Vec<WitnessStateNode>> {
    // Collection provides canonical inline nodes. Never rebind an existing index to a new pool.
    if executions
        .iter()
        .any(|e| !e.witness.state_indices.is_empty())
    {
        return Err(RaikoError::Preflight(
            "Etna execution witness contains unresolved shared state indices".to_owned(),
        ));
    }
    if executions.len() < 2 {
        return Ok(Vec::new());
    }

    // Sort references, so even a range with no overlap needs no extra copies of the nodes.
    let mut nodes: Vec<_> = executions.iter().flat_map(|e| &e.witness.state).collect();
    let count = nodes.len();
    let inline_bytes: usize = nodes.iter().map(|node| node.bytes().len()).sum();
    nodes.sort_unstable_by_key(|node| node.hash());
    nodes.dedup_by_key(|node| node.hash());
    let unique_bytes: usize = nodes.iter().map(|node| node.bytes().len()).sum();

    // Removed JSON hex digits alone must cover every u32 index (up to 10 digits plus
    // one separator). Otherwise keep the inline packet, including near the size cap.
    if 2 * (inline_bytes - unique_bytes) <= 11 * count {
        return Ok(Vec::new());
    }
    let pool: Vec<_> = nodes.into_iter().cloned().collect();
    for entry in executions {
        let witness = &mut entry.witness;
        for node in std::mem::take(&mut witness.state) {
            let index = pool
                .binary_search_by_key(&node.hash(), WitnessStateNode::hash)
                .map_err(|_| RaikoError::Preflight("missing Etna shared state node".to_owned()))?;
            witness
                .state_indices
                .push(u32::try_from(index).map_err(|_| {
                    RaikoError::Preflight("Etna state pool index exceeds u32".to_owned())
                })?);
        }
    }
    Ok(pool)
}

/// Applies the complete native acceptance relation before a host submits the Etna packet.
///
/// # Errors
/// Returns an error for an unsupported profile or any native acceptance or digest mismatch.
pub fn verify_native_etna_request(
    request: &Raiko2EtnaRequest,
    policy: &EtnaAcceptancePolicy,
) -> RaikoResult<()> {
    let invalid = |error: &dyn std::fmt::Display| {
        RaikoError::InvalidRequestConfig(format!("native Etna acceptance failed: {error}"))
    };
    if request.schema != RAIKO2_ETNA_REQUEST_SCHEMA {
        return Err(invalid(&"unsupported Etna request schema"));
    }
    let payload = &request.payload;
    let first = payload
        .input
        .range
        .blocks
        .first()
        .ok_or_else(|| invalid(&"empty range"))?;
    let config = etna_devnet_config(policy.chain.l2_chain_id, first.execution_header.timestamp)
        .map_err(|error| invalid(&error))?;
    let digest = verify_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        payload.execution_witnesses(),
        &config,
        policy,
    )
    .map_err(|error| invalid(&error))?;
    if digest != payload.expected_statement_hash {
        return Err(invalid(
            &"native digest differs from the immutable caller job",
        ));
    }
    Ok(())
}

/// Native Etna replay needs additional stack for the execution and trie validators.
pub const ETNA_NATIVE_STACK_BYTES: usize = 16 * 1024 * 1024;

async fn run_preflight_cpu<T: Send + 'static>(
    gate: &'static Semaphore,
    work: impl FnOnce() -> RaikoResult<T> + Send + 'static,
) -> RaikoResult<T> {
    let permit = gate.acquire().await.map_err(|err| {
        RaikoError::Preflight(format!("Etna preparation capacity unavailable: {err}"))
    })?;
    tokio::task::spawn_blocking(move || {
        // Dropping the caller can detach this work, so the closure must own the permit.
        let _permit = permit;
        work()
    })
    .await
    .map_err(|err| RaikoError::Preflight(format!("Etna preparation worker failed: {err}")))?
}

#[cfg(test)]
mod independent_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use raiko2_primitives::ExecutionWitness;
    use std::{sync::mpsc, time::Duration};
    use tokio::sync::oneshot;

    fn execution(state: Vec<WitnessStateNode>) -> Raiko2EtnaExecutionWitness {
        Raiko2EtnaExecutionWitness {
            code_indices: Vec::new(),
            witness: ExecutionWitness {
                state: ExecutionWitness::canonicalize_state_nodes(state),
                ..Default::default()
            },
        }
    }

    #[test]
    fn shared_execution_state_preserves_exact_nodes_per_block() {
        let common = WitnessStateNode::from_bytes(vec![1; 128].into());
        let mut executions = vec![
            execution(vec![
                common.clone(),
                WitnessStateNode::from_bytes(vec![2].into()),
            ]),
            execution(Vec::new()),
            execution(vec![common, WitnessStateNode::from_bytes(vec![3].into())]),
        ];
        let original = executions.clone();
        let inline = serde_json::to_vec(&(&executions, Vec::<WitnessStateNode>::new())).unwrap();
        let pool = compact_execution_state(&mut executions).unwrap();
        assert_eq!(pool.len(), 3);
        assert!(pool.windows(2).all(|pair| pair[0].hash() < pair[1].hash()));
        let encoded = serde_json::to_vec(&(executions, pool)).unwrap();
        assert!(encoded.len() < inline.len());
        let (decoded, pool): (Vec<Raiko2EtnaExecutionWitness>, Vec<WitnessStateNode>) =
            serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.len(), original.len());
        for (entry, before) in decoded.iter().zip(original) {
            assert_eq!(entry.witness.state, []);
            let restored = entry
                .witness
                .state_indices
                .iter()
                .map(|&index| pool[index as usize].clone())
                .collect::<Vec<_>>();
            assert_eq!(restored, before.witness.state);
        }
    }

    #[test]
    fn execution_state_stays_inline_without_savings() {
        let first = WitnessStateNode::from_bytes(vec![1].into());
        let second = WitnessStateNode::from_bytes(vec![2].into());
        for mut entries in [
            vec![execution(vec![first.clone()])],
            vec![
                execution(vec![first.clone()]),
                execution(vec![second.clone()]),
            ],
            vec![
                execution(
                    (1..=8)
                        .map(|i| WitnessStateNode::from_bytes(vec![i].into()))
                        .collect(),
                ),
                execution(vec![first]),
            ],
        ] {
            let before = serde_json::to_vec(&entries).unwrap();
            assert_eq!(compact_execution_state(&mut entries).unwrap(), []);
            assert_eq!(serde_json::to_vec(&entries).unwrap(), before);
        }
    }

    #[test]
    fn execution_state_rejects_unresolved_indices() {
        let mut entries = [execution(Vec::new())];
        entries[0].witness.state_indices.push(0);
        assert!(compact_execution_state(&mut entries).is_err());
    }

    #[tokio::test]
    async fn etna_followup_preparation_runs_off_the_async_worker() {
        static GATE: Semaphore = Semaphore::const_new(1);
        let async_thread = std::thread::current().id();
        let cpu_thread = run_preflight_cpu(&GATE, || Ok(std::thread::current().id()))
            .await
            .unwrap();
        assert_ne!(async_thread, cpu_thread);
    }

    #[tokio::test]
    async fn etna_followup_cancelling_running_cpu_work_retains_the_permit() {
        static GATE: Semaphore = Semaphore::const_new(1);
        let (started, started_rx) = oneshot::channel();
        let (finish, finish_rx) = mpsc::channel();
        let async_thread = std::thread::current().id();
        let task = tokio::spawn(run_preflight_cpu(&GATE, move || {
            let _ = started.send(std::thread::current().id());
            if std::thread::current().id() != async_thread {
                finish_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            }
            Ok(())
        }));
        let cpu_thread = started_rx.await.unwrap();
        assert_ne!(cpu_thread, async_thread);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), GATE.acquire())
                .await
                .is_err(),
            "capacity was released while the cancelled caller's CPU work was still running"
        );
        finish.send(()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), run_preflight_cpu(&GATE, || Ok(7)))
                .await
                .unwrap()
                .unwrap(),
            7
        );
    }

    #[test]
    fn etna_followup_cancelling_queued_cpu_work_retains_the_permit() {
        static GATE: Semaphore = Semaphore::const_new(1);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (started, started_rx) = oneshot::channel();
            let (release, release_rx) = mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            });
            started_rx.await.unwrap();

            let (ran, mut ran_rx) = oneshot::channel();
            let mut waiting = Box::pin(run_preflight_cpu(&GATE, move || {
                ran.send(()).unwrap();
                Ok(())
            }));
            std::future::poll_fn(|context| {
                use std::future::Future as _;
                assert!(waiting.as_mut().poll(context).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            assert!(
                ran_rx.try_recv().is_err(),
                "work bypassed the blocking queue"
            );
            assert_eq!(GATE.available_permits(), 0);
            drop(waiting);
            assert_eq!(GATE.available_permits(), 0);

            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(2), ran_rx)
                .await
                .unwrap()
                .unwrap();
            blocker.await.unwrap();
            run_preflight_cpu(&GATE, || Ok(())).await.unwrap();
        });
    }

    #[tokio::test]
    async fn etna_followup_cancelling_before_cpu_admission_discards_the_work() {
        static GATE: Semaphore = Semaphore::const_new(1);
        let permit = GATE.acquire().await.unwrap();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(20),
                run_preflight_cpu(&GATE, || Ok(())),
            )
            .await
            .is_err(),
            "CPU work started without capacity"
        );
        drop(permit);
        run_preflight_cpu(&GATE, || Ok(())).await.unwrap();
    }
}
