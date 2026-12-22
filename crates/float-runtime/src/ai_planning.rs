//! Partner chat IPC result and request lifetime.

#[derive(serde::Serialize)]
pub struct ChatAiResult {
    /// Provider response.
    pub response: crate::ai_provider::AiResponse,
    pub draft_id: Option<uuid::Uuid>,
    pub base_revision: Option<u64>,
    /// Session and run metadata, separate from the model's reply.
    pub plan_artifacts: Vec<AiPlanArtifact>,
    /// UTF-8 bytes of the project/measurement context sent to the provider.
    pub context_bytes: usize,
}

#[derive(Clone, Debug, serde::Serialize, PartialEq)]
pub struct AiPlanArtifact {
    /// Stage name such as `production_session` or `partner_run`.
    pub stage: String,
    /// Stage outcome.
    pub status: String,
    /// Untrusted model output retained for explanation, retry, and audit.
    pub content: serde_json::Value,
}

pub(crate) struct UnregisterGuard<'a> {
    pub(crate) registry: &'a crate::ai_provider::AiRequestRegistry,
    pub(crate) request_id: &'a str,
    pub(crate) generation: u64,
}

impl Drop for UnregisterGuard<'_> {
    fn drop(&mut self) {
        self.registry.unregister(self.request_id, self.generation);
    }
}
