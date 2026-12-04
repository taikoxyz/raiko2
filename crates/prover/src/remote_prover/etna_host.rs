//! Assemble the existing Etna SGX packet from a caller's compact conditional job.

use std::io::{self, Write};

use alloy_primitives::Address;
use raiko2_guest_common::etna::{
    EtnaAcceptancePolicy, EtnaBlockExecutionWitness, etna_devnet_config,
    verify_range_input_acceptance,
};
use raiko2_pipeline::forks::etna::{EtnaHostResources, collect_etna_host_resources};
use raiko2_primitives::{RaikoError, RaikoResult};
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
    if verifier_address.is_zero() {
        return Err(RaikoError::InvalidRequestConfig(
            "Etna SGX child verifier address must be nonzero".to_owned(),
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
    } = collect_etna_host_resources(
        &job.statement,
        sources,
        policy,
        RAIKO2_ETNA_MAX_REQUEST_BYTES,
    )
    .await?;
    let executions = witnesses
        .into_iter()
        .zip(ancestor_headers)
        .map(|(witness, ancestor_headers)| Raiko2EtnaExecutionWitness {
            witness,
            ancestor_headers,
        })
        .collect();
    let request = Raiko2EtnaRequest {
        schema: RAIKO2_ETNA_REQUEST_SCHEMA.to_owned(),
        payload: Raiko2EtnaPayload {
            input,
            data_source,
            executions,
            shared_state_nodes: Vec::new(),
            staking: policy.chain.staking,
            unsettled_limit: policy.chain.unsettled_limit,
            verifier_address,
            expected_statement_hash: job.expected_statement_hash,
        },
    };
    run_preflight_cpu(&ETNA_PREFLIGHT_CPU, move || {
        // Count the actual wire bytes without allocating a second copy of the packet.
        serde_json::to_writer(PacketLimit(RAIKO2_ETNA_MAX_REQUEST_BYTES), &request).map_err(
            |err| RaikoError::Preflight(format!("Etna backend request encoding: {err}")),
        )?;
        Ok(request)
    })
    .await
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
    let payload = &request.payload;
    let first = payload
        .input
        .range
        .blocks
        .first()
        .ok_or_else(|| invalid(&"empty range"))?;
    let config = etna_devnet_config(policy.chain.l2_chain_id, first.execution_header.timestamp)
        .map_err(|error| invalid(&error))?;
    let witnesses = payload
        .executions
        .iter()
        .map(|resource| EtnaBlockExecutionWitness {
            witness: &resource.witness,
            ancestor_headers: &resource.ancestor_headers,
        })
        .collect::<Vec<_>>();
    let digest = verify_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        &witnesses,
        &payload.shared_state_nodes,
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

struct PacketLimit(usize);

impl Write for PacketLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("Etna request exceeds the 64 MiB body limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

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
    use std::{sync::mpsc, time::Duration};
    use tokio::sync::oneshot;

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
