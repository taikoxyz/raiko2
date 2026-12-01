//! Bounded file handling and identities for native measurement tools.
#[cfg(feature = "fixture")]
pub mod fixture;

use anyhow::{Context, Result, ensure};
use bincode::Options;
use raiko2_primitives_shasta::GuestInput;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use tempfile::NamedTempFile;

pub const MAX_GUEST_INPUT_BYTES: u64 = 512 * 1024 * 1024;

/// Read a bounded regular file through one descriptor, rejecting final symlinks and FIFOs.
pub fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= max_bytes,
        "input must be a bounded regular file"
    );
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max_bytes, "input byte limit exceeded");
    Ok(bytes)
}

/// Reject invalid destinations before expensive work; publication still checks for races.
pub fn validate_new_file_destination(path: &Path) -> Result<()> {
    (|| -> Result<()> {
        ensure!(path.file_name().is_some(), "output must have a filename");
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        ensure!(
            parent.metadata()?.is_dir(),
            "output parent must be a directory"
        );
        match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => anyhow::bail!("output must be a new file"),
        }
    })()
    .with_context(|| format!("validate output destination {}", path.display()))
}

/// Publish a complete file at a fresh name in its destination directory.
pub fn write_new_file(path: &Path, bytes: &[u8], max_bytes: u64) -> Result<()> {
    ensure!(
        bytes.len() as u64 <= max_bytes,
        "output byte limit exceeded"
    );
    validate_new_file_destination(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .with_context(|| format!("publish new output {}", path.display()))?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

pub fn decode_canonical_guest_input(bytes: &[u8]) -> Result<GuestInput> {
    ensure!(
        bytes.len() as u64 <= MAX_GUEST_INPUT_BYTES,
        "input byte limit exceeded"
    );
    let input: GuestInput = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .with_limit(MAX_GUEST_INPUT_BYTES)
        .deserialize(bytes)
        .context("decode current-format GuestInput")?;
    ensure!(
        bincode::serialize(&input)? == bytes,
        "noncanonical GuestInput"
    );
    Ok(input)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(Debug, Serialize)]
pub struct ExecutableIdentity {
    pub sha256: String,
    pub package_version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirty: Option<bool>,
}

/// Hash the running image, even when its original pathname has been replaced on Linux.
pub fn executable_identity() -> Result<ExecutableIdentity> {
    #[cfg(target_os = "linux")]
    let mut file = File::open("/proc/self/exe")?;
    #[cfg(not(target_os = "linux"))]
    let mut file = File::open(std::env::current_exe()?)?;
    let mut digest = Sha256::new();
    std::io::copy(&mut file, &mut digest)?;
    Ok(ExecutableIdentity {
        sha256: hex::encode(digest.finalize()),
        package_version: env!("CARGO_PKG_VERSION"),
        source_revision: option_env!("ZKGAS_SOURCE_REVISION"),
        dirty: option_env!("ZKGAS_SOURCE_DIRTY")
            .map(str::parse)
            .transpose()?,
    })
}
