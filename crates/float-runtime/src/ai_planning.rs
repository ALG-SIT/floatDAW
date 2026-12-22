//! Partner chat IPC result and request lifetime.

#[derive(serde::Serialize)]
/// Partner response with optional draft and planning evidence.
pub struct ChatAiResult {
    /// Provider response.
    pub response: crate::ai_provider::AiResponse,
    /// Draft produced by this conversation, if any.
    pub draft_id: Option<uuid::Uuid>,
    /// Revision used to construct the draft.
    pub base_revision: Option<u64>,
    /// Session and run metadata, separate from the model's reply.
    pub plan_artifacts: Vec<AiPlanArtifact>,
    /// UTF-8 bytes of the project/measurement context sent to the provider.
    pub context_bytes: usize,
}

#[derive(Clone, Debug, serde::Serialize, PartialEq)]
/// One recorded planning stage.
pub struct AiPlanArtifact {
    /// Stage name such as `production_session` or `partner_run`.
    pub stage: String,
    /// Stage outcome.
    pub status: String,
    /// Untrusted model output retained for explanation, retry, and audit.
    pub content: serde_json::Value,
}

/// Removes a completed request from its registry on drop.
pub struct UnregisterGuard<'a> {
    pub(crate) registry: &'a crate::ai_provider::AiRequestRegistry,
    pub(crate) request_id: &'a str,
    pub(crate) generation: u64,
}

impl<'a> UnregisterGuard<'a> {
    /// Unregisters only this generation when its request finishes or is cancelled.
    pub fn new(
        registry: &'a crate::ai_provider::AiRequestRegistry,
        request_id: &'a str,
        generation: u64,
    ) -> Self {
        Self {
            registry,
            request_id,
            generation,
        }
    }
}

impl Drop for UnregisterGuard<'_> {
    fn drop(&mut self) {
        self.registry.unregister(self.request_id, self.generation);
    }
}
