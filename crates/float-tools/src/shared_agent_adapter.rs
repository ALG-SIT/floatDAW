//! Optional app-level operations shared by every ToolApi transport.

use crate::{AgentToolDescription, ToolResult};
use serde_json::Value;
use std::sync::{Arc, Mutex, Weak};

/// Implements operations whose runtime resources live outside the project Tool API.
///
/// The adapter is installed once per shared [`crate::DraftStore`], so GUI, headless,
/// HTTP and MCP ToolApi instances discover and invoke the same operations.
pub trait SharedAgentAdapter: Send + Sync {
    /// Returns operation descriptions contributed by this adapter.
    fn descriptions(&self) -> Vec<AgentToolDescription>;

    /// Display name from the host catalog, when available.
    fn plugin_display_name(&self, _id: &float_core::PluginId) -> Option<String> {
        None
    }

    /// Whether invoking this method requires ExecuteSafe permission.
    fn requires_execution(&self, _method: &str) -> bool {
        true
    }

    /// Saves app-owned project formats after the Tool API has checked execution permission.
    ///
    /// Returns `None` when the adapter does not own the active save target; the Tool API then
    /// uses its configured directory-project persistence path.
    fn save_project(&self) -> Option<ToolResult<Value>> {
        None
    }

    /// Executes an adapter-owned operation after the ToolApi checks its policy.
    fn call(&self, method: &str, params: Value) -> ToolResult<Value>;

    /// Executes with authenticated audit identity and policy supplied by the ToolApi,
    /// rather than accepting transaction authority from model arguments.
    fn call_with_context(
        &self,
        method: &str,
        params: Value,
        _context: float_core::ApplyContext,
    ) -> ToolResult<Value> {
        self.call(method, params)
    }
}

/// Process-shared weak adapter slot; weak ownership avoids a facade/API reference cycle.
#[derive(Clone, Default)]
pub struct SharedAgentAdapterSlot(Arc<Mutex<Option<Weak<dyn SharedAgentAdapter>>>>);

impl SharedAgentAdapterSlot {
    /// Installs an adapter and keeps only a weak reference.
    pub fn install(&self, adapter: &Arc<dyn SharedAgentAdapter>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(Arc::downgrade(adapter));
        }
    }

    /// Clears the adapter during runtime shutdown.
    pub fn clear(&self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }

    /// Upgrades the installed adapter for one invocation.
    pub fn get(&self) -> Option<Arc<dyn SharedAgentAdapter>> {
        self.0.lock().ok()?.as_ref()?.upgrade()
    }
}
