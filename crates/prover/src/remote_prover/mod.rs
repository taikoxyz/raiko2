pub mod adapter;
pub mod protocol;

pub use adapter::{build_shasta_aggregate_request, build_shasta_packet};
pub use protocol::*;

#[cfg(feature = "etna-host")]
mod etna_host;
#[cfg(feature = "etna-host")]
pub use etna_host::{
    ETNA_NATIVE_STACK_BYTES, EtnaHostSources, prepare_etna_request, prepare_etna_sp1_request,
    verify_native_etna_request,
};
