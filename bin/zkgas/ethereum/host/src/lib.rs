//! Independent Ethereum workload acquisition, native quoting and CPU measurement.
pub mod capture;
pub mod native;
pub mod report;
#[cfg(feature = "sp1")]
pub mod sp1;
