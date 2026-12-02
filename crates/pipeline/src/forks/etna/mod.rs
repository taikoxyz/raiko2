//! Host resource collection for caller-selected Etna ranges.
//!
//! Range selection and L1 landing authority remain outside the prover.

pub mod execution;
pub use execution::{EtnaExecutionResources, collect_etna_execution_resources};

#[cfg(feature = "etna-host")]
mod consensus;

#[cfg(feature = "etna-host")]
mod l1;
#[cfg(feature = "etna-host")]
mod resources;
#[cfg(feature = "etna-host")]
pub use resources::{EtnaHostResources, EtnaHostSources, collect_etna_host_resources};
