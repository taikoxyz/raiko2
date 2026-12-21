//! Configuration types for the dedicated SGX runtime.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, ensure};
use clap::{Args, ValueEnum};

/// Public registration metadata keyed by fork.
pub type RegisteredInstanceIds = std::collections::BTreeMap<String, u64>;

/// Read public registration metadata when there is no CLI override.
///
/// # Errors
/// Fails if the mapping is absent or malformed.
pub fn load_registered_instance_ids(config_dir: &Path) -> Result<RegisteredInstanceIds> {
    let path = config_dir.join(REGISTERED_INFO_FILENAME);
    let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("decode {}", path.display()))
}

/// Bootstrap metadata filename.
pub const BOOTSTRAP_INFO_FILENAME: &str = "bootstrap.json";
/// Registered instance ids filename.
pub const REGISTERED_INFO_FILENAME: &str = "registered.json";
/// SGX private key filename.
pub const PRIV_KEY_FILENAME: &str = "priv.key";
/// Immutable encrypted mount in the production Gramine manifest.
pub const TEE_SECRET_DIR: &str = "/var/lib/raiko2/sgx/secrets";

const DEFAULT_RAIKO2_SGX_CONFIG_SUBDIR: &str = ".config/raiko2/sgx/config";
/// Default operator budget for covered Etna blocks.
pub const DEFAULT_ETNA_MAX_BLOCKS: usize = 64;
const DEFAULT_FORK: &str = "shasta";
const DEFAULT_LISTEN_ADDR: &str = "0.0.0.0:8080";
/// Native-mode fallback instance id used when no explicit id is provided.
pub const DEFAULT_NATIVE_INSTANCE_ID: u32 = 0xDEAD_C0DE;

/// Runtime execution mode for the dedicated SGX prover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum RuntimeMode {
    /// Run inside Gramine and load SGX quote material.
    #[default]
    Tee,
    /// Skip TEE attestation and use the fixed native signer identity.
    Native,
}

/// Global SGX runtime directories.
#[derive(Clone, Debug, Args)]
pub struct GlobalOpts {
    /// Runtime mode used by the dedicated SGX prover.
    #[arg(long, env = "RAIKO2_SGX_MODE", value_enum, default_value_t = RuntimeMode::Tee)]
    pub mode: RuntimeMode,
    /// Directory containing bootstrap metadata.
    #[arg(long, default_value_os_t = default_config_dir())]
    pub config_dir: PathBuf,
    /// Private key directory; Tee mode requires the manifest's encrypted secrets mount.
    #[arg(long, default_value_os_t = default_secret_dir())]
    pub secret_dir: PathBuf,
}

impl Default for GlobalOpts {
    fn default() -> Self {
        Self {
            mode: RuntimeMode::Tee,
            config_dir: default_config_dir(),
            secret_dir: default_secret_dir(),
        }
    }
}

impl GlobalOpts {
    /// Validate paths before lifecycle I/O or HTTP startup.
    ///
    /// # Errors
    ///
    /// Rejects a caller-selected signing key directory in Tee mode.
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.mode != RuntimeMode::Tee || self.secret_dir == Path::new(TEE_SECRET_DIR),
            "--secret-dir cannot be changed in tee mode: use {TEE_SECRET_DIR}, the Gramine encrypted secrets mount"
        );
        Ok(())
    }
}

/// Serve mode options.
#[derive(Clone, Debug, Args)]
pub struct ServeOpts {
    /// Socket address to bind the server to.
    #[arg(long, default_value = DEFAULT_LISTEN_ADDR)]
    pub listen_addr: String,
    /// Fork name used to resolve a registered instance id when one is not supplied directly.
    #[arg(long, default_value = DEFAULT_FORK)]
    pub fork: String,
    /// Optional SGX instance id override.
    #[arg(long)]
    pub instance_id: Option<u32>,
    /// Maximum covered blocks accepted by the Etna endpoint.
    #[arg(long, value_parser = parse_etna_max_blocks)]
    pub etna_max_blocks: Option<usize>,
}

impl Default for ServeOpts {
    fn default() -> Self {
        Self {
            listen_addr: DEFAULT_LISTEN_ADDR.to_string(),
            fork: DEFAULT_FORK.to_string(),
            instance_id: None,
            etna_max_blocks: None,
        }
    }
}

/// Resolved runtime configuration for serving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceConfig {
    /// Socket address bound by the server.
    pub listen_addr: String,
    /// Named fork used to resolve the instance id.
    pub fork: String,
    /// Registered SGX instance id used in produced proofs.
    pub instance_id: u32,
    /// Operator budget for covered Etna blocks; never read from a proving request.
    pub etna_max_blocks: usize,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            listen_addr: String::new(),
            fork: String::new(),
            instance_id: 0,
            etna_max_blocks: DEFAULT_ETNA_MAX_BLOCKS,
        }
    }
}

fn parse_etna_max_blocks(value: &str) -> std::result::Result<usize, String> {
    value
        .parse::<std::num::NonZeroUsize>()
        .map(std::num::NonZeroUsize::get)
        .map_err(|err| format!("Etna max blocks must be a positive usize: {err}"))
}

/// Default config directory for SGX bootstrap artifacts.
#[must_use]
pub fn default_config_dir() -> PathBuf {
    default_dir(DEFAULT_RAIKO2_SGX_CONFIG_SUBDIR)
}

/// Default secrets directory for the SGX private key.
#[must_use]
pub fn default_secret_dir() -> PathBuf {
    PathBuf::from(TEE_SECRET_DIR)
}

/// Resolve the serving configuration, preferring an explicit instance id and
/// falling back to the registered fork mapping created after bootstrap.
///
/// # Errors
///
/// Returns an error for an alternate Tee secrets path, a zero Etna block budget, or when
/// the registered mapping cannot be loaded, lacks the requested fork, or overflows `u32`.
pub fn resolve_service_config(
    global_opts: &GlobalOpts,
    serve_opts: &ServeOpts,
) -> Result<ServiceConfig> {
    global_opts.validate()?;
    // Etna-only environment settings must not prevent other fork services from starting.
    let etna_max_blocks = if serve_opts.fork.eq_ignore_ascii_case("etna") {
        let limit = match serve_opts.etna_max_blocks {
            Some(limit) => limit,
            None => match std::env::var("RAIKO2_SGX_ETNA_MAX_BLOCKS") {
                Ok(value) => parse_etna_max_blocks(&value).map_err(anyhow::Error::msg)?,
                Err(std::env::VarError::NotPresent) => DEFAULT_ETNA_MAX_BLOCKS,
                Err(err) => return Err(err).context("read RAIKO2_SGX_ETNA_MAX_BLOCKS"),
            },
        };
        ensure!(limit > 0, "Etna max blocks must be positive");
        limit
    } else {
        DEFAULT_ETNA_MAX_BLOCKS
    };
    let instance_id = if let Some(instance_id) = serve_opts.instance_id {
        instance_id
    } else if global_opts.mode == RuntimeMode::Native {
        DEFAULT_NATIVE_INSTANCE_ID
    } else {
        let registered =
            load_registered_instance_ids(&global_opts.config_dir).with_context(|| {
                format!(
                    "load registered instance ids from {}",
                    global_opts.config_dir.display()
                )
            })?;
        let resolved = registered
            .get(&serve_opts.fork)
            .or_else(|| registered.get(&serve_opts.fork.to_ascii_lowercase()))
            .copied()
            .ok_or_else(|| {
                anyhow!(
                    "registered instance id for fork {:?} not found",
                    serve_opts.fork
                )
            })?;
        u32::try_from(resolved).map_err(|_| {
            anyhow!(
                "registered instance id for fork {:?} overflows u32",
                serve_opts.fork
            )
        })?
    };

    Ok(ServiceConfig {
        listen_addr: serve_opts.listen_addr.clone(),
        fork: serve_opts.fork.clone(),
        instance_id,
        etna_max_blocks,
    })
}

fn default_dir(subdir: &str) -> PathBuf {
    std::env::var_os("HOME")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join(subdir)
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_NATIVE_INSTANCE_ID, GlobalOpts, RuntimeMode, ServeOpts, default_config_dir,
        default_secret_dir, resolve_service_config,
    };
    fn temp_dir(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "raiko2-sgx-runtime-config-{name}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    #[test]
    fn serve_opts_accept_operator_etna_max_blocks() {
        use clap::Parser;

        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOpts,
        }

        let cli = Cli::try_parse_from([
            "sgx-runtime",
            "--fork",
            "etna",
            "--instance-id",
            "7",
            "--etna-max-blocks",
            "100",
        ])
        .expect("operator can configure the Etna block limit");

        assert_eq!(cli.serve.fork, "etna");
        assert_eq!(cli.serve.instance_id, Some(7));
        assert_eq!(cli.serve.etna_max_blocks, Some(100));
    }

    #[test]
    fn serve_opts_reject_invalid_etna_block_limits() {
        use clap::Parser;

        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOpts,
        }

        for value in [
            "0",
            "-1",
            "not-a-number",
            "9999999999999999999999999999999999999999",
        ] {
            assert!(
                Cli::try_parse_from(["sgx-runtime", "--etna-max-blocks", value]).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn etna_block_limit_environment_precedence_uses_isolated_processes() {
        for (fork, environment, cli, expected) in [
            ("etna", None, None, "64"),
            ("etna", Some("100"), None, "100"),
            ("etna", Some("100"), Some("101"), "101"),
            ("etna", Some("100"), Some("64"), "64"),
            ("etna", Some("0"), None, "invalid"),
            ("etna", Some("0"), Some("101"), "101"),
            ("etna", Some("invalid"), None, "invalid"),
            ("etna", Some(""), None, "invalid"),
            (
                "etna",
                Some("9999999999999999999999999999999999999999"),
                None,
                "invalid",
            ),
            ("shasta", Some("0"), None, "64"),
            ("shasta", Some("invalid"), None, "64"),
            ("shasta", Some(""), None, "64"),
            (
                "shasta",
                Some("9999999999999999999999999999999999999999"),
                None,
                "64",
            ),
            ("ETNA", Some("100"), None, "100"),
        ] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "config::tests::etna_block_limit_environment_child",
                    "--nocapture",
                ])
                .env_remove("RAIKO2_SGX_ETNA_MAX_BLOCKS")
                .env_remove("RAIKO2_TEST_ETNA_BLOCK_LIMIT_CLI")
                .env("RAIKO2_TEST_ETNA_BLOCK_LIMIT_EXPECTED", expected)
                .env("RAIKO2_TEST_ETNA_BLOCK_LIMIT_FORK", fork);
            if let Some(value) = environment {
                child.env("RAIKO2_SGX_ETNA_MAX_BLOCKS", value);
            }
            if let Some(value) = cli {
                child.env("RAIKO2_TEST_ETNA_BLOCK_LIMIT_CLI", value);
            }
            let output = child.output().expect("run isolated parser test");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("etna-block-limit-child-verified"),
                "isolated parser test did not complete: {}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(
                output.status.success(),
                "environment={environment:?} cli={cli:?}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn etna_block_limit_environment_child() {
        use clap::Parser;

        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOpts,
        }
        let Ok(expected) = std::env::var("RAIKO2_TEST_ETNA_BLOCK_LIMIT_EXPECTED") else {
            return;
        };
        let fork = std::env::var("RAIKO2_TEST_ETNA_BLOCK_LIMIT_FORK").unwrap();
        let mut args = vec!["sgx-runtime".to_owned(), "--fork".to_owned(), fork];
        if let Ok(value) = std::env::var("RAIKO2_TEST_ETNA_BLOCK_LIMIT_CLI") {
            args.extend(["--etna-max-blocks".to_owned(), value]);
        }
        let parsed = Cli::try_parse_from(args).unwrap();
        let global = GlobalOpts {
            mode: RuntimeMode::Native,
            ..GlobalOpts::default()
        };
        let resolved = resolve_service_config(&global, &parsed.serve);
        if expected == "invalid" {
            assert!(resolved.is_err());
        } else {
            assert_eq!(
                resolved.unwrap().etna_max_blocks,
                expected.parse::<usize>().unwrap()
            );
        }
        println!("etna-block-limit-child-verified");
    }

    #[test]
    fn resolves_operator_limit_and_rejects_zero_before_registration_reads() {
        let global = GlobalOpts {
            config_dir: temp_dir("no-registration"),
            ..GlobalOpts::default()
        };
        let mut serve = ServeOpts {
            fork: "etna".to_owned(),
            instance_id: Some(7),
            etna_max_blocks: Some(100),
            ..ServeOpts::default()
        };
        assert_eq!(
            resolve_service_config(&global, &serve)
                .unwrap()
                .etna_max_blocks,
            100
        );
        assert_eq!(ServeOpts::default().etna_max_blocks, None);
        assert_eq!(super::ServiceConfig::default().etna_max_blocks, 64);
        serve.instance_id = None;
        serve.etna_max_blocks = Some(0);
        let error = resolve_service_config(&global, &serve).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Etna max blocks must be positive"),
            "{error:#}"
        );
    }

    #[test]
    fn shasta_ignores_programmatic_etna_limit_before_registration() {
        let global = GlobalOpts {
            mode: RuntimeMode::Native,
            ..GlobalOpts::default()
        };
        let serve = ServeOpts {
            fork: "shasta".to_owned(),
            etna_max_blocks: Some(0),
            ..ServeOpts::default()
        };
        assert_eq!(
            resolve_service_config(&global, &serve)
                .unwrap()
                .etna_max_blocks,
            64
        );
    }

    #[test]
    fn default_config_dir_uses_raiko2_sgx_namespace() {
        let dir = default_config_dir();
        let raw = dir.to_string_lossy();
        assert!(raw.contains(".config/raiko2/sgx/config"), "{raw}");
    }

    #[test]
    fn tee_default_secret_dir_is_the_encrypted_manifest_mount() {
        assert_eq!(
            default_secret_dir(),
            std::path::Path::new("/var/lib/raiko2/sgx/secrets")
        );
    }

    #[test]
    fn tee_serving_rejects_a_plaintext_secret_directory() {
        let global_opts = GlobalOpts {
            secret_dir: std::path::PathBuf::from("/var/lib/raiko2/sgx/config"),
            ..GlobalOpts::default()
        };
        let serve_opts = ServeOpts {
            instance_id: Some(7),
            ..ServeOpts::default()
        };

        let result = resolve_service_config(&global_opts, &serve_opts);
        assert!(result.is_err(), "Tee must reject a plaintext key directory");
    }

    #[test]
    fn native_mode_accepts_custom_directories() {
        let options = GlobalOpts {
            mode: RuntimeMode::Native,
            secret_dir: std::path::PathBuf::from("unused-native-key-directory"),
            ..GlobalOpts::default()
        };
        let config =
            resolve_service_config(&options, &ServeOpts::default()).expect("native config");
        assert_eq!(config.instance_id, DEFAULT_NATIVE_INSTANCE_ID);
    }

    #[test]
    fn resolve_service_config_prefers_explicit_instance_id() {
        let global_opts = GlobalOpts::default();
        let serve_opts = ServeOpts {
            instance_id: Some(7),
            ..ServeOpts::default()
        };

        let config = resolve_service_config(&global_opts, &serve_opts).expect("service config");
        assert_eq!(config.instance_id, 7);
    }

    #[test]
    fn resolve_service_config_uses_registered_fork_mapping() {
        let config_dir = temp_dir("registered");
        std::fs::write(
            config_dir.join(super::REGISTERED_INFO_FILENAME),
            br#"{"shasta":3131899904,"CustomFork":42}"#,
        )
        .expect("save mapping");
        let global_opts = GlobalOpts {
            mode: RuntimeMode::Tee,
            config_dir,
            secret_dir: default_secret_dir(),
        };
        for (fork, expected) in [
            ("shasta", 3_131_899_904),
            ("SHASTA", 3_131_899_904),
            ("CustomFork", 42),
        ] {
            let serve_opts = ServeOpts {
                fork: fork.to_owned(),
                ..ServeOpts::default()
            };
            let config = resolve_service_config(&global_opts, &serve_opts).expect("service config");
            assert_eq!(config.instance_id, expected);
        }
    }

    #[test]
    fn resolve_service_config_uses_native_default_instance_id_without_registration() {
        let global_opts = GlobalOpts {
            mode: RuntimeMode::Native,
            config_dir: temp_dir("native-default"),
            secret_dir: default_secret_dir(),
        };
        let serve_opts = ServeOpts::default();

        let config = resolve_service_config(&global_opts, &serve_opts).expect("service config");
        assert_eq!(config.instance_id, DEFAULT_NATIVE_INSTANCE_ID);
    }
}
