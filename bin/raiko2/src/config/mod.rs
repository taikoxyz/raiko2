//! Configuration management for Raiko V2.

use crate::cli::Cli;
use anyhow::{Context, Result, bail};
use raiko2_pipeline::PipelineKey;
use raiko2_primitives::ProofType;
use serde::Deserialize;
use std::path::Path;

mod preflight;
mod prover;
mod queue;
mod rpc;
mod runtime;
mod server;

pub use preflight::PreflightConfig;
#[cfg(all(test, feature = "etna-host"))]
pub(crate) use prover::EtnaNetwork;
#[cfg(feature = "etna-host")]
pub(crate) use prover::EtnaProverConfig;
pub use prover::ProverConfig;
pub use queue::QueueConfig;
pub use raiko2_pipeline::{GuestSystem, RunnerKind};
pub use rpc::{NetworkPairConfig, ResolvedNetworkPair, RpcConfig};
pub use runtime::{PreflightCacheMode, RuntimeConfig, RuntimeStoreBackend};
#[cfg(test)]
pub use server::{ServerAclConfig, ServerAclKey};
pub use server::{ServerAclFeature, ServerConfig};

#[cfg(test)]
use raiko2_provider::L2ProviderKind;

/// Full application configuration.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub rpc: RpcConfig,
    pub prover: ProverConfig,
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub queue: QueueConfig,
    #[serde(default)]
    pub preflight: PreflightConfig,
}

impl Config {
    /// Load configuration from CLI arguments and optional config file.
    pub fn load(cli: &Cli) -> Result<Self> {
        if std::env::var_os("RAIKO2_PROVER").is_some() {
            anyhow::bail!(
                "RAIKO2_PROVER is no longer supported; use prover routes in the config file or RAIKO2_PROVER_ROUTES"
            );
        }
        let mut config = if let Some(config_path) = &cli.config {
            Self::from_file(config_path)?
        } else {
            Self::default()
        };

        // Override with CLI arguments
        if let Some(host) = &cli.host {
            config.server.host.clone_from(host);
        }
        if let Some(port) = cli.port {
            config.server.port = port;
        }

        if let Some(l1_rpc) = &cli.l1_rpc {
            override_single_rpc_pair(&mut config.rpc, |pair| pair.l1_rpc = Some(l1_rpc.clone()))?;
        }
        if let Some(l2_rpc) = &cli.l2_rpc {
            override_single_rpc_pair(&mut config.rpc, |pair| {
                pair.l2_rpc = Some(l2_rpc.clone());
            })?;
        }
        if let Some(timeout_ms) = cli.rpc_timeout_ms {
            config.rpc.client.timeout_ms = timeout_ms;
        }
        if let Some(concurrency_limit) = cli.rpc_concurrency_limit {
            config.rpc.client.concurrency_limit = concurrency_limit;
        }
        if let Some(max_attempts) = cli.rpc_retry_max_attempts {
            config.rpc.client.retry.max_attempts = max_attempts;
        }
        if let Some(initial_backoff_ms) = cli.rpc_retry_initial_backoff_ms {
            config.rpc.client.retry.initial_backoff_ms = initial_backoff_ms;
        }
        if let Some(cu_per_second) = cli.rpc_retry_cu_per_second {
            config.rpc.client.retry.compute_units_per_second = cu_per_second;
        }

        if let Some(routes) = &cli.prover_routes {
            let routes = routes.parse().map_err(|e: String| anyhow::anyhow!(e))?;
            config.prover.apply_routes_override(&routes);
        }
        if let Some(base_url) = &cli.remote_sgx_base_url {
            config.prover.sgx.base_url.clone_from(base_url);
        }
        if let Some(base_url) = &cli.remote_sgx_sgxgeth_base_url {
            config.prover.sgxgeth.base_url.clone_from(base_url);
        }
        if let Some(timeout_ms) = cli.remote_sgx_timeout_ms {
            config.prover.sgx.timeout_ms = timeout_ms;
            config.prover.sgxgeth.timeout_ms = timeout_ms;
        }

        if let Some(queue_workers) = cli.queue_workers {
            config.queue.workers = queue_workers;
        }
        if let Some(interval_ms) = cli.queue_maintenance_interval_ms {
            config.queue.maintenance_interval_ms = interval_ms;
        }

        config.validate()?;

        Ok(config)
    }

    /// Load configuration from a TOML file.
    ///
    /// Singleton TOML tables shaped as `{ env = "NAME" }` are resolved from
    /// the process environment before the configuration is deserialized.
    pub fn from_file(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file: {}", path.display()))?;
        let mut value: toml::Value = toml::from_str(&content)
            .with_context(|| format!("Failed to parse config file: {}", path.display()))?;
        let contains_environment_references = resolve_environment_references(&mut value)
            .with_context(|| {
                format!(
                    "Failed to resolve environment references in config file: {}",
                    path.display()
                )
            })?;
        let config: Self = value.try_into().map_err(|error| {
            if contains_environment_references {
                anyhow::anyhow!(
                    "Failed to decode config file: {}: schema error details were redacted because configuration contains environment references",
                    path.display()
                )
            } else {
                anyhow::Error::new(error)
                    .context(format!("Failed to decode config file: {}", path.display()))
            }
        })?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        self.server
            .validate()
            .context("Server configuration error")?;
        let resolved_pairs = self
            .rpc
            .validate_base()
            .context("RPC configuration error")?;
        self.prover
            .validate()
            .context("Prover configuration error")?;
        if let Some(etna) = self.prover.enabled_etna() {
            let deployment = etna.network.deployment();
            let pair = resolved_pairs
                .iter()
                .find(|pair| {
                    etna.serves(pair)
                        && pair.l1_chain_id() == deployment.l1_chain_id
                        && pair.l2_chain_id() == deployment.l2_chain_id
                })
                .with_context(|| {
                    format!(
                        "prover.etna requires the built-in {}/{} RPC pair",
                        deployment.network, deployment.l1_network
                    )
                })?;
            if let Some(route) = self.prover.etna_lane(PipelineKey::EtnaSp1) {
                rpc::validate_sp1_verifier_pairs(std::slice::from_ref(pair))
                    .context("SP1 verifier RPC pair configuration error")?;
                anyhow::ensure!(
                    route.runner != RunnerKind::Network || pair.sp1_system().is_some(),
                    "prover.etna.sp1_verifier with prover.sp1.prover=network requires sp1_verifier_rpc_url and sp1_verifier_address for {}",
                    pair.key
                );
            }
        }
        self.runtime
            .validate()
            .context("Runtime configuration error")?;
        self.queue.validate().context("Queue configuration error")?;

        if self.prover.is_enabled(ProofType::Sp1) {
            rpc::validate_sp1_verifier_pairs(&resolved_pairs)
                .context("SP1 verifier RPC pair configuration error")?;
        }

        self.preflight
            .validate(&resolved_pairs)
            .context("Preflight configuration error")?;
        Ok(())
    }
}

/// Resolve explicit environment references in a TOML value tree.
///
/// Only a singleton table shaped as `{ env = "NAME" }` is a reference. This
/// keeps ordinary strings literal, avoids shell-style interpolation, and
/// resolves values before typed configuration deserialization.
fn resolve_environment_references(value: &mut toml::Value) -> Result<bool> {
    let environment = match value {
        toml::Value::Table(table) if table.len() == 1 && table.contains_key("env") => {
            match table.get("env") {
                Some(toml::Value::String(name)) if !name.trim().is_empty() => Some(name.clone()),
                Some(toml::Value::String(_)) => {
                    bail!("config environment reference name must not be empty");
                }
                Some(_) => {
                    bail!("config environment reference `env` value must be a string");
                }
                None => unreachable!("environment reference table contains env"),
            }
        }
        _ => None,
    };

    if let Some(environment) = environment {
        let resolved = std::env::var_os(&environment)
            .ok_or_else(|| {
                anyhow::anyhow!("config environment variable `{environment}` is not available")
            })?
            .into_string()
            .map_err(|_| {
                anyhow::anyhow!(
                    "config environment variable `{environment}` must contain valid Unicode"
                )
            })?;
        if resolved.is_empty() {
            bail!("config environment variable `{environment}` must not be empty");
        }
        *value = toml::Value::String(resolved);
        return Ok(true);
    }

    let mut contains_environment_references = false;
    match value {
        toml::Value::Array(values) => {
            for value in values {
                contains_environment_references |= resolve_environment_references(value)?;
            }
        }
        toml::Value::Table(values) => {
            for (_, value) in values.iter_mut() {
                contains_environment_references |= resolve_environment_references(value)?;
            }
        }
        _ => {}
    }

    Ok(contains_environment_references)
}

fn override_single_rpc_pair(
    rpc_config: &mut RpcConfig,
    update: impl FnOnce(&mut NetworkPairConfig),
) -> Result<()> {
    let [pair] = rpc_config.pairs.as_mut_slice() else {
        anyhow::bail!("RPC CLI endpoint overrides require exactly one rpc.pairs entry");
    };
    update(pair);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, lock_test_cli_environment};
    use clap::Parser;
    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn write_temp_config(contents: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        path.push(format!("raiko2-config-{nanos}.toml"));
        std::fs::write(&path, contents).expect("write temp config");
        path
    }

    struct ConfigTestEnvironment {
        _legacy_prover_guard: EnvVarGuard,
        _env_lock: std::sync::MutexGuard<'static, ()>,
    }

    impl ConfigTestEnvironment {
        fn new() -> Self {
            let env_lock = lock_test_cli_environment();
            let legacy_prover_guard = EnvVarGuard::remove("RAIKO2_PROVER");
            Self {
                _legacy_prover_guard: legacy_prover_guard,
                _env_lock: env_lock,
            }
        }
    }

    fn load_config_toml(contents: &str) -> Result<Config> {
        let _environment = ConfigTestEnvironment::new();
        let path = write_temp_config(contents);
        let cli = Cli::parse_from(["raiko2", "--config", path.to_str().expect("path utf8")]);
        let result = Config::load(&cli);
        std::fs::remove_file(path).expect("remove temp config");
        result
    }

    const LOCAL_RPCS: &str = r#"
l1_rpc = "http://localhost:8545"
l2_rpc = "http://localhost:9545"
"#;

    fn config_toml(pair_fields: &str, extra_tables: &str) -> String {
        format!(
            r#"
[server]
host = "127.0.0.1"
port = 9090

[[rpc.pairs]]
network = "taiko_hoodi"
l1_network = "hoodi"
{pair_fields}

[prover.native]
enabled = true

[runtime]
environment = "test"
namespace = "raiko2-test"

[runtime.store]
backend = "memory"

{extra_tables}
"#
        )
    }

    fn workspace_config(path: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path)
    }

    fn set_routes(config: &mut Config, routes: &str) {
        config
            .prover
            .apply_routes_override(&routes.parse().expect("valid prover routes"));
    }

    fn route_override_config() -> &'static str {
        r#"
[server]
host = "127.0.0.1"
port = 9090

[rpc]
pairs = [
  { network = "taiko_hoodi", l1_network = "hoodi", l1_rpc = "http://localhost:8545", l2_rpc = "http://localhost:9545" },
]

[prover.risc0]
enabled = true
runner = "local"

[prover.sp1]
enabled = true
prover = "local"

[prover.sgx]
base_url = "http://localhost:8080"
timeout_ms = 300000

[runtime]
environment = "test"
namespace = "raiko2-test"

[runtime.store]
backend = "memory"
"#
    }

    struct EnvVarGuard {
        key: &'static str,
        previous: Option<OsString>,
    }

    impl EnvVarGuard {
        #[allow(unsafe_code)]
        fn set(key: &'static str, value: impl AsRef<OsStr>) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: callers hold the shared test CLI environment lock.
            unsafe { std::env::set_var(key, value) };
            Self { key, previous }
        }

        #[allow(unsafe_code)]
        fn remove(key: &'static str) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: callers hold the shared test CLI environment lock.
            unsafe { std::env::remove_var(key) };
            Self { key, previous }
        }
    }

    impl Drop for EnvVarGuard {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            if let Some(previous) = &self.previous {
                // SAFETY: the guard is dropped before the shared environment lock.
                unsafe { std::env::set_var(self.key, previous) };
            } else {
                // SAFETY: the guard is dropped before the shared environment lock.
                unsafe { std::env::remove_var(self.key) };
            }
        }
    }

    #[test]
    fn test_server_config_default() {
        let config = ServerConfig::default();
        assert_eq!(config.host, "0.0.0.0");
        assert_eq!(config.port, 8080);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_config_example_validates() {
        let _env_lock = lock_test_cli_environment();
        let path = workspace_config("config.example.toml");
        let config = Config::from_file(&path).expect("parse config.example.toml");
        config.validate().expect("validate config.example.toml");
    }

    #[test]
    fn config_file_resolves_environment_references() {
        let _env_lock = lock_test_cli_environment();
        let _l1_rpc_guard = EnvVarGuard::set("RAIKO2_TEST_L1_RPC", "http://l1.example.test:8545");
        let _l2_rpc_guard = EnvVarGuard::set("RAIKO2_TEST_L2_RPC", "http://l2.example.test:8545");
        let _sgx_url_guard =
            EnvVarGuard::set("RAIKO2_TEST_SGX_URL", "http://sgx.example.test:8080");
        let _acl_key_guard = EnvVarGuard::set("RAIKO2_TEST_ACL_KEY", "test-only-acl-key");
        let path = write_temp_config(
            r#"
[server]
host = "127.0.0.1"
port = 9090

[server.acl]
keys = [
  { id = "submit", key = { env = "RAIKO2_TEST_ACL_KEY" }, allow = ["prover.submit"] },
]

[rpc]
pairs = [
  { network = "taiko_hoodi", l1_network = "hoodi", l1_rpc = { env = "RAIKO2_TEST_L1_RPC" }, l2_rpc = { env = "RAIKO2_TEST_L2_RPC" } },
]

[prover.native]
enabled = true

[prover.sgx]
enabled = true
base_url = { env = "RAIKO2_TEST_SGX_URL" }
timeout_ms = 300000

[runtime]
environment = "test"
namespace = "raiko2-test"

[runtime.store]
backend = "memory"
"#,
        );

        let config = Config::from_file(&path).expect("parse environment references");
        config.validate().expect("validate environment references");
        assert_eq!(
            config.rpc.pairs[0].l1_rpc.as_deref(),
            Some("http://l1.example.test:8545")
        );
        assert_eq!(
            config.rpc.pairs[0].l2_rpc.as_deref(),
            Some("http://l2.example.test:8545")
        );
        assert_eq!(config.prover.sgx.base_url, "http://sgx.example.test:8080");
        assert_eq!(config.server.acl.keys[0].key, "test-only-acl-key");
        std::fs::remove_file(path).expect("remove temp config");
    }

    #[test]
    fn config_file_rejects_missing_environment_reference() {
        let _env_lock = lock_test_cli_environment();
        let _missing_guard = EnvVarGuard::remove("RAIKO2_TEST_MISSING_ENV");
        let config = config_toml("l1_rpc = { env = \"RAIKO2_TEST_MISSING_ENV\" }", "");
        let path = write_temp_config(&config);

        let error = Config::from_file(&path).expect_err("missing environment variable must fail");
        assert!(format!("{error:#}").contains("RAIKO2_TEST_MISSING_ENV"));
        std::fs::remove_file(path).expect("remove temp config");
    }

    #[test]
    fn config_file_rejects_empty_environment_reference() {
        let _env_lock = lock_test_cli_environment();
        let _empty_guard = EnvVarGuard::set("RAIKO2_TEST_EMPTY_ENV", "");
        let config = config_toml("l1_rpc = { env = \"RAIKO2_TEST_EMPTY_ENV\" }", "");
        let path = write_temp_config(&config);

        let error = Config::from_file(&path).expect_err("empty environment variable must fail");
        let error = format!("{error:#}");
        assert!(error.contains("RAIKO2_TEST_EMPTY_ENV"));
        assert!(error.contains("must not be empty"));
        std::fs::remove_file(path).expect("remove temp config");
    }

    #[test]
    fn config_file_rejects_invalid_environment_reference_shape() {
        let config = config_toml("l1_rpc = { env = 42 }", "");
        let path = write_temp_config(&config);

        let error = Config::from_file(&path).expect_err("non-string environment name must fail");
        assert!(format!("{error:#}").contains("env` value must be a string"));
        std::fs::remove_file(path).expect("remove temp config");
    }

    #[test]
    fn config_file_redacts_environment_values_from_decode_errors() {
        let _env_lock = lock_test_cli_environment();
        let secret = "decode-error-secret";
        let _secret_guard = EnvVarGuard::set("RAIKO2_TEST_DECODE_SECRET", secret);
        let path = write_temp_config(
            &config_toml(LOCAL_RPCS, "").replace("9090", "{ env = \"RAIKO2_TEST_DECODE_SECRET\" }"),
        );

        let error = Config::from_file(&path).expect_err("wrong field type must fail");
        let full_error = format!("{error:#}");
        let debug_error = format!("{error:?}");
        assert!(full_error.contains("schema error details were redacted"));
        assert!(!full_error.contains(secret));
        assert!(!debug_error.contains(secret));
        std::fs::remove_file(path).expect("remove temp config");
    }

    #[cfg(unix)]
    #[test]
    fn config_file_redacts_non_unicode_environment_values() {
        use std::os::unix::ffi::OsStringExt;

        let _env_lock = lock_test_cli_environment();
        let marker = "non-unicode-secret";
        let value = OsString::from_vec(b"non-unicode-secret-\xff".to_vec());
        let _value_guard = EnvVarGuard::set("RAIKO2_TEST_NON_UNICODE_ENV", &value);
        let config = config_toml("l1_rpc = { env = \"RAIKO2_TEST_NON_UNICODE_ENV\" }", "");
        let path = write_temp_config(&config);

        let error = Config::from_file(&path).expect_err("non-Unicode environment value must fail");
        let full_error = format!("{error:#}");
        let debug_error = format!("{error:?}");
        assert!(full_error.contains("RAIKO2_TEST_NON_UNICODE_ENV"));
        assert!(full_error.contains("must contain valid Unicode"));
        assert!(!full_error.contains(marker));
        assert!(!debug_error.contains(marker));
        std::fs::remove_file(path).expect("remove temp config");
    }

    #[test]
    fn test_docker_compose_config_validates() {
        let path = workspace_config("docker/config.compose.toml");
        let config = Config::from_file(&path).expect("parse docker config");
        config.validate().expect("validate docker config");
    }

    fn acl_key(id: &str, key: &str, allow: ServerAclFeature) -> ServerAclKey {
        ServerAclKey {
            id: id.to_string(),
            key: key.to_string(),
            allow: vec![allow],
            rate_limit_per_minute: None,
        }
    }

    fn server_config(keys: Vec<ServerAclKey>) -> ServerConfig {
        ServerConfig {
            acl: ServerAclConfig { keys },
            ..Default::default()
        }
    }

    #[test]
    fn test_server_config_debug_redacts_api_keys() {
        let config = server_config(vec![acl_key(
            "ops-clear",
            "secret-clear-key",
            ServerAclFeature::ProverClear,
        )]);

        let debug = format!("{config:?}");
        assert!(!debug.contains("secret-clear-key"));
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn test_server_config_invalid_clear_api_key() {
        let config = server_config(vec![acl_key(
            "ops-clear",
            "",
            ServerAclFeature::ProverClear,
        )]);
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_server_config_invalid_empty_acl_allow() {
        let config = server_config(vec![ServerAclKey {
            allow: vec![],
            ..acl_key(
                "ops-clear",
                "secret-clear-key",
                ServerAclFeature::ProverClear,
            )
        }]);
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_server_config_invalid_zero_acl_rate_limit() {
        let config = server_config(vec![ServerAclKey {
            rate_limit_per_minute: Some(0),
            ..acl_key(
                "submit",
                "secret-submit-key",
                ServerAclFeature::ProverSubmit,
            )
        }]);
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_server_config_rejects_duplicate_acl_ids() {
        let config = server_config(vec![
            acl_key("ops", "secret-clear-key", ServerAclFeature::ProverClear),
            acl_key("ops", "secret-submit-key", ServerAclFeature::ProverSubmit),
        ]);
        let err = config.validate().expect_err("duplicate ACL id");
        assert!(err.to_string().contains("id must be unique"));
    }

    #[test]
    fn test_server_config_rejects_duplicate_acl_keys() {
        let config = server_config(vec![
            acl_key(
                "ops-clear",
                "shared-secret-key",
                ServerAclFeature::ProverClear,
            ),
            acl_key(
                "ops-submit",
                "shared-secret-key",
                ServerAclFeature::ProverSubmit,
            ),
        ]);
        let err = config.validate().expect_err("duplicate ACL key");
        assert!(err.to_string().contains("key must be unique"));
    }

    #[test]
    fn test_server_config_invalid_host() {
        let config = ServerConfig {
            host: String::new(),
            port: 8080,
            acl: ServerAclConfig::default(),
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_server_config_invalid_port() {
        let config = ServerConfig {
            host: "localhost".to_string(),
            port: 0,
            acl: ServerAclConfig::default(),
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_rpc_config_valid_urls() {
        let mut config = RpcConfig::default();
        config.pairs[0].l1_rpc = Some("https://eth.llamarpc.com".to_string());
        config.pairs[0].l2_rpc = Some("wss://taiko-rpc.example.com".to_string());
        config.pairs[0].l2_witness_rpc = Some("https://witness.taiko-rpc.example.com".to_string());
        assert!(config.validate_base().is_ok());
    }

    #[test]
    fn test_rpc_config_invalid_l1_url() {
        let mut config = RpcConfig::default();
        config.pairs[0].l1_rpc = Some("not-a-valid-url".to_string());
        let result = config.validate_base();
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("l1_rpc"));
    }

    #[test]
    fn test_rpc_config_rejects_partial_sp1_verifier_pair() {
        let mut config = RpcConfig::default();
        config.pairs[0].sp1_verifier_rpc_url = Some("https://verifier.example.com".to_string());

        let pairs = config
            .validate_base()
            .expect("base RPC configuration should be valid");
        let result = rpc::validate_sp1_verifier_pairs(&pairs);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("taiko_hoodi/hoodi: sp1_verifier_address must be set")
        );
    }

    #[test]
    fn test_rpc_config_accepts_complete_sp1_verifier_pair() {
        let mut config = RpcConfig::default();
        config.pairs[0].sp1_verifier_rpc_url = Some("https://verifier.example.com".to_string());
        config.pairs[0].sp1_verifier_address =
            Some("0x0000000000000000000000000000000000000001".to_string());

        let pairs = config
            .validate_base()
            .expect("base RPC configuration should be valid");
        assert!(rpc::validate_sp1_verifier_pairs(&pairs).is_ok());
    }

    #[test]
    fn test_rpc_config_rejects_zero_sp1_verifier_address() {
        let mut config = RpcConfig::default();
        config.pairs[0].sp1_verifier_rpc_url = Some("https://verifier.example.com".to_string());
        config.pairs[0].sp1_verifier_address =
            Some("0x0000000000000000000000000000000000000000".to_string());

        let pairs = config
            .validate_base()
            .expect("base RPC configuration should be valid");
        let result = rpc::validate_sp1_verifier_pairs(&pairs);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("taiko_hoodi/hoodi: sp1_verifier_address must not be the zero address")
        );
    }

    #[test]
    fn test_rpc_config_requires_pairs() {
        let config = RpcConfig {
            pairs: Vec::new(),
            ..Default::default()
        };
        assert!(config.validate_base().is_err());
    }

    #[test]
    fn config_validate_skips_pair_sp1_when_route_disabled() {
        let mut config = Config::default();
        set_routes(&mut config, "native/local");
        config.rpc.pairs[0].sp1_verifier_rpc_url = Some("not a URL".to_string());
        config.rpc.pairs[0].sp1_verifier_address =
            Some("0x0000000000000000000000000000000000000001".to_string());

        config
            .validate()
            .expect("disabled SP1 settings must not reject startup");
    }

    #[test]
    fn config_validate_rejects_pair_sp1_when_route_enabled() {
        let mut config = Config::default();
        set_routes(&mut config, "sp1/local");
        config.rpc.pairs[0].sp1_verifier_rpc_url = Some("not a URL".to_string());
        config.rpc.pairs[0].sp1_verifier_address =
            Some("0x0000000000000000000000000000000000000001".to_string());

        let err = config
            .validate()
            .expect_err("enabled SP1 settings must be validated");
        assert!(
            err.chain()
                .any(|source| source.to_string().contains("sp1_verifier_rpc_url"))
        );
    }

    #[test]
    fn configless_load_uses_default_native_route() {
        let _environment = ConfigTestEnvironment::new();
        let _config_guard = EnvVarGuard::remove("RAIKO2_CONFIG");
        let _routes_guard = EnvVarGuard::remove("RAIKO2_PROVER_ROUTES");
        let cli = Cli::parse_from(["raiko2"]);

        let config = Config::load(&cli).expect("configless load should use default routes");
        assert_eq!(
            config.prover.iter_routes().collect::<Vec<_>>(),
            vec![(ProofType::Native, RunnerKind::Local)]
        );
    }

    #[test]
    fn configless_load_rejects_legacy_prover_env_with_routes_override() {
        let _env_lock = lock_test_cli_environment();
        let _config_guard = EnvVarGuard::remove("RAIKO2_CONFIG");
        let _routes_guard = EnvVarGuard::remove("RAIKO2_PROVER_ROUTES");
        let _legacy_guard = EnvVarGuard::set("RAIKO2_PROVER", "sgx/remote");
        let cli = Cli::parse_from(["raiko2", "--prover-routes", "native/local"]);

        let err = Config::load(&cli).expect_err("legacy prover env must be rejected");
        assert!(
            err.to_string()
                .contains("RAIKO2_PROVER is no longer supported"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn prover_routes_cli_override_replaces_file_enablement() {
        let _environment = ConfigTestEnvironment::new();
        let path = write_temp_config(route_override_config());
        let cli = Cli::parse_from([
            "raiko2",
            "--config",
            path.to_str().expect("path utf8"),
            "--prover-routes",
            "native/local",
        ]);

        let config = Config::load(&cli).expect("config load");
        assert_eq!(
            config.prover.iter_routes().collect::<Vec<_>>(),
            vec![(raiko2_primitives::ProofType::Native, RunnerKind::Local)]
        );

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn prover_routes_env_override_replaces_file_enablement() {
        let _environment = ConfigTestEnvironment::new();
        let path = write_temp_config(route_override_config());
        let _routes_guard = EnvVarGuard::set("RAIKO2_PROVER_ROUTES", "sgx/remote");
        let cli = Cli::parse_from(["raiko2", "--config", path.to_str().expect("path utf8")]);

        let config = Config::load(&cli).expect("config load");
        assert_eq!(
            config.prover.iter_routes().collect::<Vec<_>>(),
            vec![(raiko2_primitives::ProofType::Sgx, RunnerKind::Remote)]
        );

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn prover_routes_cli_override_rejects_duplicate_entries() {
        let _environment = ConfigTestEnvironment::new();
        let cli = Cli::parse_from(["raiko2", "--prover-routes", "risc0/local,risc0/local"]);

        let err = Config::load(&cli).expect_err("duplicate route override must fail");
        assert!(err.to_string().contains("duplicate prover route"));
    }

    #[test]
    fn file_config_requires_explicit_runtime_environment() {
        let error = toml::from_str::<Config>(
            "[server]\nhost = \"127.0.0.1\"\nport = 9090\n[rpc]\n[prover]\n",
        )
        .expect_err("runtime section must be explicit in deployment config");
        assert!(error.to_string().contains("missing field `runtime`"));
    }

    #[test]
    fn test_sgx_remote_route_accepts_sgxgeth_only_config() {
        let mut config = Config::default();
        set_routes(&mut config, "sgxgeth/remote");
        config.prover.sgxgeth.base_url = "http://127.0.0.1:8090".to_string();
        config.prover.sgxgeth.timeout_ms = 30_000;

        assert!(config.prover.validate().is_ok());
    }

    #[test]
    fn test_sgx_remote_route_env_overrides_remote_sgx_config() {
        let _environment = ConfigTestEnvironment::new();
        let config_toml = r#"
[server]
host = "0.0.0.0"
port = 8080

[rpc]
pairs = [
  { network = "taiko_mainnet", l1_network = "ethereum", l1_rpc = "http://localhost:8545", l2_rpc = "http://localhost:9545" },
]

[prover.sgx]
enabled = true
base_url = "http://127.0.0.1:8080"
timeout_ms = 300000

[prover.sgxgeth]
enabled = true
base_url = "http://127.0.0.1:8090"
timeout_ms = 300001

[queue]
workers = 1
maintenance_interval_ms = 200

[runtime]
environment = "test"
namespace = "raiko2-test"

[runtime.store]
backend = "memory"
"#;
        let path = write_temp_config(config_toml);
        let _base_url_guard =
            EnvVarGuard::set("RAIKO2_REMOTE_SGX_BASE_URL", "http://127.0.0.1:19090");
        let _sgxgeth_base_url_guard = EnvVarGuard::set(
            "RAIKO2_REMOTE_SGX_SGXGETH_BASE_URL",
            "http://127.0.0.1:19091",
        );
        let _timeout_guard = EnvVarGuard::set("RAIKO2_REMOTE_SGX_TIMEOUT_MS", "12345");

        let cli = Cli::parse_from(["raiko2", "--config", path.to_str().expect("path utf8")]);

        let config = Config::load(&cli).expect("config load");
        assert_eq!(config.prover.sgx.base_url, "http://127.0.0.1:19090");
        assert_eq!(config.prover.sgxgeth.base_url, "http://127.0.0.1:19091");
        assert_eq!(config.prover.sgx.timeout_ms, 12_345);
        assert_eq!(config.prover.sgxgeth.timeout_ms, 12_345);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_risc0_execution_po2_must_be_non_zero() {
        let mut config = Config::default();
        set_routes(&mut config, "risc0/local");
        config.prover.risc0.execution_po2 = 0;

        let err = config.prover.validate().expect_err("zero po2 should fail");
        assert!(err.to_string().contains("execution_po2"));
    }

    #[test]
    fn test_config_loads_risc0_execution_po2() {
        let config = load_config_toml(&config_toml(
            LOCAL_RPCS,
            r#"
[prover.risc0]
enabled = true
runner = "local"
execution_po2 = 24
"#,
        ))
        .expect("config load");
        assert_eq!(config.prover.risc0.execution_po2, 24);
    }

    #[test]
    fn test_config_file_values_are_not_overridden_by_cli_defaults() {
        let config = load_config_toml(&config_toml(LOCAL_RPCS, "")).expect("config load");
        assert_eq!(config.server.host, "127.0.0.1");
        assert_eq!(config.server.port, 9090);
        let pair = config
            .rpc
            .resolve_pair("taiko_hoodi", "hoodi")
            .expect("resolved pair");
        assert_eq!(pair.l1_chain_id(), 560_048);
        assert_eq!(pair.l2_chain_id(), 167_013);
        assert_eq!(
            config.prover.runner(raiko2_primitives::ProofType::Native),
            Some(RunnerKind::Local)
        );
    }

    #[test]
    fn test_cli_sp1_network_route_updates_sp1_execution_selector() {
        let _environment = ConfigTestEnvironment::new();
        let cli = Cli::parse_from(["raiko2", "--prover-routes", "sp1/network"]);

        let config = Config::load(&cli).expect("config load");
        assert_eq!(
            config.prover.runner(raiko2_primitives::ProofType::Sp1),
            Some(RunnerKind::Network)
        );
        assert_eq!(
            config.prover.sp1.prover,
            raiko2_prover::sp1_config::ProverMode::Network
        );
    }

    #[test]
    fn test_pairs_only_config_loads_without_legacy_rpc_fields() {
        let config = load_config_toml(&config_toml(
            LOCAL_RPCS,
            "[rpc.client]\nconcurrency_limit = 24\n[rpc.client.retry]\nmax_attempts = 7\n",
        ))
        .expect("config load");
        let pair = config
            .rpc
            .resolve_pair("taiko_hoodi", "hoodi")
            .expect("resolved pair");
        assert_eq!(pair.l1_rpc, "http://localhost:8545");
        assert_eq!(pair.l2_rpc, "http://localhost:9545");
        assert_eq!(pair.l2_provider, L2ProviderKind::Reth);
        assert_eq!(pair.l2_witness_rpc, "http://localhost:9545");
        assert_eq!(pair.l1_chain_id(), 560_048);
        assert_eq!(pair.l2_chain_id(), 167_013);
        let client = config.rpc.client;
        assert_eq!((client.timeout_ms, client.concurrency_limit), (600_000, 24));
        assert_eq!(client.retry.max_attempts, 7);
        assert_eq!(client.retry.initial_backoff_ms, 1_000);
        assert_eq!(client.retry.compute_units_per_second, 1_000);
    }

    #[test]
    fn test_l2_rpc_cli_override_preserves_configured_witness_rpc() {
        let _environment = ConfigTestEnvironment::new();
        let pair_fields = format!("{LOCAL_RPCS}l2_witness_rpc = \"http://localhost:9547\"");
        let path = write_temp_config(&config_toml(&pair_fields, ""));
        let cli = Cli::parse_from([
            "raiko2",
            "--config",
            path.to_str().expect("path utf8"),
            "--l2-rpc",
            "http://localhost:9555",
        ]);

        let config = Config::load(&cli).expect("config load");
        let pair = config
            .rpc
            .resolve_pair("taiko_hoodi", "hoodi")
            .expect("resolved pair");
        assert_eq!(pair.l2_rpc, "http://localhost:9555");
        assert_eq!(pair.l2_witness_rpc, "http://localhost:9547");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_config_rejects_unknown_fields() {
        for config in [
            config_toml(LOCAL_RPCS, "").replace("[server]", "[server]\nunexpected = true"),
            config_toml(LOCAL_RPCS, "[rpc.client]\nunexpected = true\n"),
            config_toml(LOCAL_RPCS, "[rpc.client.retry]\nunexpected = true\n"),
        ] {
            let err = load_config_toml(&config).expect_err("unknown config field must fail");
            assert!(
                err.chain()
                    .any(|source| source.to_string().contains("unknown field")),
                "unexpected error: {err}"
            );
        }
    }

    #[test]
    fn test_config_rejects_legacy_queue_retry_table() {
        let err = load_config_toml(&config_toml(
            LOCAL_RPCS,
            "[queue]\n[queue.retry]\nstrategy = \"fixed\"\n",
        ))
        .expect_err("legacy queue retry config must fail");
        assert!(
            err.chain()
                .any(|source| source.to_string().contains("unknown field")),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_config_file_rejects_geth_l2_providers() {
        for value in ["geth", "geth_local_witness"] {
            let pair_fields = format!("{LOCAL_RPCS}l2_provider = \"{value}\"");
            let err = load_config_toml(&config_toml(&pair_fields, ""))
                .expect_err("geth cannot serve tx-list witnesses");

            assert!(
                format!("{err:#}").contains("debug_executionWitnessForTxList"),
                "unexpected error: {err:#}"
            );
        }
    }

    #[test]
    fn test_config_file_accepts_preflight_verify_checkpoint_l2_rpc_map() {
        let config = load_config_toml(&config_toml(
            LOCAL_RPCS,
            "[preflight.verify_checkpoint_l2_rpcs]\ntaiko_hoodi = \"https://verify.hoodi.example\"\n",
        ))
        .expect("config load");
        assert_eq!(
            config
                .preflight
                .verify_checkpoint_l2_rpcs
                .get("taiko_hoodi")
                .map(String::as_str),
            Some("https://verify.hoodi.example")
        );
    }

    #[test]
    fn test_config_rejects_preflight_verify_checkpoint_rpc_for_ambiguous_network() {
        let config_toml = r#"
[server]
host = "0.0.0.0"
port = 8080

[rpc]
pairs = [
  { network = "taiko_dev", l1_network = "hoodi", l1_rpc = "https://ethereum-hoodi-rpc.publicnode.com", l2_rpc = "https://rpc.hoodi.taiko.xyz" },
  { network = "taiko_dev", l1_network = "ethereum", l1_rpc = "https://ethereum-rpc.publicnode.com", l2_rpc = "https://rpc.mainnet.taiko.xyz" },
]

[preflight.verify_checkpoint_l2_rpcs]
taiko_dev = "https://verify.dev.example"

[prover.native]
enabled = true

[runtime]
environment = "test"
namespace = "raiko2-test"

[runtime.store]
backend = "memory"
"#;

        let err =
            load_config_toml(config_toml).expect_err("ambiguous network verify rpc must fail");
        let err_text = format!("{err:#}");
        assert!(
            err_text.contains("ambiguous") && err_text.contains("taiko_dev"),
            "unexpected error: {err_text}"
        );
    }

    #[test]
    fn test_is_valid_url() {
        assert!(super::rpc::is_valid_url("http://localhost:8545"));
        assert!(super::rpc::is_valid_url("https://eth.llamarpc.com"));
        assert!(super::rpc::is_valid_url("ws://localhost:8546"));
        assert!(super::rpc::is_valid_url("wss://rpc.example.com"));
        assert!(!super::rpc::is_valid_url("localhost:8545"));
        assert!(!super::rpc::is_valid_url("ftp://files.example.com"));
        assert!(!super::rpc::is_valid_url("http://"));
        assert!(!super::rpc::is_valid_url("https://"));
        assert!(!super::rpc::is_valid_url("http:///"));
        assert!(!super::rpc::is_valid_url("http://localhost:bad-port"));
        assert!(!super::rpc::is_valid_url(""));
    }
}
