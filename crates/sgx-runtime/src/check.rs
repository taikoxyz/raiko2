//! Validation helpers for SGX lifecycle state.

use anyhow::{Result, ensure};

use crate::{
    bootstrap::{BootstrapData, load_bootstrap_data, public_key, public_key_to_address},
    config::{GlobalOpts, RuntimeMode},
    tee::{GramineProvider, TeeProvider},
};

/// Validate that lifecycle state is usable for the selected runtime mode.
///
/// # Errors
///
/// Returns an error for an alternate Tee secrets path or when `tee` mode bootstrap metadata
/// or the SGX private key cannot be loaded or do not belong together.
/// `native` mode succeeds without SGX lifecycle files.
pub fn check(opts: &GlobalOpts) -> Result<()> {
    opts.validate()?;
    match opts.mode {
        RuntimeMode::Tee => {
            let metadata = load_bootstrap_data(&opts.config_dir)?;
            check_with_provider(&GramineProvider::new(), &metadata)
        }
        RuntimeMode::Native => Ok(()),
    }
}

/// Validate that the SGX private key can be read and is the one that the metadata describes.
///
/// # Errors
///
/// Returns an error when the private key cannot be loaded or has another instance address.
pub fn check_with_provider<P: TeeProvider>(provider: &P, metadata: &BootstrapData) -> Result<()> {
    let address = public_key_to_address(&public_key(&provider.load_private_key()?));
    ensure!(
        address == metadata.new_instance,
        "the private key belongs to instance {address}, but bootstrap.json describes {}",
        metadata.new_instance
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use alloy_primitives::Address;
    use secp256k1::SecretKey;

    use super::{check, check_with_provider};
    use crate::{
        bootstrap::{BootstrapData, public_key, public_key_to_address},
        config::{GlobalOpts, RuntimeMode},
        tee::TeeProvider,
    };

    struct FailingProvider;

    impl TeeProvider for FailingProvider {
        fn save_private_key(&self, _key: &SecretKey) -> anyhow::Result<()> {
            unreachable!("unused in test")
        }

        fn load_private_key(&self) -> anyhow::Result<SecretKey> {
            anyhow::bail!("missing bootstrap key")
        }

        fn load_quote(&self, _instance_address: Address) -> anyhow::Result<Vec<u8>> {
            unreachable!("unused in test")
        }
    }

    struct OkProvider;

    impl TeeProvider for OkProvider {
        fn save_private_key(&self, _key: &SecretKey) -> anyhow::Result<()> {
            unreachable!("unused in test")
        }

        fn load_private_key(&self) -> anyhow::Result<SecretKey> {
            SecretKey::from_slice(&[7u8; 32]).map_err(Into::into)
        }

        fn load_quote(&self, _instance_address: Address) -> anyhow::Result<Vec<u8>> {
            unreachable!("unused in test")
        }
    }

    #[test]
    fn check_fails_when_private_key_is_missing() {
        let err = check_with_provider(&FailingProvider, &BootstrapData::default())
            .expect_err("missing bootstrap");
        assert!(err.to_string().contains("missing bootstrap key"));
    }

    #[test]
    fn check_requires_the_key_that_the_metadata_describes() {
        let key = OkProvider.load_private_key().expect("test key");
        let mut metadata = BootstrapData {
            new_instance: public_key_to_address(&public_key(&key)),
            ..BootstrapData::default()
        };
        check_with_provider(&OkProvider, &metadata).expect("matching key");

        metadata.new_instance = Address::repeat_byte(1);
        check_with_provider(&OkProvider, &metadata).expect_err("key of another instance");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "raiko2-sgx-runtime-check-{name}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    #[test]
    fn native_mode_check_is_noop_without_bootstrap_files() {
        let opts = GlobalOpts {
            mode: RuntimeMode::Native,
            config_dir: temp_dir("native-config"),
            secret_dir: temp_dir("native-secret"),
        };

        check(&opts).expect("native check");
    }

    #[test]
    fn tee_check_rejects_an_alternate_secret_directory_before_reading_metadata() {
        let root = temp_dir("tee-path-validation");
        let opts = GlobalOpts {
            mode: RuntimeMode::Tee,
            config_dir: root.join("missing-config"),
            secret_dir: root.join("plaintext"),
        };

        let error = check(&opts).expect_err("reject alternate Tee directory");
        assert!(error.to_string().contains("--secret-dir"));
        std::fs::remove_dir_all(root).expect("remove isolated directory");
    }
}
