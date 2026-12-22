pub mod adapter;
pub mod protocol;

pub use adapter::{build_shasta_aggregate_request, build_shasta_packet};
pub use protocol::*;

// Only for Raiko2EtnaRequest::{encoded_len, encode}. The in-memory v7 PacketWriter
// has one write failure, the byte cap. Raw frames return it directly, whereas
// serde_json wraps it when writing metadata. Structural errors stay distinct.
pub(crate) fn etna_encoding_error(
    error: &anyhow::Error,
    other: fn(String) -> raiko2_primitives::RaikoError,
) -> raiko2_primitives::RaikoError {
    use std::io;
    let kind = error
        .downcast_ref::<io::Error>()
        .map(io::Error::kind)
        .or_else(|| {
            error
                .downcast_ref::<serde_json::Error>()
                .and_then(serde_json::Error::io_error_kind)
        });
    if kind == Some(io::ErrorKind::Other) {
        raiko2_primitives::RaikoError::EtnaResourceLimit(error.to_string())
    } else {
        other(format!("failed to encode Etna request: {error}"))
    }
}

#[cfg(feature = "etna-host")]
mod etna_host;
#[cfg(feature = "etna-host")]
pub use etna_host::{
    ETNA_NATIVE_STACK_BYTES, EtnaHostSources, prepare_etna_request, prepare_etna_sp1_request,
    verify_native_etna_request,
};
