# Ethereum workload validation

Status: implementation of the user-approved Ethereum-block validation direction. Exact API placement and the bounded pilot below are implementation choices.

## Purpose

Evaluate frozen Unzen and simplified reserve quotes on application-rich real Ethereum execution. Preserve original signed transactions and Ethereum semantics. Reuse the canonical witness representation, quote implementation and SP1 6.8.1 measurement tools. Keep this evidence distinct from Taiko proposal-program accuracy and proving capacity.

## Decisions and alternatives

Use canonical Ethereum execution with a non-enforcing native observer and an observer-free dedicated benchmark guest. Re-signing transactions into Taiko changes senders, CHAINID-dependent applications and other execution context. Directly reusing TaikoEvmFactory changes fees/system-call behavior. Both alternatives are rejected for real-block validation. Existing Taiko proposal GuestInput and ELF are not Ethereum readers.

Use an opt-in module beside the existing stateless engine. It reuses SparseState, WitnessDatabase, ancestor validation and hashed poststate machinery. Avoid copying a second trie engine or including private source files by relative path. Shared source edits legitimately change production artifact fingerprints on this experimental branch; do not rewrite production artifact provenance or claim freshness. Existing reviewed PR heads remain unchanged. An eventual landing needs its ordinary artifact review.

## Contracts

- Source material: one canonical raiko2_primitives::StatelessInput, bincode 1.3.3, with full Ethereum Block, authenticated ExecutionWitness and endpoint-free canonical chain metadata. No vendor SDK objects, RPC URLs, credentials or host account snapshots are serialized as trusted state.
- Native and guest must validate Ethereum Mainnet chain1 using pinned canonical MAINNET, original recovered signed transactions, parent/header/body commitments, receipt root, logs bloom, gas, requests and post-state root. Bind the independently pinned block hash. Unsupported forks are explicit; initial scope is post-Cancun and pre-Amsterdam/BAL.
- Ordinary Ethereum EVM/handler and block-executor system calls remain authoritative. The collector observes only included signed transactions; valid EVM reverts/halts are retained. No Taiko gas cap or new quote limit changes admission. Raw Ethereum header difficulty is never an Unzen score.
- Raw Unzen metering and reserves reuse Alethia's authoritative rates, collectors and two quote profiles. Each included transaction charges intrinsic work exactly once. Failed observations are sticky and unavailable, never zero. Observer overflow cannot change canonical execution.
- The dedicated SP1 guest validates the same witnessed Ethereum input with the observer compiled out. It commits a canonical block result. The host records exact input, executable, ELF, SDK, options, public output, total prover_gas, instructions and syscalls. Pass the opaque bincode buffer once; CPU execution is not proof generation or GPU timing.
- Acquisition, native quote, SP1 execution and evaluation remain independent CLI/file steps under bin/zkgas. A standalone benchmark workspace isolates host/guest tools. Atlas owns only fixed fixtures, source identities, observations and integrity checks.
- Evaluation joins identical input hashes and public outputs. It compares declared simplified estimates with actual PGU, retains both profiles and per-component prices, and compares raw Unzen by rank/own-limit sweeps. Never compute a raw-Unzen-versus-PGU error. Do not refit the frozen model on validation results.

## Bounded pilot and completion

First smoke source is Ethereum block26546953/hash0x7399a984313e3460e66a46294fd28fed509b786892a9f616d529d7ba4a99d326 (237 transactions,16272193 gas), selected from the first finalized response before any PGU result. Freeze a small subsequent block list before opening measured actuals. Preserve failed acquisition and unsupported rows; do not replace them based on quotes or actuals. Start with a few blocks and expand only when the end-to-end path is verified.

Before interpreting model precision, run native plain/observed output parity, the same-input SP1 run, and native instrumentation CPU/memory controls. Report whole Ethereum execution-payload PGU including fixed initialization; it excludes a Taiko proposal wrapper and external beacon/blob-sidecar consensus verification. No invented subtraction or allocation to individual transactions. PGU and Taiko production accuracy remain separate evidence scopes.

Use warm shared Cargo/SDK caches, bounded build jobs, bounded process memory/time and streaming/bounded source IO. Existing Python tools use the managed virtual environment. No secrets, installations, image publication, deployment, live spam or production activation are part of this work.
