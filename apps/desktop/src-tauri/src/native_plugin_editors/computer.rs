//! Snapshot-bound, one-use computer input for one existing native plug-in session.
use super::*;
use base64::Engine;
use float_tools::{ToolError, ToolErrorCode, ToolResult};
use serde_json::{Value, json};

pub(super) struct Frame {
    snapshot_id: uuid::Uuid,
    session_id: uuid::Uuid,
    revision: u64,
    size: (i32, i32),
    taken: Instant,
}

fn unavailable(_: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ToolErrorCode::NotAvailable,
        "The native plug-in computer-use operation is unavailable. Open its native editor on macOS 14.4 or later, or on Windows 10 version 1903 or later with Windows Graphics Capture enabled. Generic editors and Linux do not have a vendor capture backend.",
    )
}

fn settlement_unavailable(error: String) -> ToolError {
    let reason = if error.contains("stop playback to re-arm") {
        "Audio discontinuity: stop playback, recording and seeking before re-arming capture."
    } else if error.contains("live MIDI arrived during audio re-arm") {
        "Live MIDI arrived during audio re-arm; capture remains blocked."
    } else if error.contains("audio re-arm timed out") {
        "Audio re-arm timed out waiting for a clean receipt; capture remains blocked."
    } else if error.contains("audio re-arm worker acknowledgement failed") {
        "Audio re-arm worker acknowledgement failed; capture remains blocked."
    } else {
        return unavailable(error);
    };
    ToolError::new(ToolErrorCode::NotAvailable, reason)
}

fn stale() -> ToolError {
    ToolError::new(ToolErrorCode::StaleDraft, "The plug-in observation is stale, expired, or already used.")
        .with_hint("Get a fresh get_plugin_editor_snapshot, inspect the image, and use its snapshot_id and revision for one input.")
}

impl Frame {
    fn matches(
        &self,
        snapshot: uuid::Uuid,
        session: uuid::Uuid,
        revision: u64,
        size: (i32, i32),
    ) -> bool {
        self.snapshot_id == snapshot
            && self.session_id == session
            && self.revision == revision
            && self.size == size
            && self.taken.elapsed() <= Duration::from_secs(120)
    }
}

impl NativeEditors {
    fn computer_session(
        &self,
        facade: &DesktopFacade,
        instance: InstanceId,
    ) -> ToolResult<(uuid::Uuid, NativePluginEditor, (i32, i32))> {
        if !NativePluginEditor::computer_use_supported() {
            return Err(unavailable("unsupported platform"));
        }
        if self.shutting_down.load(Ordering::Acquire) || self.handoff_active.load(Ordering::Acquire)
        {
            return Err(unavailable("stopped"));
        }
        let (id, editor) = self
            .sessions
            .lock()
            .map_err(unavailable)?
            .get(&instance)
            .map(|session| (session.id, session.editor.clone()))
            .ok_or_else(|| unavailable("no session"))?;
        let current = facade
            .native_plugin_editor(instance)
            .map_err(unavailable)?
            .ok_or_else(|| unavailable("no processor"))?;
        if !editor.same_processor(&current) {
            return Err(stale());
        }
        let size = editor
            .status()
            .map_err(unavailable)?
            .ok_or_else(|| unavailable("closed"))?;
        Ok((id, editor, size))
    }

    pub(crate) fn computer_snapshot(
        &self,
        facade: &DesktopFacade,
        instance: InstanceId,
    ) -> ToolResult<Value> {
        self.flush_pending_gestures()
            .map_err(settlement_unavailable)?;
        let lock = self.instance_lock(instance).map_err(unavailable)?;
        let _guard = lock.lock().map_err(unavailable)?;
        let (session_id, editor, size) = self.computer_session(facade, instance)?;
        let revision = facade.revision().map_err(unavailable)?;
        let (png, width, height) = editor.snapshot().map_err(unavailable)?;
        if facade.revision().map_err(unavailable)? != revision
            || editor.status().map_err(unavailable)? != Some(size)
        {
            return Err(stale());
        }
        let snapshot_id = uuid::Uuid::new_v4();
        let mut frames = self.computer_frames.lock().map_err(unavailable)?;
        frames.retain(|_, frame| frame.taken.elapsed() <= Duration::from_secs(120));
        if frames.len() >= 256 && !frames.contains_key(&instance) {
            return Err(unavailable("observation capacity"));
        }
        frames.insert(
            instance,
            Frame {
                snapshot_id,
                session_id,
                revision,
                size,
                taken: Instant::now(),
            },
        );
        Ok(
            json!({"instance_id":instance, "snapshot_id":snapshot_id, "revision":revision,
            "width":width, "height":height, "coordinate_space":"normalized_content_top_left",
            "image":{"type":"image","mimeType":"image/png", "data":base64::engine::general_purpose::STANDARD.encode(png)},
            "input_hint":"Inspect this image. x, y, to_x and to_y are normalized fractions in [0,1) of this content image. One snapshot is valid for one input; capture again after each input."}),
        )
    }

    pub(crate) fn computer_input(
        &self,
        facade: &DesktopFacade,
        instance: InstanceId,
        snapshot_id: uuid::Uuid,
        expected_revision: u64,
        input: float_engine::PluginEditorInput,
    ) -> ToolResult<Value> {
        if !input.is_valid() {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "Invalid native plug-in input. Use content-local fractions, bounded text, or a listed navigation key.",
            ));
        }
        let lock = self.instance_lock(instance).map_err(unavailable)?;
        let _guard = lock.lock().map_err(unavailable)?;
        let (session_id, editor, size) = self.computer_session(facade, instance)?;
        let revision = facade.revision().map_err(unavailable)?;
        if revision != expected_revision {
            return Err(stale());
        }
        {
            let mut frames = self.computer_frames.lock().map_err(unavailable)?;
            let frame = frames.get(&instance).ok_or_else(stale)?;
            if !frame.matches(snapshot_id, session_id, revision, size) {
                return Err(stale());
            }
            frames.remove(&instance);
        }
        editor.input(&input).map_err(|_| {
            unavailable("input failed").with_detail("input_dispatched", json!(true))
        })?;
        drop(_guard);
        // The native supervisor commits/rolls back gestures through the existing
        // CommandBus fences. Never report the dispatch alone as a saved sound.
        self.flush_pending_gestures().map_err(|error| {
            settlement_unavailable(error).with_detail("input_dispatched", json!(true))
        })?;
        Ok(json!({"instance_id":instance, "input_dispatched":true,
            "observed_revision":facade.revision().map_err(unavailable)?,
            "requires_new_snapshot":true, "hint":"Get a fresh snapshot to verify the visible result. Stop transport and save_plugin_preset to persist the selected sound."}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observations_bind_session_revision_geometry_and_expiry() {
        let id = uuid::Uuid::new_v4();
        let session = uuid::Uuid::new_v4();
        let mut frame = Frame {
            snapshot_id: id,
            session_id: session,
            revision: 7,
            size: (800, 600),
            taken: Instant::now(),
        };
        assert!(frame.matches(id, session, 7, (800, 600)));
        assert!(!frame.matches(uuid::Uuid::new_v4(), session, 7, (800, 600)));
        assert!(!frame.matches(id, uuid::Uuid::new_v4(), 7, (800, 600)));
        assert!(!frame.matches(id, session, 8, (800, 600)));
        assert!(!frame.matches(id, session, 7, (900, 600)));
        frame.taken = Instant::now() - Duration::from_secs(121);
        assert!(!frame.matches(id, session, 7, (800, 600)));
    }
}

#[cfg(test)]
mod settlement_tests {
    use super::*;

    #[test]
    fn capture_reports_distinct_playback_midi_and_timeout_errors_without_internal_paths() {
        let messages: Vec<_> = [
            "audio discontinuity; stop playback to re-arm",
            "live MIDI arrived during audio re-arm",
            "audio re-arm timed out waiting for a clean receipt",
            "audio re-arm worker acknowledgement failed: /private/internal",
        ]
        .into_iter()
        .map(|error| serde_json::to_value(settlement_unavailable(error.into())).unwrap())
        .collect();
        for (index, message) in messages.iter().enumerate() {
            assert!(!message.to_string().contains("/private/internal"));
            for other in &messages[..index] {
                assert_ne!(message, other);
            }
        }
    }
}
