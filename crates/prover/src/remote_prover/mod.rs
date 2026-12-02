pub mod adapter;
pub mod protocol;

pub use adapter::{build_shasta_aggregate_request, build_shasta_packet};
pub use protocol::*;

#[cfg(feature = "etna-host")]
mod etna_host;
#[cfg(feature = "etna-host")]
pub use etna_host::{EtnaHostSources, prepare_etna_request};
