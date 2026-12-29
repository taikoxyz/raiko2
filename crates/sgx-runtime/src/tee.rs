//! Gramine-backed SGX TEE access helpers.

use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

use alloy_primitives::{Address, keccak256};
use anyhow::{Context, Result};
use secp256k1::SecretKey;

use crate::config::{PRIV_KEY_FILENAME, TEE_SECRET_DIR};

const ATTESTATION_QUOTE_DEVICE_FILE: &str = "/dev/attestation/quote";
const ATTESTATION_USER_REPORT_DATA_DEVICE_FILE: &str = "/dev/attestation/user_report_data";

pub trait TeeProvider {
    fn save_private_key(&self, key: &SecretKey) -> Result<()>;
    fn load_private_key(&self) -> Result<SecretKey>;
    fn load_quote(&self, instance_address: Address) -> Result<Vec<u8>>;
}

#[derive(Clone, Debug)]
pub(crate) struct GramineProvider {
    quote_device_path: PathBuf,
    user_report_data_device_path: PathBuf,
}

impl GramineProvider {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            quote_device_path: PathBuf::from(ATTESTATION_QUOTE_DEVICE_FILE),
            user_report_data_device_path: PathBuf::from(ATTESTATION_USER_REPORT_DATA_DEVICE_FILE),
        }
    }
    fn write_user_report_data(&self, instance_address: Address) -> Result<()> {
        let mut payload = instance_address.to_vec();
        payload.resize(64, 0);
        let mut file = OpenOptions::new()
            .write(true)
            .open(&self.user_report_data_device_path)
            .with_context(|| {
                format!(
                    "open {} for writing user report data",
                    self.user_report_data_device_path.display()
                )
            })?;
        file.write_all(&payload).context("write user report data")?;
        Ok(())
    }
}

impl TeeProvider for GramineProvider {
    fn save_private_key(&self, key: &SecretKey) -> Result<()> {
        save_private_key_at(Path::new(TEE_SECRET_DIR), key)
    }

    fn load_private_key(&self) -> Result<SecretKey> {
        load_private_key_at(Path::new(TEE_SECRET_DIR))
    }

    fn load_quote(&self, instance_address: Address) -> Result<Vec<u8>> {
        self.write_user_report_data(instance_address)?;
        let mut file = fs::File::open(&self.quote_device_path)
            .with_context(|| format!("open quote device {}", self.quote_device_path.display()))?;
        let mut quote = Vec::new();
        file.read_to_end(&mut quote).context("read quote")?;
        Ok(quote)
    }
}

// The directory argument is internal filesystem plumbing for isolated tests. The Gramine
// provider always supplies the immutable encrypted mount, never a CLI-selected directory.
#[allow(unsafe_code)]
fn open_private_key(directory: &Path, write: bool) -> Result<File> {
    let key_path = directory.join(PRIV_KEY_FILENAME);
    let directory_fd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(directory)
        .map_err(|error| {
            let context = format!(
                "open encrypted secrets directory {} for private key {}: {error} (ErrorKind::{:?})",
                directory.display(),
                key_path.display(),
                error.kind()
            );
            anyhow::Error::new(error).context(context)
        })?;
    let filename = CString::new(PRIV_KEY_FILENAME).context("encode private key filename")?;
    // O_EXCL: the key of a registered instance cannot be recovered after it is overwritten.
    // O_NONBLOCK prevents a substituted FIFO from hanging lifecycle operations.
    let flags = libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | if write {
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL
        } else {
            libc::O_RDONLY
        };
    // SAFETY: the directory FD and NUL-terminated filename remain valid for this call;
    // openat returns an owned FD on success, with creation permissions restricted to 0600.
    let fd = unsafe {
        libc::openat(
            directory_fd.as_raw_fd(),
            filename.as_ptr(),
            flags,
            // mode_t is narrower than int on Apple; C varargs require integer promotion.
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        let context = format!(
            "open private key {} without following symlinks: {error} (ErrorKind::{:?})",
            key_path.display(),
            error.kind()
        );
        return Err(anyhow::Error::new(error).context(context));
    }
    // SAFETY: openat returned a fresh valid owned FD; File is its only owner and closes it.
    let file = unsafe { File::from_raw_fd(fd) };
    anyhow::ensure!(
        file.metadata()
            .context("inspect private key file")?
            .is_file(),
        "private key must be a regular file"
    );
    Ok(file)
}

fn save_private_key_at(directory: &Path, key: &SecretKey) -> Result<()> {
    let mut file = open_private_key(directory, true)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .context("restrict private key permissions")?;
    file.write_all(&key.secret_bytes())
        .context("write private key")
}

fn load_private_key_at(directory: &Path) -> Result<SecretKey> {
    let mut file = open_private_key(directory, false)?;
    let mut bytes = [0; 32];
    file.read_exact(&mut bytes)
        .context("read 32-byte private key")?;
    let mut trailing = [0];
    anyhow::ensure!(
        file.read(&mut trailing)
            .context("check private key length")?
            == 0,
        "private key must contain exactly 32 bytes"
    );
    SecretKey::from_byte_array(&bytes).context("decode private key")
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NativeProvider;

impl NativeProvider {
    fn private_key() -> Result<SecretKey> {
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(keccak256(b"raiko2:native-sgx-provider").as_slice());
        SecretKey::from_byte_array(&bytes).context("decode native proof private key")
    }
}

impl TeeProvider for NativeProvider {
    fn save_private_key(&self, _key: &SecretKey) -> Result<()> {
        Ok(())
    }

    fn load_private_key(&self) -> Result<SecretKey> {
        Self::private_key()
    }

    fn load_quote(&self, _instance_address: Address) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::PathBuf,
    };

    use secp256k1::SecretKey;

    use super::{load_private_key_at, save_private_key_at};

    struct TemporaryDirectory(PathBuf);

    impl TemporaryDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "raiko2-sgx-key-file-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            fs::create_dir(&path).expect("create isolated directory");
            Self(path)
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_key_errors_identify_the_key_path_and_os_error() {
        let root = TemporaryDirectory::new();
        for directory in [&root.0, &root.0.join("missing-directory")] {
            let error = load_private_key_at(directory).expect_err("missing key must fail");
            let diagnostic = error.to_string();
            assert!(diagnostic.contains(&directory.join("priv.key").display().to_string()));
            assert!(diagnostic.contains("NotFound"));
            assert!(diagnostic.contains(&format!("os error {}", libc::ENOENT)));
            assert_eq!(
                error
                    .downcast_ref::<std::io::Error>()
                    .and_then(std::io::Error::raw_os_error),
                Some(libc::ENOENT),
                "the original OS error must remain in the error chain"
            );
        }
    }

    #[test]
    #[allow(unsafe_code)]
    fn unreadable_key_errors_preserve_permission_denied_without_key_contents() {
        let root = TemporaryDirectory::new();
        let key_path = root.0.join("priv.key");
        let contents = [7; 32];
        fs::write(&key_path, contents).expect("write deterministic test bytes");
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o0)).expect("deny read access");
        let result = load_private_key_at(&root.0);
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).expect("restore access");
        // A privileged test runner may bypass DAC permissions; ordinary callers must fail.
        if result.is_ok() {
            // SAFETY: geteuid has no arguments or memory preconditions.
            assert_eq!(
                unsafe { libc::geteuid() },
                0,
                "only root may bypass file permissions"
            );
            return;
        }
        let error = result.expect_err("unreadable key must fail");
        let diagnostic = error.to_string();
        assert!(diagnostic.contains(&key_path.display().to_string()));
        assert!(diagnostic.contains("PermissionDenied"));
        assert!(diagnostic.contains(&format!("os error {}", libc::EACCES)));
        assert!(!diagnostic.contains(&hex::encode(contents)));
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::raw_os_error),
            Some(libc::EACCES)
        );
    }

    #[test]
    fn saving_a_key_rejects_a_symlink_without_overwriting_its_target() {
        let root = TemporaryDirectory::new();
        let key_dir = root.0.join("key-store");
        fs::create_dir(&key_dir).expect("create key directory");
        let outside = root.0.join("outside");
        fs::write(&outside, b"public sentinel").expect("write public sentinel");
        symlink(&outside, key_dir.join("priv.key")).expect("create test symlink");
        let key = SecretKey::from_byte_array(&[7; 32]).expect("test key");

        assert!(
            save_private_key_at(&key_dir, &key).is_err(),
            "symlink must be rejected"
        );
        assert!(
            fs::read(outside).expect("read public sentinel") == b"public sentinel",
            "the symlink target must remain unchanged"
        );
    }

    #[test]
    fn loading_a_key_rejects_a_symlink() {
        let root = TemporaryDirectory::new();
        let key_dir = root.0.join("key-store");
        fs::create_dir(&key_dir).expect("create key directory");
        let outside = root.0.join("outside");
        fs::write(&outside, [7; 32]).expect("write deterministic test bytes");
        symlink(&outside, key_dir.join("priv.key")).expect("create test symlink");
        assert!(
            load_private_key_at(&key_dir).is_err(),
            "symlink must be rejected"
        );
    }

    #[test]
    fn key_roundtrip_restricts_permissions() {
        let root = TemporaryDirectory::new();
        let key = SecretKey::from_byte_array(&[7; 32]).expect("test key");

        save_private_key_at(&root.0, &key).expect("save key");
        let loaded = load_private_key_at(&root.0).expect("load key");
        assert!(
            loaded == key,
            "key must roundtrip without displaying its contents"
        );
        let metadata = fs::metadata(root.0.join("priv.key")).expect("metadata");
        assert_eq!(metadata.len(), 32);
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn saving_a_key_keeps_an_existing_key() {
        let root = TemporaryDirectory::new();
        let registered = SecretKey::from_byte_array(&[7; 32]).expect("test key");
        save_private_key_at(&root.0, &registered).expect("save key");

        let replacement = SecretKey::from_byte_array(&[8; 32]).expect("test key");
        let error = save_private_key_at(&root.0, &replacement).expect_err("key exists");
        assert!(error.to_string().contains("AlreadyExists"), "{error}");
        assert_eq!(load_private_key_at(&root.0).expect("load key"), registered);
    }

    #[test]
    fn key_reads_reject_short_long_and_invalid_encodings() {
        let root = TemporaryDirectory::new();
        for bytes in [vec![7; 31], vec![7; 33], vec![0; 32]] {
            fs::write(root.0.join("priv.key"), bytes).expect("write invalid test contents");
            assert!(
                load_private_key_at(&root.0).is_err(),
                "invalid key must be rejected"
            );
        }
    }

    #[test]
    fn key_io_rejects_a_symlink_directory_and_nonregular_key_file() {
        let root = TemporaryDirectory::new();
        let actual = root.0.join("actual");
        fs::create_dir(&actual).expect("create real directory");
        let link = root.0.join("link");
        symlink(&actual, &link).expect("create directory symlink");
        let key = SecretKey::from_byte_array(&[7; 32]).expect("test key");
        assert!(save_private_key_at(&link, &key).is_err());
        assert!(load_private_key_at(&link).is_err());
        fs::create_dir(actual.join("priv.key")).expect("directory in place of key file");
        assert!(save_private_key_at(&actual, &key).is_err());
        assert!(load_private_key_at(&actual).is_err());
    }
}
