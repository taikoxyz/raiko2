//! Independent Ethereum workload acquisition, native quoting and CPU measurement.
pub mod capture;
mod capture_diagnostic;
pub mod native;
pub mod report;
#[cfg(feature = "sp1")]
pub mod sp1;
