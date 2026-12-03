//! Shared native and SP1 Ethereum benchmark wire format.

use std::io::{self, Write};

use bincode::Options;

pub use raiko2_primitives::{StatelessInput, StatelessValidationError};
pub use raiko2_stateless::ethereum::{
    EthereumBlockExecutor, EthereumBlockResult, validate_ethereum_block,
    validate_ethereum_block_with_executor,
};

/// Maximum size of one serialized benchmark input.
pub const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;

/// Decode one canonical bincode 1.3.3 input.
/// # Errors
/// Returns an error for oversized, malformed or non-canonical inputs.
pub fn decode_input(bytes: &[u8]) -> bincode::Result<StatelessInput> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(Box::new(bincode::ErrorKind::SizeLimit));
    }
    let input: StatelessInput = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .deserialize(bytes)?;

    // Deserialization normalizes redundant hashes and map entry order. Check against the original
    // bytes without allocating a second buffer the size of the witness.
    let mut verifier = CanonicalBytes(bytes);
    bincode::serialize_into(&mut verifier, &input)?;
    if !verifier.0.is_empty() {
        return Err(Box::new(bincode::ErrorKind::Custom(
            "non-canonical Ethereum input".into(),
        )));
    }
    Ok(input)
}

/// Encode the exact public bytes committed by the benchmark guest.
/// # Errors
/// Returns an error if bincode serialization fails.
pub fn encode_result(result: &EthereumBlockResult) -> bincode::Result<Vec<u8>> {
    bincode::serialize(result)
}

struct CanonicalBytes<'a>(&'a [u8]);

impl Write for CanonicalBytes<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.strip_prefix(bytes).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "non-canonical Ethereum input")
        })?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
