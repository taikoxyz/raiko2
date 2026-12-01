//! Admission policies for labelled offline replay.
use alethia_reth_evm::zk_gas::{
    meter::ZkGasMeter, schedule::ZkGasSchedule, unzen::UNZEN_ZK_GAS_SCHEDULE,
};
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

static EVM_GAS_ONLY_SCHEDULE: ZkGasSchedule = ZkGasSchedule {
    block_limit: u64::MAX,
    ..UNZEN_ZK_GAS_SCHEDULE
};

/// The admission profile is independent of reserve collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionProfile {
    LegacyUnzen,
    EvmGasOnly,
}

impl ExecutionProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LegacyUnzen => "legacy-unzen",
            Self::EvmGasOnly => "evm-gas-only",
        }
    }
}
impl fmt::Display for ExecutionProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
impl FromStr for ExecutionProfile {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "legacy-unzen" => Ok(Self::LegacyUnzen),
            "evm-gas-only" => Ok(Self::EvmGasOnly),
            _ => Err("expected legacy-unzen or evm-gas-only"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutionProfileError {
    #[error("execution profile requires an Unzen meter")]
    MissingMeter,
    #[error("execution profile requires a fresh Unzen meter")]
    MeterAlreadyUsed,
    #[error("unexpected meter schedule for Unzen execution")]
    UnexpectedSchedule,
}

/// Apply the explicit profile before system calls or transactions.
/// Legacy replay leaves the ordinary meter and its consensus schedule intact.
pub fn apply_execution_profile(
    meter: Option<&mut ZkGasMeter<'_>>,
    profile: ExecutionProfile,
) -> Result<(), ExecutionProfileError> {
    let meter = meter.ok_or(ExecutionProfileError::MissingMeter)?;
    if meter.block_zk_gas_used() != 0 || meter.tx_zk_gas_used() != 0 {
        return Err(ExecutionProfileError::MeterAlreadyUsed);
    }
    if meter.schedule() != &UNZEN_ZK_GAS_SCHEDULE {
        return Err(ExecutionProfileError::UnexpectedSchedule);
    }
    if profile == ExecutionProfile::EvmGasOnly {
        *meter = ZkGasMeter::new(&EVM_GAS_ONLY_SCHEDULE);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_override_requires_a_fresh_unzen_meter() {
        let profile = ExecutionProfile::EvmGasOnly;
        assert!(matches!(
            apply_execution_profile(None, profile),
            Err(ExecutionProfileError::MissingMeter)
        ));
        let mut meter = ZkGasMeter::new(&UNZEN_ZK_GAS_SCHEDULE);
        apply_execution_profile(Some(&mut meter), ExecutionProfile::LegacyUnzen).unwrap();
        assert_eq!(
            meter.schedule().block_limit,
            UNZEN_ZK_GAS_SCHEDULE.block_limit
        );
        meter.charge_tx_intrinsic().unwrap();
        assert!(matches!(
            apply_execution_profile(Some(&mut meter), profile),
            Err(ExecutionProfileError::MeterAlreadyUsed)
        ));
        assert!(meter.tx_zk_gas_used() > 0);
        meter.commit_transaction().unwrap();
        assert!(matches!(
            apply_execution_profile(Some(&mut meter), profile),
            Err(ExecutionProfileError::MeterAlreadyUsed)
        ));
        let mut fresh = ZkGasMeter::new(&UNZEN_ZK_GAS_SCHEDULE);
        apply_execution_profile(Some(&mut fresh), profile).unwrap();
        assert!(
            fresh.schedule()
                == &ZkGasSchedule {
                    block_limit: u64::MAX,
                    ..UNZEN_ZK_GAS_SCHEDULE
                }
        );
        assert!(matches!(
            apply_execution_profile(Some(&mut fresh), profile),
            Err(ExecutionProfileError::UnexpectedSchedule)
        ));
    }
}
