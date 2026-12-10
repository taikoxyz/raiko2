//! Test-only conformance of raiko2's locked alethia-reth zk gas metering against taiko-mono's
//! Lean-checked corpus (`testdata/zk_gas_vectors`, pinned by `zk-gas-vectors.ref`).
//!
//! - [`meter`]: the Lean-generated meter vectors through the production `ZkGasMeter`.
//! - [`harness`]: one harness vector through the production `TaikoEvmFactory`; the riscv32 RISC
//!   Zero guest in `guests/risc0-zk-gas-width` runs the same code.
//! - [`corpus`]: the Lean width rows and the committed traces the runs are compared with.
//!
//! Nothing in production depends on this crate.

pub mod corpus;
pub mod harness;
pub mod meter;
