//! Native views reuse sandbox instances. Gestures are proposals until CommandBus commits.
use crate::{DesktopFacade, facade::PluginEditorState};
use float_core::{InstanceId, PluginBackendKind};
use float_engine::{NativePluginEditor, SandboxEditorEvent, SandboxEditorEventKind};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Default, Clone)]
pub(crate) struct NativeEditors(Arc<Mutex<HashMap<InstanceId, Session>>>, Arc<Mutex<()>>);
struct Session {
    id: uuid::Uuid,
    stop: Arc<AtomicBool>,
    editor: NativePluginEditor,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl NativeEditors {
    /// Returns false if this processor has no native view, allowing a generic editor.
    pub(crate) fn open(
        &self,
        facade: &DesktopFacade,
        state: &PluginEditorState,
    ) -> Result<bool, String> {
        let _lifecycle = self
            .1
            .lock()
            .map_err(|_| "plugin editor registry unavailable")?;
        let instance = state.instance_id;
        let Some(editor) = facade.native_plugin_editor(instance)? else {
            return Ok(false);
        };
        let mut sessions = self
            .0
            .lock()
            .map_err(|_| "plugin editor registry unavailable")?;
        if let Some(session) = sessions.get(&instance) {
            if session.editor.same_processor(&editor) {
                if session.stop.load(Ordering::Acquire)
                    || !matches!(session.editor.status(), Ok(Some(_)))
                {
                    session.stop.store(true, Ordering::Release);
                    return Err("plugin editor is closing; try opening it again".into());
                }
                return session
                    .editor
                    .open(&state.name)
                    .map(|_| true)
                    .map_err(|_| "plugin editor could not be focused".into());
            }
            session.stop.store(true, Ordering::Release);
            let _ = session.editor.close();
        }
        sessions.remove(&instance);
        if editor.open(&state.name).is_err() {
            // Do not silently replace a failed native editor with generic controls.
            // Sandbox errors can contain child-process details and are intentionally
            // reduced to a user-safe message at this boundary.
            return Err("native plugin editor could not be opened".into());
        }
        let id = uuid::Uuid::new_v4();
        let stop = Arc::new(AtomicBool::new(false));
        sessions.insert(
            instance,
            Session {
                id,
                stop: stop.clone(),
                editor: editor.clone(),
                worker: None,
            },
        );
        let registry = self.clone();
        let facade = facade.clone();
        let started = std::thread::Builder::new()
            .name("float-native-editor".into())
            .spawn(move || {
                supervise(&facade, instance, &editor, &stop);
                if let Ok(mut sessions) = registry.0.lock()
                    && sessions.get(&instance).is_some_and(|s| s.id == id)
                {
                    sessions.remove(&instance);
                }
            });
        match started {
            Ok(worker) => {
                if let Some(session) = sessions.get_mut(&instance) {
                    session.worker = Some(worker);
                }
            }
            Err(_) => {
                if let Some(session) = sessions.remove(&instance) {
                    let _ = session.editor.close();
                }
                return Err("plugin editor lifecycle could not start".into());
            }
        }
        Ok(true)
    }

    /// Finish pending rollbacks and close views while their project service still exists.
    pub(crate) fn shutdown(&self) {
        let Ok(_lifecycle) = self.1.lock() else {
            return;
        };
        let sessions = self
            .0
            .lock()
            .map(|mut sessions| sessions.drain().map(|(_, s)| s).collect::<Vec<_>>())
            .unwrap_or_default();
        for session in &sessions {
            session.stop.store(true, Ordering::Release);
        }
        for session in sessions {
            if let Some(worker) = session.worker {
                let _ = worker.join();
            }
        }
    }

    pub(crate) fn close(&self, instance: InstanceId) -> Result<(), String> {
        let _lifecycle = self
            .1
            .lock()
            .map_err(|_| "plugin editor registry unavailable")?;
        let pending = {
            let mut sessions = self
                .0
                .lock()
                .map_err(|_| "plugin editor registry unavailable")?;
            sessions.get_mut(&instance).map(|session| {
                session.stop.store(true, Ordering::Release);
                (session.id, session.editor.clone(), session.worker.take())
            })
        };
        if let Some((id, editor, worker)) = pending {
            let closed = editor.close();
            // Keep the closing session registered until its pending gestures
            // have rolled back. Joining outside the registry lock lets the
            // supervisor finish without racing a newly opened editor.
            if let Some(worker) = worker {
                let _ = worker.join();
            }
            if let Ok(mut sessions) = self.0.lock()
                && sessions
                    .get(&instance)
                    .is_some_and(|session| session.id == id)
            {
                sessions.remove(&instance);
            }
            closed.map_err(|_| "plugin editor could not be closed")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Gesture {
    id: u64,
    parameter: String,
    minimum: f64,
    maximum: f64,
    original: f64,
    value: Option<f64>,
    revision: u64,
}

impl Gesture {
    fn begin(state: &PluginEditorState, event: &SandboxEditorEvent) -> Option<Self> {
        if event.gesture_id == 0 {
            return None;
        }
        let parameter = match state.plugin_id.backend {
            PluginBackendKind::Au => event.parameter_id.to_string(),
            PluginBackendKind::Vst3 => format!("vst3:{}", event.parameter_id),
            _ => return None,
        };
        let metadata = state.parameters.iter().find(|p| p.id == parameter)?;
        Some(Self {
            id: event.gesture_id,
            parameter,
            minimum: metadata.minimum,
            maximum: metadata.maximum,
            original: metadata.value,
            value: None,
            revision: state.revision,
        })
    }
    fn update(&mut self, event: &SandboxEditorEvent) -> bool {
        if self.id != event.gesture_id
            || !event.value.is_finite()
            || event.value < self.minimum
            || event.value > self.maximum
        {
            return false;
        }
        self.value = Some(event.value);
        true
    }
}

fn rollback(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    native_id: u32,
    gesture: &Gesture,
) {
    let value = facade
        .plugin_editor_state(instance)
        .ok()
        .and_then(|s| s.parameters.into_iter().find(|p| p.id == gesture.parameter))
        .map(|p| p.value)
        .unwrap_or(gesture.original);
    let _ = editor.restore_parameter(native_id, value);
}

fn supervise(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    stop: &AtomicBool,
) {
    let mut gestures: HashMap<u32, Gesture> = HashMap::new();
    let mut checked = Instant::now();
    let mut committed = facade.plugin_editor_state(instance).ok();
    while !stop.load(Ordering::Acquire) {
        if checked.elapsed() >= Duration::from_millis(500) {
            if !facade
                .native_plugin_editor(instance)
                .ok()
                .flatten()
                .is_some_and(|current| editor.same_processor(&current))
            {
                break;
            }
            match editor.status() {
                Ok(Some(_)) => {}
                _ => break,
            }
            let Ok(revision) = facade.plugin_instance_revision(instance) else {
                break;
            };
            if !revision.exists {
                break;
            }
            if committed
                .as_ref()
                .is_none_or(|old| old.revision != revision.revision.get())
            {
                let Ok(current) = facade.plugin_editor_state(instance) else {
                    break;
                };
                // Undo, automation edits and the main window must reach the same controller.
                // A concurrent project edit invalidates unfinished native proposals.
                for (id, gesture) in gestures.drain() {
                    rollback(facade, instance, editor, id, &gesture);
                }
                for parameter in &current.parameters {
                    let changed = committed
                        .as_ref()
                        .and_then(|old| old.parameters.iter().find(|p| p.id == parameter.id))
                        .is_none_or(|old| old.value != parameter.value);
                    if changed {
                        let id = parameter
                            .id
                            .strip_prefix("vst3:")
                            .unwrap_or(&parameter.id)
                            .parse::<u32>();
                        if let Ok(id) = id {
                            let _ = editor.restore_parameter(id, parameter.value);
                        }
                    }
                }
                committed = Some(current);
            }
            checked = Instant::now();
        }
        let batch = editor.drain_events(128);
        if batch.dropped > 0 {
            break;
        }
        let mut closed = false;
        for event in batch.events {
            match event.kind {
                SandboxEditorEventKind::WindowClosed => {
                    closed = true;
                    break;
                }
                SandboxEditorEventKind::BeginEdit => {
                    if let Some(old) = gestures.remove(&event.parameter_id) {
                        rollback(facade, instance, editor, event.parameter_id, &old);
                    }
                    if gestures.len() >= 32 {
                        closed = true;
                        break;
                    }
                    if let Ok(state) = facade.plugin_editor_state(instance)
                        && let Some(gesture) = Gesture::begin(&state, &event)
                    {
                        gestures.insert(event.parameter_id, gesture);
                    }
                }
                SandboxEditorEventKind::PerformEdit => {
                    let valid = gestures
                        .get_mut(&event.parameter_id)
                        .is_some_and(|g| g.update(&event));
                    if valid {
                        if editor
                            .restore_parameter(event.parameter_id, event.value)
                            .is_err()
                        {
                            closed = true;
                            break;
                        }
                    } else if let Some(gesture) = gestures.remove(&event.parameter_id) {
                        rollback(facade, instance, editor, event.parameter_id, &gesture);
                    }
                }
                SandboxEditorEventKind::EndEdit => {
                    if let Some(gesture) = gestures.remove(&event.parameter_id) {
                        let accepted = gesture.id == event.gesture_id
                            && gesture.value.is_some_and(|value| {
                                facade
                                    .set_plugin_editor_parameter(
                                        instance,
                                        gesture.parameter.clone(),
                                        value,
                                        gesture.revision,
                                    )
                                    .is_ok()
                            });
                        if !accepted {
                            rollback(facade, instance, editor, event.parameter_id, &gesture);
                        }
                    }
                }
            }
        }
        if closed {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    for (id, gesture) in gestures {
        rollback(facade, instance, editor, id, &gesture);
    }
    let _ = editor.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::PluginEditorParameter;
    fn state(backend: PluginBackendKind) -> PluginEditorState {
        PluginEditorState {
            graph_generation: 0,
            instance_id: InstanceId::from_uuid(uuid::Uuid::new_v4()),
            name: "Fixture".into(),
            plugin_id: float_core::PluginId {
                backend,
                id: "fixture".into(),
            },
            enabled: true,
            revision: 7,
            media_slots: Vec::new(),
            parameters: vec![PluginEditorParameter {
                id: if backend == PluginBackendKind::Au {
                    "3".into()
                } else {
                    "vst3:3".into()
                },
                name: "Cutoff".into(),
                unit: "Hz".into(),
                minimum: 20.0,
                maximum: 20000.0,
                default_value: 1000.0,
                value: 4000.0,
            }],
        }
    }
    fn event(kind: SandboxEditorEventKind, value: f64) -> SandboxEditorEvent {
        SandboxEditorEvent {
            kind,
            parameter_id: 3,
            value,
            gesture_id: 42,
        }
    }
    #[test]
    fn gesture_uses_committed_revision_and_backend_parameter_domain() {
        let mut g = Gesture::begin(
            &state(PluginBackendKind::Au),
            &event(SandboxEditorEventKind::BeginEdit, 0.0),
        )
        .unwrap();
        assert_eq!(g.parameter, "3");
        assert_eq!(g.revision, 7);
        assert_eq!(g.original, 4000.0);
        assert!(g.update(&event(SandboxEditorEventKind::PerformEdit, 12000.0)));
        assert_eq!(g.value, Some(12000.0));
        assert!(!g.update(&event(SandboxEditorEventKind::PerformEdit, f64::NAN)));
        assert!(!g.update(&event(SandboxEditorEventKind::PerformEdit, 24000.0)));
        let mut mismatched = event(SandboxEditorEventKind::PerformEdit, 3000.0);
        mismatched.gesture_id = 41;
        assert!(!g.update(&mismatched));
        assert_eq!(
            Gesture::begin(
                &state(PluginBackendKind::Vst3),
                &event(SandboxEditorEventKind::BeginEdit, 0.0)
            )
            .unwrap()
            .parameter,
            "vst3:3"
        );
    }
}
