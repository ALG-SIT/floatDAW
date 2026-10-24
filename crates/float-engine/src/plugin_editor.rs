//! Non-RT handles for a native editor belonging to an existing sandbox processor.

pub use float_plugin_sandbox::{
    PluginEditorInput, SandboxEditorEvent, SandboxEditorEventBatch, SandboxEditorEventKind,
};
use float_plugin_sandbox::{SandboxError, SandboxGainChain};
use std::sync::Arc;

/// Control-side handle; opening a view never constructs another audio processor.
#[derive(Clone)]
pub struct NativePluginEditor {
    pub(crate) chain: Arc<SandboxGainChain>,
}

impl NativePluginEditor {
    /// Reports availability of the OS-specific scoped computer-use adapter.
    pub fn computer_use_supported() -> bool {
        float_plugin_sandbox::editor_computer_use_supported()
    }

    /// Captures only this editor's content view outside the audio callback.
    pub fn snapshot(&self) -> Result<(Vec<u8>, u32, u32), SandboxError> {
        self.chain.editor_snapshot()
    }

    /// Dispatches a bounded input to this editor's own native content view.
    pub fn input(&self, input: &PluginEditorInput) -> Result<(), SandboxError> {
        self.chain.editor_input(input)
    }

    /// Returns the actual editor owner's process and executable on the non-RT control side.
    pub fn owner_process(&self) -> Option<(u32, std::path::PathBuf)> {
        self.chain.editor_process()
    }

    /// Reads an idle, settled instrument state for the local sound library.
    ///
    /// The caller must defer this non-RT operation during playback/recording.
    /// A concurrent vendor edit invalidates the capture instead of publishing
    /// a state attributed to the wrong sound. This never changes the project.
    pub fn capture_sound_library_state(
        &self,
        transport: &crate::TransportControl,
    ) -> Result<Vec<u8>, SandboxError> {
        let _idle = transport
            .begin_plugin_state_capture()
            .ok_or(SandboxError::Unhealthy)?;
        if !self.chain.is_instrument() {
            return Err(SandboxError::Unhealthy);
        }
        let token = self
            .chain
            .editor_capture_token()
            .ok_or(SandboxError::Unhealthy)?;
        let state = self.chain.save_state()?;
        if !self.chain.editor_capture_token_is_current(token) {
            return Err(SandboxError::Unhealthy);
        }
        Ok(state)
    }
    /// Opens or focuses the child-owned native view.
    pub fn open(&self, title: &str) -> Result<(i32, i32), SandboxError> {
        self.chain.attach_editor_consumer();
        let result = (|| {
            if let Some(size) = self.chain.editor_status()? {
                self.chain.focus_editor()?;
                Ok(size)
            } else {
                self.chain.open_editor(title)
            }
        })();
        if result.is_err() {
            self.chain.detach_editor_consumer_after_failed_open();
        }
        result
    }
    /// Closes only the native view.
    pub fn close(&self) -> Result<(), SandboxError> {
        self.chain.close_editor()
    }
    /// Returns the currently open view size.
    pub fn status(&self) -> Result<Option<(i32, i32)>, SandboxError> {
        self.chain.editor_status()
    }
    /// Takes at most `max` Space presses the native editor window captured; the rest stay queued.
    pub fn take_transport_toggles(&self, max: u32) -> u32 {
        self.chain.take_transport_toggles(max)
    }
    /// Drains bounded gesture events outside the audio callback.
    pub fn drain_events(&self, maximum: usize) -> SandboxEditorEventBatch {
        self.chain.drain_editor_events(maximum)
    }
    /// Whether this callback represents opaque vendor state, without a user gesture.
    pub fn is_external_event(&self, kind: SandboxEditorEventKind) -> bool {
        self.chain.is_external_editor_event(kind)
    }
    /// Whether a real user gesture still awaits its End callback.
    pub fn has_active_user_gesture(&self) -> bool {
        self.chain.editor_has_active_user_gesture()
    }
    /// Acknowledges events after their CommandBus effects and rollbacks finish.
    pub fn acknowledge_events(&self, publication_sequence: u64) -> bool {
        self.chain.acknowledge_editor_events(publication_sequence)
    }
    /// Whether the editor event stream is acknowledged and safe for a history boundary.
    pub fn editor_events_settled(&self) -> bool {
        self.chain.editor_capture_token().is_some()
    }
    /// Acknowledges close after the consumer commits or rolls back its gestures.
    pub fn acknowledge_close(&self, publication_sequence: u64) -> bool {
        self.chain.acknowledge_editor_close(publication_sequence)
    }
    /// Treats an overflow or orphan callback burst as opaque vendor state.
    pub fn acknowledge_external_state_change(&self, publication_sequence: u64) -> bool {
        self.chain
            .acknowledge_editor_external_state_change(publication_sequence)
    }
    /// Keeps capture blocked after an unsafe or failed rollback.
    pub fn mark_capture_uncertain(&self) {
        self.chain.mark_editor_capture_uncertain();
    }
    /// Applies a validated control-side preview or rollback in the backend domain.
    /// This never changes the project or emits another native gesture.
    pub fn restore_parameter(&self, id: u32, value: f64) -> Result<(), SandboxError> {
        self.chain.restore_editor_parameter(id, value)
    }
    /// Reads a display-domain parameter from the existing child on the non-RT side.
    /// This does not construct a processor, modify state, or audition sound.
    pub fn read_parameter(&self, id: u32) -> Result<f64, SandboxError> {
        self.chain.read_parameter(id)
    }

    /// Whether both handles refer to the same live processor.
    pub fn same_processor(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.chain, &other.chain)
    }
}
