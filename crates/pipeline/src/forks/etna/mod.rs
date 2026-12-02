//! Host resource collection for caller-selected Etna ranges.
//!
//! Range selection and L1 landing authority remain outside the prover.

pub mod execution;
pub use execution::{EtnaExecutionResources, collect_etna_execution_resources};
