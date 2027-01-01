use crate::{ProofStage, ProverBackend};
use raiko2_guests::{Sp1EtnaGuestElves, load_sp1_etna_guest_elves};
use raiko2_primitives::{RaikoError, RaikoResult};

/// SP1 backend for the Etna range program and its wrapper.
#[derive(Debug, Clone)]
pub struct Sp1EtnaBackend(Sp1EtnaGuestElves);

impl From<Sp1EtnaGuestElves> for Sp1EtnaBackend {
    fn from(elves: Sp1EtnaGuestElves) -> Self {
        Self(elves)
    }
}

impl ProverBackend for Sp1EtnaBackend {
    fn elf(&self, stage: ProofStage) -> RaikoResult<&[u8]> {
        Ok(match stage {
            ProofStage::Proposal => self.0.range.as_ref(),
            ProofStage::Aggregation => self.0.aggregation.as_ref(),
        })
    }

    fn sp1_vk(&self, stage: ProofStage) -> RaikoResult<&[u8]> {
        Ok(match stage {
            ProofStage::Proposal => self.0.range_vk.as_ref(),
            ProofStage::Aggregation => self.0.aggregation_vk.as_ref(),
        })
    }
}

/// Load the SP1 Etna backend from the fixed guest ELF path.
///
/// # Errors
///
/// Returns an error if a required SP1 Etna guest ELF or key cannot be read.
pub fn load_sp1_etna_backend() -> RaikoResult<Sp1EtnaBackend> {
    load_sp1_etna_guest_elves().map(Into::into).map_err(|err| {
        RaikoError::InvalidRequestConfig(format!("failed to load SP1 Etna guest ELFs: {err}"))
    })
}
