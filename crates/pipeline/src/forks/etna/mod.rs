//! Host resource collection for caller-selected Etna ranges.
//!
//! Range selection and L1 landing authority remain outside the prover.

mod backend;
pub mod execution;
mod job;
pub use backend::{Sp1EtnaBackend, load_sp1_etna_backend};
pub use execution::{EtnaExecutionResources, collect_etna_execution_resources};
pub use job::{
    ETNA_INPUT_REF_PREFIX, EtnaHostRequest, RAIKO2_ETNA_HOST_REQUEST_SCHEMA,
    RAIKO2_ETNA_MAX_COMPACT_BYTES,
};

#[cfg(feature = "etna-host")]
mod consensus;

#[cfg(feature = "etna-host")]
mod l1;
#[cfg(feature = "etna-host")]
mod resources;
#[cfg(feature = "etna-host")]
pub use resources::{EtnaHostResources, EtnaHostSources, collect_etna_host_resources};
