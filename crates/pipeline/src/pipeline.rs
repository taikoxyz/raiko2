use crate::{PipelineSpec, PipelineStage, PipelineStageResult, Preflight, Validation};
use raiko2_primitives::{ProofContext, RaikoResult};
/// Pipeline-agnostic builder for guest inputs.
pub struct Pipeline<'a, S>
where
    S: PipelineSpec,
{
    spec: &'a S,
}

impl<'a, S> Pipeline<'a, S>
where
    S: PipelineSpec,
{
    /// Create a new pipeline using the provided pipeline spec.
    pub const fn new(spec: &'a S) -> Self {
        Self { spec }
    }

    /// Run the preflight stage.
    ///
    /// # Errors
    ///
    /// Returns an error if the preflight stage fails for the provided context.
    pub async fn preflight(
        &self,
        ctx: &ProofContext,
    ) -> RaikoResult<PipelineStageResult<S::GuestInput>>
    where
        S::Preflight: Preflight,
    {
        let input = self
            .spec
            .preflight()
            .preflight(ctx, self.spec.provider())
            .await?;
        Ok(PipelineStageResult::new(PipelineStage::Preflight, input))
    }

    /// Build the guest input for the exact compact Etna range.
    ///
    /// # Errors
    /// Returns an error if resource acquisition or input binding fails.
    #[cfg(feature = "etna-host")]
    pub async fn preflight_etna(
        &self,
        request: &crate::forks::etna::EtnaHostRequest,
    ) -> RaikoResult<PipelineStageResult<S::GuestInput>> {
        let input = self.spec.preflight_etna(request).await?;
        Ok(PipelineStageResult::new(PipelineStage::Preflight, input))
    }

    /// Validate the complete Etna guest input.
    ///
    /// # Errors
    /// Returns an error if the native fork relation rejects the input.
    #[cfg(feature = "etna-host")]
    pub fn validate_etna(
        &self,
        input: S::GuestInput,
    ) -> RaikoResult<PipelineStageResult<S::GuestInput>> {
        self.spec.validate_etna(&input)?;
        Ok(PipelineStageResult::new(PipelineStage::Validation, input))
    }

    /// Run the validation stage.
    ///
    /// # Errors
    ///
    /// Returns an error if validation fails for the given input.
    pub fn validate(
        &self,
        ctx: &ProofContext,
        input: S::GuestInput,
    ) -> RaikoResult<PipelineStageResult<S::GuestInput>>
    where
        S::Validation: Validation,
    {
        self.spec.validation().validate(ctx, &input)?;
        Ok(PipelineStageResult::new(PipelineStage::Validation, input))
    }

    /// Build a guest input by running the unified pipeline steps.
    ///
    /// # Errors
    ///
    /// Returns an error if preflight or validation fails.
    pub async fn build_guest_input(
        &self,
        ctx: &ProofContext,
    ) -> RaikoResult<PipelineStageResult<S::GuestInput>>
    where
        S::Preflight: Preflight,
        S::Validation: Validation,
    {
        let preflight = self.preflight(ctx).await?;
        self.validate(ctx, preflight.output)
    }
}
