![Raiko2 — Taiko proof orchestration](docs/assets/readme-banner.png)

[![CI status](https://img.shields.io/github/actions/workflow/status/taikoxyz/raiko2/ci.yml?branch=main&label=CI)](https://github.com/taikoxyz/raiko2/actions/workflows/ci.yml)

Home / [Docs](docs/README.md) / [Architecture](docs/architecture.md) / [API](docs/API.md) /
[Development](docs/development.md) / [Operations](docs/operations.md) /
[Regression](scripts/regression/README.md) / [Config](config.example.toml)

Raiko2 is a proposal proof service for Taiko. It builds canonical guest inputs from RPC data,
validates them, runs local or remote proving routes, and exposes a typed v4 API for
asynchronous proposal-side proof requests. Every Taiko network runs the Unzen fork, and Raiko2
supports proposal validation and proving only for Unzen and later. Both proposal timestamps and every
witness block timestamp must meet the input chain's built-in Unzen activation.

The main service accepts compact Etna range jobs at `POST /v4/proof/etna`
when the profile of the internal devnet or the Hoodi devnet is enabled. Pin the
deployment's L1 genesis hash in `[prover.etna]` when reusing the chain ID after a reset.
Preflight collects Comet blocks
and certificates, L1 execution history and L2 execution witnesses for the
caller's exact range. Native acceptance runs before the request goes to the
configured Etna SGX backend. Poll the
existing `GET /v4/tasks/{id}` endpoint for the proof. If the task fails
with `data.etna.error_code = "resource_limit"`, the lander can select a
shorter range and submit a new job. The
[Etna client handoff](docs/etna-client-handoff.md) describes the request and
proof conversion. The [API](docs/API.md#etna-range-tasks) and
[configuration example](config.example.toml) show how to enable the route.
Etna preflight [fetches bytecode by hash](docs/API.md#etna-witness-rpc) when
the witness node supports paging. Older nodes keep the existing batch RPC.
For offline SP1 execution and proving, see [Etna SP1](docs/etna-sp1.md).

## At a Glance

- Typed v4 proposal and Etna range proof endpoints
- Canonical routes: `native/local`, `risc0/local`, `sp1/local`, `sp1/network`
- Default binaries include RISC Zero local proving and SP1 proving
- Optional remote SGX routes for configured external prover providers
- Optional fail-closed mTLS identities for HTTPS remote SGX providers
- Proposal pipeline for preflight, validation, proving, and aggregation
- Config-driven RPC pair allowlist and optional L1 beacon overrides via `rpc.pairs`
- Exactly one live instance per isolated runtime namespace; replacements never overlap
- GCS for durable operation or explicitly opted-in ephemeral memory mode, with no cross-namespace data sharing
- In-process queue projected from the namespaced runtime store

## Quickstart

Run the fixture-backed server for a dependency-free local API smoke test:

```bash
cargo run -p raiko2 --features fixture-server -- fixture-server --host 127.0.0.1 --port 8087
```

Use this only for local API-surface smoke testing, request/response contract checks, and simple
task/report workflow validation when you do not want real RPC or prover dependencies. It is not a
substitute for preflight correctness, remote-provider integration, or full proposal regression.

Run the real server with an explicit config file:

```bash
cp config.example.toml config.toml
$EDITOR config.toml
cargo run -r -p raiko2 -- --config config.toml
```

`config.example.toml` is a combined production sample. Before running, keep only the desired
per-proof-type tables enabled and fill every setting, credential, and endpoint they require. For
example, SP1 network proving requires `prover.sp1.enabled = true`, `prover.sp1.prover = "network"`,
and `NETWORK_PRIVATE_KEY`. RISC0 proving runs locally with `prover.risc0.enabled = true`
and `prover.risc0.runner = "local"`.

The RISC0 backend uses the public SDK 3.1.0 release and its matching guest builder
`r0.1.97.0`. Both guests must be rebuilt together when upgrading the SDK. Its
Groth16 receipts use verifier selector `0xe71e6620`; the previous 3.0 verifier and
receipts are incompatible. See [guest builds](docs/development.md#build-guest-elfs)
for the canonical build workflow.

Configuration is loaded from `--config` or `RAIKO2_CONFIG`. CLI flags and environment variables
override values from the file. The real server checks configured RPC endpoints and hosted prover
capabilities before it starts. The prover loads guest ELF files from `RAIKO2_GUEST_ELF_DIR` when set,
otherwise from `crates/guests/elf`. For unreleased testing, build ELFs locally with
`just build-guest all`. Packaged deployments can download released ELF assets with
`cargo run -r -p xtask -- download-guest-elves --tag <tag> --dir <guest-elf-dir>`.

Local RISC0 and SP1 proving can run on NVIDIA GPUs. Build with the opt-in `cuda` feature, or use
the `raiko2-cuda` image built from `Dockerfile.cuda`, and run it with `docker run --gpus all`. The
default build and image stay CPU-only. See
[Operations: NVIDIA GPU Proving](docs/operations.md#nvidia-gpu-proving).

A config file can keep a sensitive string outside version control by using an explicit
environment reference:

```toml
[[server.acl.keys]]
id = "submit"
key = { env = "RAIKO2_SUBMIT_API_KEY" }
allow = ["prover.submit"]
```

Raiko2 resolves only a singleton `{ env = "NAME" }` table before schema validation. Missing,
non-Unicode, or empty variables fail startup without printing their values; Raiko2 does not perform
shell expansion or partial-string interpolation. This lets Kubernetes keep the public TOML in a
ConfigMap and inject only keys through a Secret-backed environment variable. If a file with an
environment reference has a schema error, Raiko2 also redacts the decoder details.

## Architecture And Operator Contract

This README is the normative source for Raiko2 architecture and operator workflow. The detailed
[Architecture](docs/architecture.md) and [Operations](docs/operations.md) documents expand this
contract; if they conflict with this section, this README governs.

The runtime is governed by these invariants:

1. The configured runtime-state repository is authoritative for task state, artifact registration,
   and remote submission checkpoints. The in-process queue is an execution projection of that state.
2. Each `(runtime.environment, runtime.namespace)` has exactly one live process. Replacements never
   overlap, and the application has no distributed owner lease, owner epoch, or ownership heartbeat.
3. Namespaces are isolated persistence domains. They never share tasks, artifacts, checkpoints, or
   invalidation markers, although roots inside one namespace may reuse one canonical artifact.
4. The namespace fence is the single process-wide mutation authority. Entering `Draining` closes
   admission and readiness immediately, rejects new ordinary mutations and external writes, and
   waits only for short repository commits plus request-ID checkpoints covered by provider permits
   acquired while `Active`. One namespace-fence permit spans each admitted repository write or
   proof-object operation so draining can wait for that operation to settle. A separate process-local
   lifecycle transition gate serializes one short active-root transition across its runtime-state CAS
   and in-memory queue attach or detach. Neither mechanism spans a complete task, provider call, or
   publication saga, and shutdown does not wait for every proof task to finish.
5. Proof computation is not task completion. Completion requires a normalized proof to be durably
   published, registered, readable, and synchronized to the runtime root.
6. Proof manifests are create-only and first-valid-wins. Content is immutable and addressed by
   SHA-256; invalidation binds to one manifest generation and content hash.
7. Remote proving resumes a request identifier only after its submission checkpoint is durable.
   Request-level retry settings may lower, but never raise, operator-owned limits.
8. Durable deployments use separate state and proof-object repository semantics over one configured
   GCS namespace; memory mode is explicitly ephemeral and requires an opt-in outside local
   environments. The service does not dual-write or automatically fail over between backends.
   `runtime.startup_cleanup` optionally invalidates active proof manifests or deletes canonical
   preflight cache objects in one non-overlapping namespace before initialization. Proof cleanup
   preserves immutable proof content for GCS lifecycle reclamation, while preflight cleanup deletes
   the single cache objects directly. Startup cleanup is never an automatic recovery or failover
   mechanism.
9. A replacement starts only after the old process has stopped admissions, completed its bounded
   fence drain, stopped and joined workers, and exited. The drain does not wait for all proof tasks;
   deployment configuration must enforce the non-overlapping replacement sequence.
10. Each runtime task lifetime has an immutable `incarnation_id`. Exact `TaskLifetime`
    preconditions reject delayed worker, cancellation, cleanup, and publication callbacks after a
    replacement reuses the same deterministic task ID. A task lifetime is stale-callback identity,
    not a namespace owner epoch, lease, or distributed lock.
    `RuntimeTaskRecord.artifact_refs` is the only durable proof-reference index; metadata is decoded
    only after its network, pipeline, route, proof type, and derived artifact references match that
    canonical record. Every persisted proposal carries its canonical engine request directly;
    derived proposal fields and task references are validated projections, never recovery inputs or
    compatibility fallbacks. Every root has one mandatory, non-empty request fingerprint, unique
    within the runtime namespace; anonymous task registration is not supported.
11. Each scheduler lease also carries a non-reused local token. This prevents remove/recreate ABA
    from accepting an old completion even when task ID, worker label, and attempt number repeat. The
    token identifies one local execution attempt and never authorizes runtime writes.
12. The in-process execution projection atomically attaches a complete task graph to a root owner
    and atomically detaches that owner. Shared stages remain executable while any live root owns
    them; the last owner leaving cancels or removes the stage. Proposal nodes have root-independent
    definitions and no proposal-to-proposal dependency; aggregation alone depends on the proposal
    artifacts it consumes. Cancellation and terminal failure
    first persist the exact root transition, then remove its owner before another root can reuse the
    stage. A terminal worker error remains queue-retryable until that runtime transition is durable.
    Runtime state remains authoritative if projection removal fails, and a matching client request
    rebuilds an inactive projection instead of rolling state back. Startup restores persisted state
    without attaching proof work. Recovery, destructive retirement, and root
    replacement compare the complete observed runtime-task snapshot; a stale request performs no
    queue effect, and replacement commits one successor before swapping its owner projection.
    Publication checkpoints persist their typed owner/hash intent before materializing the pending
    blob, so a failed state CAS cannot create an untracked object and a failed object write remains
    retryable from durable state. Final activation briefly refreshes owners under the local lifecycle
    gate: a newly registered distinct root may share the proof, while a replacement incarnation for a
    checkpointed task ID may not.
    Pending-publication records retain their typed artifact identity until unowned object cleanup
    succeeds, so restart can finish a replacement interrupted after the runtime CAS.
13. Cross-domain lifecycle work is coordinated by the concrete `ProofLifecycle` service as
    state-first, idempotent effects. Repository commands use exact task lifetimes and artifact
    descriptors and return typed outcomes such as `Applied`, `AlreadyApplied`, `Stale`,
    `BlockedByLiveOwner`, `Missing`, or `Conflict`; no full-span cross-component lock is used.

## Core Flow

The detailed runtime lifecycle, publication transaction, recovery flow, and deployment sequence are
illustrated in [Architecture](docs/architecture.md).

1. `Preflight` resolves canonical guest inputs from L1 and L2 RPC.
2. `Validation` checks request invariants and witness-derived data.
3. `Prover` runs the selected backend and runner.
4. `Aggregate` combines proposal proofs when the request asks for it.

```mermaid
flowchart LR
  RPC["L1/L2 RPC"] --> PF["Preflight"]
  PF --> VA["Validation"]
  VA --> PR["Prover"]
  PR --> AG["Aggregate"]
  PR --> API["Task API"]
  AG --> API
```

## API Compatibility

- V4 is the active public API. Legacy v3 and `/proof/*` compatibility routes are not mounted by
  the server while clients are using v4.
- The legacy v3 contract remains documented and covered by compatibility tests while the code is
  still present.
- Single-proof aggregation is allowed for compatibility with existing `raiko` clients.
- Proposal manifests support `blob_proof_type = "proof_of_equivalence"` only; legacy
  `kzg_versioned_hash` manifests are rejected.
- Public batch request proof types are `native`, `risc0`, `sp1`, `sgx`, `sgxgeth`, and
  admission-time `zk_any` for proposal sampling. V4 accepts `native` for smoke tests and
  regression when `prover.native.enabled = true`; it always resolves to `native/local`.
- Hosted SP1 proposal proving emits Compressed proposal artifacts and SP1 aggregation emits Plonk
  final proofs. A standalone SP1 proposal may therefore complete with `proof = null` while its
  readable artifact carries `quote`, `input`, `uuid`, and `extra_data`; aggregate completion always
  requires a separate artifact with a non-null final `proof`.

## Routes

Boundless support has been removed. This release is used after Boundless shutdown; old orders and
databases are handled externally. The application has no migration or cleanup path for that state.

- `native/local` executes the proving pipeline locally and returns public inputs
  instead of a zk proof.
- `risc0/local` generates RISC Zero proofs locally.
- `sp1/local` and `sp1/network` select the SP1 pipeline. The task `prover_type` reports whether
  SP1 ran in `mock`, `local`, or `network` mode.
- `sgx/remote` sends proof requests to `raiko2-sgx-service`. This HTTP process forwards
  JSON to one `raiko2-sgx-prover` worker in `tee` or `native` mode. Install both binaries
  together. See [SGX rollout and cache isolation](docs/operations.md#switching-sgx-workers)
  before changing workers. `proof_type=sgxgeth` uses an external provider such as `gaiko2`.
- `docker/docker-compose.sgx.regression.yml` starts both SGX remote services and can optionally
  add a dockerized `raiko2` for regression work.

For the standalone Etna SGX endpoint, the operator sets the range admission limit
with `raiko2-sgx-prover serve --fork etna --etna-max-blocks 100`, or sets
`RAIKO2_SGX_ETNA_MAX_BLOCKS=100` in that service's environment. The default is 64;
CLI overrides env. Only positive block counts are accepted for Etna; other forks
ignore the Etna environment setting. This setting does not
change protocol validity checks, request formats, or the independent byte/node
budgets. The Etna host, SGX service and offline SP1 tool allow 512 MiB per
packet, including at most 64 MiB of framed metadata. Only execution code
and trie node frames can use the remaining space. The RPC response cap applies
separately to each response. See [Etna integration](docs/etna-client-integration.md).

The dedicated `raiko2-sgx-prover` runtime stores its Tee signing key only at
`/var/lib/raiko2/sgx/secrets/priv.key`, inside the manifest's encrypted mount. Tee mode rejects a
different `--secret-dir`; metadata in the config directory remains public. See
[the API notes](docs/API.md#dedicated-sgx-runtime-key-storage) for details.

### SGX Compose on kernels without MPTCP

The SGX Compose files disable MPTCP through `net.mptcp.enabled=0` in each provider's network
namespace. If the Docker daemon's kernel was built without MPTCP support, that sysctl is absent
and the default configuration cannot start containers. On the **Docker daemon host**, verify
that `/proc/sys/net/mptcp/enabled` does not exist before selecting the compatibility override.
For a remote Docker context or `DOCKER_HOST`, check the remote daemon host, not the CLI machine.
An existing knob with value `0` still requires the default container mitigation.

With Docker Compose v2 supporting `!reset`, render the standalone SGX configuration as follows:

```bash
docker compose --env-file docker/.env.sgx.sample \
  -f docker/docker-compose.sgx.yml \
  -f docker/docker-compose.sgx.no-mptcp.yml config
```

For the combined regression stack, pair `docker/docker-compose.sgx.regression.yml` with
`docker/docker-compose.sgx.regression.no-mptcp.yml`; see the
[regression instructions](scripts/regression/README.md#sgx-regression-stack).
Use the same pair for **every init and runtime Compose command**, with the compatibility file
immediately after its base file and before any additional overrides. This order is required:
Compose versions such as 2.32.4 can retain the original sysctl if `!reset` follows another overlay.
The compatibility files remove only this sysctl and retain other settings, including gaiko2's
`GODEBUG=multipathtcp=0`. Keep the default configuration on kernels that support MPTCP.

The daemon-free configuration regression is:

```bash
python -m unittest discover -s docker/tests -p 'test_*.py'
```

## Shasta derivation vectors

The guest conformance test uses the taiko-mono revision in [derivation-vectors.ref](derivation-vectors.ref).
From a raiko2 checkout with that taiko-mono revision available locally, run:

```bash
TAIKO_DERIVATION_VECTORS_DIR=/path/to/taiko-mono/testdata/derivation_vectors \
  cargo test --locked -p raiko2-guest-common --test derivation_vectors -- --include-ignored \
    --skip seeded_vectors_match_guest_proposal_path
```

The test runs the native guest proposal checks with synthetic witnesses and a block execution stub.

To replay a post-Unzen, Inbox-shaped nightly corpus, use its Lean-generated `expected.json`:

```bash
TAIKO_DERIVATION_FUZZ_CORPUS=/absolute/path/to/expected.json \
  cargo test --locked -p raiko2-guest-common --test derivation_vectors -- --ignored --exact \
    seeded_vectors_match_guest_proposal_path
```

Every generated plan must pass the native guest proposal entrypoint.

## Remote Prover Conformance

The `shasta` spelling in this section's route, schema, and fixture names is a frozen identifier kept
for provider compatibility. It does not select a fork: these are the current endpoints, and the
proposal in the request determines which fork rules apply. See the `Frozen identifier` entry in
[CONTEXT.md](CONTEXT.md).

`raiko2` owns the canonical remote prover request fixtures under:

- `tests/fixtures/remote_prover/shasta_aggregate_request_v1_single_fixture_proof.json`

The aggregate request fixture is the strict protocol golden for:

- `raiko2-shasta-aggregate-request-v1`

Run the ignored black-box conformance harness against a provider endpoint with:

```bash
RAIKO2_REMOTE_PROVER_BASE_URL=http://127.0.0.1:8080 \
cargo test -p raiko2-prover --no-default-features \
  --test remote_prover_conformance -- --ignored --nocapture
```

The harness builds the proposal request from the shared proposal `GuestInput` fixture under
`tests/fixtures/` and posts it to:

- `POST /prove/shasta`

This harness targets providers whose `/prove/shasta` input is the v1
`raiko2-shasta-request-v1` packet with `payload.guest_input`. `raiko2-sgx-prover` consumes the
same request shape and runs the guest validation path before signing.

It then builds a live aggregate request from the returned proposal proof and posts that derived
request to:

- `POST /prove/shasta-aggregate`

This keeps aggregate conformance provider-agnostic while preserving provider identity continuity
for implementations that require aggregate subproofs to come from the current prover instance.

The harness verifies the provider returns a `raiko2-proof-v1` envelope with an `input` value that
is self-consistent with the submitted proof carry data.

For the first external provider migration, see
[`docs/gaiko2-remote-prover-integration.md`](docs/gaiko2-remote-prover-integration.md).

## Offline Proposal Regression

Use fixed post-Unzen proposal inputs from
[`taikoxyz/raiko2-atlas`](https://github.com/taikoxyz/raiko2-atlas). Pin a fixture revision, verify its
checksums, then replay the cached GuestInput with the candidate software. See
[acquisition and offline replay](docs/development.md#guestinput-replay) for Raiko commands and the
Gaiko request adapter. Consumers own assertions and backend selection; online regression may use
fresh chain data.

## Repository Map

- `bin/raiko2`: HTTP server and CLI
- `crates/pipeline`: preflight, manifest building, and validation wiring
- `crates/prover`: prover backends and aggregation adapters
- `xtask`: guest build, verifier registration, benchmarking, and release automation

Experimental zkGas quote, comparison, and reporting tools are maintained in the companion
[`feat/zkgas-shadow-internal`](https://github.com/taikoxyz/raiko2/tree/feat/zkgas-shadow-internal)
branch. That branch consumes the maintained alethia-reth shadow-pricing APIs; production pins
reviewed commits from alethia-reth `main`.

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.

Some files are derived from third-party projects and may include their own copyright and license
notices; those file-level terms apply.
