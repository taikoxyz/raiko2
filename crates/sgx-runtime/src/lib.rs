//! SGX runtime helpers for the dedicated `raiko2-sgx-prover` binary.

#![allow(clippy::redundant_pub_crate)]

mod aggregation;
/// Bootstrap lifecycle support.
pub mod bootstrap;
/// Lifecycle validation support.
pub mod check;
/// Runtime configuration support.
pub use raiko2_sgx_ipc::config;
mod etna;
mod proposal;
mod protocol;
mod startup;
mod tee;
mod worker;

pub use worker::run_worker;

pub use bootstrap::{
    BootstrapData, RegisteredInstanceIds, bootstrap, load_bootstrap_data,
    load_registered_instance_ids, public_key_to_address, save_bootstrap_data,
    save_registered_instance_ids,
};
pub use check::check;
pub use config::{
    DEFAULT_NATIVE_INSTANCE_ID, GlobalOpts, RuntimeMode, ServeOpts, ServiceConfig,
    resolve_service_config,
};
