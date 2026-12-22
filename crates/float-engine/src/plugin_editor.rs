//! Non-RT handles for a native editor belonging to an existing sandbox processor.

pub use float_plugin_sandbox::{
    BarAction, BarPreset, BarRequest, EditorBar, PluginEditorInput, SandboxEditorEvent,
    SandboxEditorEventBatch, SandboxEditorEventKind,
};
use float_plugin_sandbox::{SandboxError, SandboxGainChain};
use std::sync::Arc;

/// Control-side handle; opening a view never constructs another audio processor.
#[derive(Clone)]
pub struct NativePluginEditor {
    pub(crate) chain: Arc<SandboxGainChain>,
    pub(crate) capture_runtime:
        Option<(crate::TransportControl, Arc<crate::runtime::RtMetricsProbe>)>,
    pub(crate) capture_graph: Option<(
        std::sync::Weak<basedrop::SharedCell<crate::CompiledGraph>>,
        float_core::InstanceId,
    )>,
    pub(crate) timeline_ledger: Option<Arc<crate::graph::TimelineMidiLedger>>,
    pub(crate) live_notes: Arc<[std::sync::atomic::AtomicU16]>,
}

impl NativePluginEditor {
    fn capture_guards(
        &self,
    ) -> Result<
        (
            crate::transport::PluginStateCaptureGuard,
            crate::runtime::PluginControlCaptureGuard,
        ),
        SandboxError,
    > {
        let (transport, metrics) = self
            .capture_runtime
            .as_ref()
            .ok_or(SandboxError::Unhealthy)?;
        let idle = transport.begin_plugin_state_capture().ok_or_else(|| SandboxError::SharedMemory(
            "audio discontinuity; stop playback to re-arm (recording, seeking or capture active)".into()))?;
        let callbacks = crate::runtime::PluginControlCaptureGuard::begin(metrics)
            .ok_or(SandboxError::Unhealthy)?;
        let current = self
            .capture_graph
            .as_ref()
            .and_then(|(graph, instance)| graph.upgrade()?.get().native_plugin_editor(*instance));
        if self.capture_graph.is_some()
            && !current
                .as_ref()
                .is_some_and(|editor| self.same_processor(editor))
        {
            return Err(SandboxError::Unhealthy);
        }
        let revision = transport.live_input_revision();
        self.chain.rearm_input_gap_for_capture(
            || {
                self.clear_external_notes();
                if let Some(editor) = &current {
                    editor.clear_external_notes();
                }
            },
            || transport.live_input_revision() == revision,
        )?;
        Ok((idle, callbacks))
    }

    pub(crate) fn clear_external_notes(&self) {
        use std::sync::atomic::Ordering;
        if let Some(ledger) = &self.timeline_ledger {
            for count in ledger.note_counts.iter() {
                count.store(0, Ordering::Release);
            }
            ledger.sustain.store(0, Ordering::Release);
        }
        for count in self.live_notes.iter() {
            count.store(0, Ordering::Release);
        }
    }

    /// Settles a native capture boundary, lazily re-arming a stopped gapped processor.
    pub fn settle_editor_events_for_capture(&self) -> Result<bool, SandboxError> {
        if self.chain.has_input_gap() {
            let _guards = self.capture_guards()?;
            return Ok(self.chain.editor_capture_token_after_settlement().is_some());
        }
        Ok(self.editor_events_settled())
    }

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
        // Handles obtained from the runtime carry the callback fence as well as
        // transport. Keep both through the post-save token check.
        let revision = transport.live_input_revision();
        let _guards = self.capture_guards()?;
        if !transport.plugin_state_capture_active() {
            return Err(SandboxError::Unhealthy);
        }
        if !self.chain.is_instrument() {
            return Err(SandboxError::Unhealthy);
        }
        let token = self
            .chain
            .editor_capture_token_after_settlement()
            .ok_or(SandboxError::Unhealthy)?;
        let state = self.chain.save_state()?;
        if transport.live_input_revision() != revision
            || !self.chain.editor_capture_token_is_current(token)
        {
            return Err(SandboxError::Unhealthy);
        }
        Ok(state)
    }
    /// Opens or focuses the child-owned native view.
    pub fn open(&self, title: &str) -> Result<(i32, i32), SandboxError> {
        self.open_with_bar(title, None)
    }
    /// Opens the native editor and its optional instance-local VST3 header atomically.
    pub fn open_with_bar(
        &self,
        title: &str,
        bar: Option<&EditorBar>,
    ) -> Result<(i32, i32), SandboxError> {
        self.chain.attach_editor_consumer();
        let result = (|| {
            if let Some(size) = self.chain.editor_status()? {
                self.chain.focus_editor()?;
                Ok(size)
            } else if let Some(bar) = bar {
                self.chain.open_editor_with_bar(title, bar)
            } else {
                self.chain.open_editor(title)
            }
        })();
        if result.is_err() {
            self.chain.detach_editor_consumer_after_failed_open();
        }
        result
    }
    /// Receives a typed intent from this view, never an arbitrary host command.
    pub fn bar_request(&self) -> Result<Option<BarRequest>, SandboxError> {
        self.chain.editor_bar_request()
    }
    /// Projects current host state and allowed settings into this view.
    pub fn update_bar(&self, bar: &EditorBar) -> Result<(), SandboxError> {
        self.chain.update_editor_bar(bar)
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

    /// Observes a pending control response during CLAP restart in integration tests.
    #[doc(hidden)]
    pub fn waiting_for_clap_restart_for_test(&self) -> bool {
        self.chain.waiting_for_clap_restart_for_test()
    }

    /// Whether both handles refer to the same live processor.
    pub fn same_processor(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.chain, &other.chain)
    }
}

#[cfg(test)]
mod rearm_tests {
    use super::*;
    use float_plugin_sandbox::SandboxTransportInfo;

    fn gapped_editor() -> (NativePluginEditor, crate::TransportControl) {
        let (transport, _) = crate::transport::transport_pair();
        let chain = Arc::new(SandboxGainChain::local_fallback(0));
        chain.process_block_rt(64);
        chain.push_transport_info(SandboxTransportInfo {
            timeline_epoch: 7,
            ..Default::default()
        });
        chain.process_block_rt(64);
        assert!(chain.has_input_gap());
        let editor = NativePluginEditor {
            chain,
            capture_runtime: Some((
                transport.clone(),
                Arc::new(crate::runtime::RtMetricsProbe::new(48_000)),
            )),
            capture_graph: None,
            timeline_ledger: Some(Arc::new(crate::graph::TimelineMidiLedger::new())),
            live_notes: Arc::from([std::sync::atomic::AtomicU16::new(1)]),
        };
        (editor, transport)
    }

    #[test]
    fn input_gap_stays_sticky_and_rearm_is_distinctly_refused_while_playing() {
        let (editor, transport) = gapped_editor();
        assert!(transport.play());
        let before = editor.chain.input_submission_sequence_for_test();
        let error = editor
            .settle_editor_events_for_capture()
            .unwrap_err()
            .to_string();
        assert!(error.contains("stop playback to re-arm"), "{error}");
        assert_eq!(editor.chain.input_submission_sequence_for_test(), before);
        editor.chain.process_block_rt(64);
        assert!(editor.chain.has_input_gap());
        assert!(editor.chain.editor_capture_token().is_none());
    }

    #[test]
    fn stopped_rearm_clears_external_ledgers_and_issues_capture_token() {
        use std::sync::atomic::Ordering;
        let (editor, transport) = gapped_editor();
        let ledger = editor.timeline_ledger.as_ref().unwrap();
        ledger.note_counts[60].store(2, Ordering::Release);
        ledger.sustain.store(u16::MAX, Ordering::Release);
        assert!(editor.settle_editor_events_for_capture().unwrap());
        assert!(editor.chain.editor_capture_token().is_some());
        assert!(!editor.chain.has_input_gap());
        assert_eq!(ledger.note_counts[60].load(Ordering::Acquire), 0);
        assert_eq!(ledger.sustain.load(Ordering::Acquire), 0);
        assert_eq!(editor.live_notes[0].load(Ordering::Acquire), 0);
        assert!(!transport.plugin_state_capture_active());
    }

    #[test]
    fn midi_ingress_during_rearm_aborts_even_before_service_queue_drains() {
        let (editor, transport) = gapped_editor();
        let revision = transport.live_input_revision();
        let error = editor
            .chain
            .rearm_input_gap_for_capture(
                || transport.note_live_input(),
                || transport.live_input_revision() == revision,
            )
            .unwrap_err();
        assert!(error.to_string().contains("live MIDI"));
        assert!(editor.chain.has_input_gap());
        assert!(editor.chain.editor_capture_token().is_none());
        assert!(editor.settle_editor_events_for_capture().unwrap());
    }
}
