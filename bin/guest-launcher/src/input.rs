use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use bincode::Options;
use raiko2_primitives_shasta::GuestInput;
use risc0_zkvm::sha::{Impl, Sha256};
use serde::Serialize;

const MAX_INPUT_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub(super) struct CanonicalInputIdentity {
    input_format: &'static str,
    canonical_input_sha256: String,
    canonical_input_bytes: usize,
}

/// Compare canonical serialization to the supplied bytes without allocating a second buffer.
struct CompareBytes<'a>(&'a [u8]);

impl Write for CompareBytes<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.strip_prefix(buf).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "noncanonical GuestInput bincode",
            )
        })?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn read_canonical(path: &Path) -> Result<(GuestInput, CanonicalInputIdentity)> {
    // Opening a named pipe can block before descriptor metadata becomes available.
    let file_type = path
        .metadata()
        .with_context(|| format!("stat {}", path.display()))?
        .file_type();
    ensure!(file_type.is_file(), "bincode input must be a regular file");
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "bincode input must be a regular file");
    ensure!(
        metadata.len() <= MAX_INPUT_BYTES,
        "bincode input exceeds 512 MiB"
    );
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_INPUT_BYTES,
        "bincode input exceeds 512 MiB"
    );

    let input: GuestInput = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .deserialize(&bytes)
        .context("decode Shasta GuestInput bincode")?;
    let mut remaining = CompareBytes(&bytes);
    bincode::serialize_into(&mut remaining, &input)
        .context("verify canonical GuestInput bincode")?;
    ensure!(remaining.0.is_empty(), "noncanonical GuestInput bincode");
    let identity = CanonicalInputIdentity {
        input_format: "bincode",
        canonical_input_sha256: alloy_primitives::hex::encode(Impl::hash_bytes(&bytes).as_bytes()),
        canonical_input_bytes: bytes.len(),
    };
    Ok((input, identity))
}
