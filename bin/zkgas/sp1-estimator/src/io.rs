use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).context("inspect input")?;
    ensure!(
        metadata.is_file() && metadata.len() <= limit,
        "input must be a regular file of at most {limit} bytes"
    );
    let file = File::open(path).context("open input")?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= limit,
        "input type or size changed"
    );
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "input exceeded size limit while reading"
    );
    Ok(bytes)
}

pub(crate) fn executable_sha256() -> Result<String> {
    #[cfg(target_os = "linux")]
    let mut file = File::open("/proc/self/exe")?;
    #[cfg(not(target_os = "linux"))]
    let mut file = File::open(std::env::current_exe()?)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) struct AtomicOutput {
    file: tempfile::NamedTempFile,
    destination: PathBuf,
}

impl AtomicOutput {
    pub(crate) fn destination(&self) -> &Path {
        &self.destination
    }
}

pub(crate) fn reserve(path: &Path) -> Result<AtomicOutput> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = fs::canonicalize(parent).context("resolve output parent")?;
    let destination = parent.join(path.file_name().context("output needs a filename")?);
    match fs::symlink_metadata(&destination) {
        Ok(_) => anyhow::bail!("output already exists"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect output"),
    }
    Ok(AtomicOutput {
        file: tempfile::NamedTempFile::new_in(parent).context("prepare new output")?,
        destination,
    })
}

pub(crate) fn write_json(mut output: AtomicOutput, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(output.file.as_file_mut(), value)?;
    output.file.write_all(b"\n")?;
    output.file.as_file().sync_all().context("sync report")?;
    output
        .file
        .persist_noclobber(&output.destination)
        .map_err(|error| error.error)
        .context("publish new output")?;
    File::open(
        output
            .destination
            .parent()
            .context("missing output parent")?,
    )?
    .sync_all()
    .context("sync output directory")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_output_does_not_publish_empty_or_partial_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        let output = reserve(&path).unwrap();
        assert!(!path.exists());
        drop(output);
        assert!(!path.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn complete_json_publish_is_atomic_and_does_not_clobber_a_racing_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        let output = reserve(&path).unwrap();
        fs::write(&path, b"winner").unwrap();
        assert!(write_json(output, &serde_json::json!({"value": 1})).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"winner");
        fs::remove_file(&path).unwrap();
        let output = reserve(&path).unwrap();
        write_json(output, &serde_json::json!({"value": 1})).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"value\":1}\n");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn bounded_regular_input_and_exclusive_output() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.bin");
        fs::write(&input, b"abc").unwrap();
        assert_eq!(read_regular(&input, 3).unwrap(), b"abc");
        assert!(read_regular(&input, 2).is_err());
        assert!(read_regular(dir.path(), 100).is_err());
        assert!(reserve(&input).is_err());
        assert_eq!(fs::read(&input).unwrap(), b"abc");
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&input, &link).unwrap();
            assert!(read_regular(&link, 3).is_err());
        }
    }
}
