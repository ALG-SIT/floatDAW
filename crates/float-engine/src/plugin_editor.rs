//! Non-RT handles for a native editor belonging to an existing sandbox processor.

pub use float_plugin_sandbox::{
    SandboxEditorEvent, SandboxEditorEventBatch, SandboxEditorEventKind,
};
use float_plugin_sandbox::{SandboxError, SandboxGainChain};
use std::sync::Arc;

/// Control-side handle; opening a view never constructs another audio processor.
#[derive(Clone)]
pub struct NativePluginEditor {
    pub(crate) chain: Arc<SandboxGainChain>,
}

impl NativePluginEditor {
    /// Opens or focuses the child-owned native view.
    pub fn open(&self, title: &str) -> Result<(i32, i32), SandboxError> {
        self.chain.open_editor(title)
    }
    /// Closes only the native view.
    pub fn close(&self) -> Result<(), SandboxError> {
        self.chain.close_editor()
    }
    /// Returns the currently open view size.
    pub fn status(&self) -> Result<Option<(i32, i32)>, SandboxError> {
        self.chain.editor_status()
    }
    /// Drains bounded gesture events outside the audio callback.
    pub fn drain_events(&self, maximum: usize) -> SandboxEditorEventBatch {
        self.chain.drain_editor_events(maximum)
    }
    /// Whether both handles refer to the same live processor.
    pub fn same_processor(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.chain, &other.chain)
    }
}
