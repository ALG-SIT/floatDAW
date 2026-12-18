//! Native views reuse sandbox instances. Gestures are proposals until CommandBus commits.
use crate::{DesktopFacade, facade::PluginEditorState};
use float_core::{InstanceId, PluginBackendKind};
use float_engine::{NativePluginEditor, SandboxEditorEvent, SandboxEditorEventKind};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
mod computer;
pub(crate) mod settings;

type InstanceLocks = Arc<Mutex<HashMap<InstanceId, Arc<Mutex<()>>>>>;

#[derive(Default, Clone)]
pub(crate) struct NativeEditors {
    sessions: Arc<Mutex<HashMap<InstanceId, Session>>>,
    instance_locks: InstanceLocks,
    window_locks: InstanceLocks,
    shutting_down: Arc<AtomicBool>,
    handoff_active: Arc<AtomicBool>,
    computer_frames: Arc<Mutex<HashMap<InstanceId, computer::Frame>>>,
}
struct Session {
    id: uuid::Uuid,
    stop: Arc<AtomicBool>,
    flush_requests: std::sync::mpsc::SyncSender<std::sync::mpsc::SyncSender<Result<bool, String>>>,
    editor: NativePluginEditor,
    worker: Option<std::thread::JoinHandle<Result<(), &'static str>>>,
}

type FlushRequestSender =
    std::sync::mpsc::SyncSender<std::sync::mpsc::SyncSender<Result<bool, String>>>;
type FlushResponseReceiver = std::sync::mpsc::Receiver<Result<bool, String>>;

fn request_session_flush(
    request: &FlushRequestSender,
    reap_disconnected: impl FnOnce() -> Result<(), String>,
) -> Result<Option<FlushResponseReceiver>, String> {
    let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
    match request.try_send(response_tx) {
        Ok(()) => Ok(Some(response_rx)),
        Err(std::sync::mpsc::TrySendError::Full(_)) => {
            Err("native plug-in gesture flush is already pending".into())
        }
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
            // A naturally closed editor has no pending gesture to flush. The
            // caller reaps that exact session and propagates any worker failure.
            reap_disconnected()?;
            Ok(None)
        }
    }
}

fn flush_session_requests(
    requests: Vec<(InstanceId, uuid::Uuid, FlushRequestSender)>,
    mut reap_disconnected: impl FnMut(InstanceId, uuid::Uuid) -> Result<(), String>,
) -> Result<(), String> {
    let mut responses = Vec::with_capacity(requests.len());
    for (instance, session_id, request) in requests {
        let response = request_session_flush(&request, || reap_disconnected(instance, session_id))?;
        if let Some(response) = response {
            responses.push((instance, session_id, response));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    for (instance, session_id, response) in responses {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match response.recv_timeout(remaining) {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return Err("finish the active native plug-in gesture first".into()),
            Ok(Err(error)) => return Err(error),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                reap_disconnected(instance, session_id)?;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return Err("native plug-in gesture flush timed out".into());
            }
        }
    }
    Ok(())
}

/// 保存前のエディタ確定待ちの結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveEditorFlush {
    /// 完了済みの操作をすべてプロジェクトへ反映した。
    Settled,
    /// 再生・録音中のため未確定の入力を待たなかった。外部プラグイン状態の取得は延期される。
    Deferred,
}

/// 確定待ちの失敗を、保存を止める失敗と、外部プラグイン状態だけ延期する失敗に分ける。
///
/// 失敗の後で改めて再生・録音中かを確認する。失敗した瞬間に停止していたなら、
/// エンジンは状態を取得しに行くので、未確定入力を含めないよう従来どおりエラーを返す。
fn save_flush_outcome(
    flush: Result<(), String>,
    transport_active: impl Fn() -> bool,
) -> Result<SaveEditorFlush, String> {
    match flush {
        Ok(()) => Ok(SaveEditorFlush::Settled),
        Err(_) if transport_active() => Ok(SaveEditorFlush::Deferred),
        Err(error) => Err(error),
    }
}

// Receipt waits run on the caller after the supervisor has consumed every flush
// request. A timeout cannot leave a re-arm occupying the supervisor or its queue.
fn flush_then_settle_capture(
    flush: impl FnOnce() -> Result<(), String>,
    settle: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    flush()?;
    settle()
}

impl NativeEditors {
    pub(crate) fn owner_process(&self, instance: InstanceId) -> Option<(u32, std::path::PathBuf)> {
        self.sessions
            .lock()
            .ok()?
            .get(&instance)?
            .editor
            .owner_process()
    }

    fn lock_for(
        &self,
        locks: &InstanceLocks,
        instance: InstanceId,
    ) -> Result<Arc<Mutex<()>>, &'static str> {
        let mut locks = locks
            .lock()
            .map_err(|_| "plugin editor registry unavailable")?;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err("plugin editor registry is shutting down");
        }
        Ok(Arc::clone(
            locks
                .entry(instance)
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        ))
    }

    fn instance_lock(&self, instance: InstanceId) -> Result<Arc<Mutex<()>>, &'static str> {
        self.lock_for(&self.instance_locks, instance)
    }

    /// Serializes a complete native/generic window choice, including the webview lookup and build.
    /// Tauri can wait for its event loop; shutdown on that loop therefore waits for native
    /// lifecycle operations only, never for this UI gate.
    pub(crate) fn with_window_operation<T>(
        &self,
        instance: InstanceId,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let lock = self
            .lock_for(&self.window_locks, instance)
            .map_err(str::to_owned)?;
        let _guard = lock
            .lock()
            .map_err(|_| "plugin editor registry unavailable".to_owned())?;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err("plugin editor registry is shutting down".into());
        }
        operation()
    }

    fn with_instance_operation<T>(
        &self,
        instance: InstanceId,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let lock = self.instance_lock(instance).map_err(str::to_owned)?;
        let _guard = lock
            .lock()
            .map_err(|_| "plugin editor registry unavailable".to_owned())?;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err("plugin editor registry is shutting down".into());
        }
        operation()
    }

    /// Chooses the native view or leaves the processor available to the generic editor.
    pub(crate) fn prepare_window(
        &self,
        facade: &DesktopFacade,
        state: &PluginEditorState,
        title: &str,
        prefer_native: bool,
        bar: Option<settings::Controller>,
    ) -> Result<bool, String> {
        let instance = state.instance_id;
        self.with_instance_operation(instance, || {
            if self.handoff_active.load(Ordering::Acquire) {
                return Err(
                    "native plug-in editors are paused while opening another project".into(),
                );
            }
            if prefer_native && self.open_locked(facade, state, title, bar)? {
                return Ok(true);
            }
            // Settle any vendor gestures before letting a generic editor access the processor.
            self.close_locked(instance)?;
            Ok(false)
        })
    }

    fn open_locked(
        &self,
        facade: &DesktopFacade,
        state: &PluginEditorState,
        title: &str,
        bar: Option<settings::Controller>,
    ) -> Result<bool, String> {
        let instance = state.instance_id;
        let Some(editor) = facade.native_plugin_editor(instance)? else {
            return Ok(false);
        };
        let existing = {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| "plugin editor registry unavailable")?;
            match sessions.get(&instance) {
                Some(session) if session.editor.same_processor(&editor) => Some(Ok((
                    session.stop.clone(),
                    session.editor.clone(),
                    session
                        .worker
                        .as_ref()
                        .is_some_and(std::thread::JoinHandle::is_finished),
                ))),
                Some(_) => sessions.remove(&instance).map(Err),
                None => None,
            }
        };
        match existing {
            Some(Ok((stop, current_editor, worker_finished))) => {
                if !stop.load(Ordering::Acquire)
                    && !worker_finished
                    && matches!(current_editor.status(), Ok(Some(_)))
                {
                    return current_editor
                        .open(title)
                        .map(|_| true)
                        .map_err(|_| "plugin editor could not be focused".into());
                }

                // A naturally closed view leaves a completed supervisor in the
                // registry. Reap it outside the map mutex so its result is not
                // lost, then allow a cleanly completed editor to reopen.
                let session = self
                    .sessions
                    .lock()
                    .map_err(|_| "plugin editor registry unavailable")?
                    .remove(&instance);
                if let Some(session) = session {
                    // Let an already-closed window's supervisor consume its
                    // close boundary; sending another close could create a
                    // second boundary after the one it is acknowledging.
                    reap_before_reopen(stop_and_reap(session, false), || {
                        editor.mark_capture_uncertain()
                    });
                }
            }
            Some(Err(session)) => {
                reap_before_reopen(stop_and_reap(session, true), || {
                    editor.mark_capture_uncertain()
                });
            }
            None => {}
        }
        if editor
            .open_with_bar(title, bar.as_ref().map(|b| &b.projection))
            .is_err()
        {
            // A processor can advertise a view yet fail to attach it on this host.
            // Preserve the existing generic-editor indication instead of turning
            // that vendor-specific native failure into an application error.
            return Ok(false);
        }
        let id = uuid::Uuid::new_v4();
        let stop = Arc::new(AtomicBool::new(false));
        let supervisor_facade = facade.clone();
        let supervisor_editor = editor.clone();
        let supervisor_stop = stop.clone();
        let inspection = Arc::new(Mutex::new(()));
        let supervisor_inspection = inspection.clone();
        let (flush_requests, flush_receiver) = std::sync::mpsc::sync_channel(1);
        let (start_tx, start_rx) = std::sync::mpsc::sync_channel(0);
        let started = std::thread::Builder::new()
            .name("float-native-editor".into())
            .spawn(move || {
                if start_rx.recv().is_err() {
                    return Err("plugin editor lifecycle unavailable");
                }
                supervise(
                    &supervisor_facade,
                    instance,
                    &supervisor_editor,
                    &supervisor_stop,
                    &supervisor_inspection,
                    &flush_receiver,
                )
            });
        match started {
            Ok(worker) => {
                let mut sessions = match self.sessions.lock() {
                    Ok(sessions) => sessions,
                    Err(_) => {
                        drop(start_tx);
                        let _ = editor.close();
                        let _ = worker.join();
                        return Err("plugin editor registry unavailable".into());
                    }
                };
                sessions.insert(
                    instance,
                    Session {
                        id,
                        stop: stop.clone(),
                        flush_requests,
                        editor: editor.clone(),
                        worker: Some(worker),
                    },
                );
                drop(sessions);
                let _ = start_tx.send(());
                if let Some(bar) = bar
                    && bar
                        .start(self.clone(), id, facade.clone(), editor, inspection)
                        .is_err()
                {
                    self.close_locked(instance)?;
                    return Ok(false);
                }
            }
            Err(_) => {
                let _ = editor.close();
                return Err("plugin editor lifecycle could not start".into());
            }
        }
        Ok(true)
    }

    /// Finish pending rollbacks and close views while their project service still exists.
    pub(crate) fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        let locks = match self.instance_locks.lock() {
            Ok(locks) => locks.values().cloned().collect::<Vec<_>>(),
            Err(poisoned) => poisoned.into_inner().values().cloned().collect::<Vec<_>>(),
        };
        // Waiting for one processor is limited to its own lifecycle lock during
        // normal operation. Shutdown is the sole operation that joins all views.
        let _guards = locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();
        let sessions: Vec<Session> = match self.sessions.lock() {
            Ok(mut sessions) => sessions.drain().map(|(_, session)| session).collect(),
            Err(poisoned) => poisoned
                .into_inner()
                .drain()
                .map(|(_, session)| session)
                .collect(),
        };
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
        self.with_instance_operation(instance, || self.close_locked(instance))
    }

    /// Flush completed synthetic gestures before a history move or save.
    ///
    /// The registry mutex is released before waiting so supervisors can commit
    /// their pending editor events through the serialized project service.
    pub(crate) fn flush_pending_gestures(&self) -> Result<(), String> {
        let requests = {
            let sessions = self
                .sessions
                .lock()
                .map_err(|_| "plugin editor registry unavailable")?;
            sessions
                .iter()
                .map(|(instance, session)| {
                    (
                        (*instance, session.id, session.flush_requests.clone()),
                        (*instance, session.id, session.editor.clone()),
                    )
                })
                .collect::<Vec<_>>()
        };
        let (requests, editors): (Vec<_>, Vec<_>) = requests.into_iter().unzip();
        flush_then_settle_capture(
            || {
                flush_session_requests(requests, |instance, session_id| {
                    self.reap_disconnected_session(instance, session_id)
                })
            },
            || {
                for (instance, session_id, editor) in editors {
                    let current = self
                        .sessions
                        .lock()
                        .map_err(|_| "plugin editor registry unavailable")?
                        .get(&instance)
                        .is_some_and(|session| {
                            session.id == session_id && session.editor.same_processor(&editor)
                        });
                    if !current {
                        continue;
                    }
                    match editor.settle_editor_events_for_capture() {
                        Ok(true) => {}
                        Ok(false) => {
                            return Err("finish the active native plug-in gesture first".into());
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
                Ok(())
            },
        )
    }

    /// 保存前にエディタの確定済み操作を反映する。再生・録音中だけ、反映できなくても保存を止めない。
    ///
    /// 再生中はエンジンが外部プラグインの完全状態取得を延期する（ADR-0094）ので、
    /// 未確定のエディタ入力を待つ必要がない。譜面やミキサーなど確定済みの内容は先に保存し、
    /// 外部プラグインの状態だけを停止後に回す。停止中の失敗は従来どおりエラーにして、
    /// 未確定入力を含んだまま状態を取得しない（ADR-0095）。
    pub(crate) fn flush_pending_gestures_for_save(
        &self,
        transport_active: impl Fn() -> bool,
    ) -> Result<SaveEditorFlush, String> {
        save_flush_outcome(self.flush_pending_gestures(), transport_active)
    }

    /// Prevents new native editor windows and closes existing ones before a project handoff.
    /// The normal supervisor close path drains and commits completed gestures before returning.
    pub(crate) fn begin_handoff(&self) -> Result<(), String> {
        self.handoff_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "a project handoff is already in progress".to_owned())?;
        let locks = match self.instance_locks.lock() {
            Ok(locks) => locks.values().cloned().collect::<Vec<_>>(),
            Err(_) => {
                self.handoff_active.store(false, Ordering::Release);
                return Err("plugin editor registry unavailable".into());
            }
        };
        // Wait for any open operation admitted before the flag changed. New opens check the flag
        // in prepare_window and cannot call the vendor after this barrier.
        for lock in locks {
            let guard = match lock.lock() {
                Ok(guard) => guard,
                Err(_) => {
                    self.handoff_active.store(false, Ordering::Release);
                    return Err("plugin editor lifecycle unavailable".into());
                }
            };
            drop(guard);
        }
        let instances = match self.sessions.lock() {
            Ok(sessions) => sessions.keys().copied().collect::<Vec<_>>(),
            Err(_) => {
                self.handoff_active.store(false, Ordering::Release);
                return Err("plugin editor registry unavailable".into());
            }
        };
        for instance in instances {
            if let Err(error) = self.close(instance) {
                self.handoff_active.store(false, Ordering::Release);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Restores native editor admission after a cancelled or failed handoff.
    pub(crate) fn end_handoff(&self) {
        self.handoff_active.store(false, Ordering::Release);
    }

    fn reap_disconnected_session(
        &self,
        instance: InstanceId,
        session_id: uuid::Uuid,
    ) -> Result<(), String> {
        let session = {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| "plugin editor registry unavailable")?;
            match sessions.get(&instance) {
                Some(session) if session.id == session_id => sessions.remove(&instance),
                // A concurrent close/reopen already took ownership of reaping
                // this session, so it must not make the flush fail.
                _ => None,
            }
        };
        if let Some(session) = session
            && let Some(worker) = session.worker
        {
            join_worker(worker).map_err(str::to_owned)?;
        }
        Ok(())
    }

    fn close_locked(&self, instance: InstanceId) -> Result<(), String> {
        let pending = {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| "plugin editor registry unavailable")?;
            sessions.get_mut(&instance).map(|session| {
                session.stop.store(true, Ordering::Release);
                (session.id, session.worker.take())
            })
        };
        if let Some((id, worker)) = pending {
            // The supervisor owns close: it first asks the child to publish a
            // WindowClosed boundary, then drains queued edits before rollback.
            let result = worker.map_or(Err("plugin editor lifecycle unavailable"), join_worker);
            if let Ok(mut sessions) = self.sessions.lock()
                && sessions
                    .get(&instance)
                    .is_some_and(|session| session.id == id)
            {
                sessions.remove(&instance);
            }
            result.map_err(|_| "plugin editor could not be closed")?;
        }
        Ok(())
    }
}

fn join_worker(
    worker: std::thread::JoinHandle<Result<(), &'static str>>,
) -> Result<(), &'static str> {
    worker
        .join()
        .map_err(|_| "plugin editor lifecycle failed")?
}

/// Settles a previous session's outcome before a new window is opened.
///
/// The previous supervisor has already been joined and removed from the
/// registry, so a failed close must not block the user forever: it used to
/// return "plugin editor could not be closed" on every later open. The failure
/// only means the close boundary could not be proven, so external-state
/// capture stays blocked until the next clean boundary.
fn reap_before_reopen(reaped: Result<(), &'static str>, mark_uncertain: impl FnOnce()) {
    if reaped.is_err() {
        mark_uncertain();
    }
}

fn stop_and_reap(mut session: Session, request_stop: bool) -> Result<(), &'static str> {
    if request_stop {
        session.stop.store(true, Ordering::Release);
    }
    if let Some(worker) = session.worker.take() {
        join_worker(worker)?;
    } else {
        session
            .editor
            .close()
            .map_err(|_| "plugin editor could not be closed")?;
    }
    Ok(())
}

#[derive(Clone)]
struct Gesture {
    id: u64,
    parameter: String,
    minimum: f64,
    maximum: f64,
    value: Option<f64>,
    fence: float_engine::PluginEditorGestureFence,
    origin: GestureOrigin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureOrigin {
    Explicit,
    Synthetic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GestureEndAction {
    AbortBatch,
    ContinueNoop,
    CommitValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnsafeEditorEventAction {
    CaptureExternalState,
    CloseAndRollback,
}

fn unsafe_editor_event_action(
    dropped: u64,
    kind: Option<SandboxEditorEventKind>,
    has_active_protected_gesture: bool,
) -> UnsafeEditorEventAction {
    if dropped > 0
        || kind == Some(SandboxEditorEventKind::ExternalState)
        || matches!(
            kind,
            Some(
                SandboxEditorEventKind::PerformEdit | SandboxEditorEventKind::SyntheticPerformEdit
            )
        ) && !has_active_protected_gesture
    {
        UnsafeEditorEventAction::CaptureExternalState
    } else {
        UnsafeEditorEventAction::CloseAndRollback
    }
}

fn gesture_end_action(
    gesture: Option<(u64, GestureOrigin, bool)>,
    event: &SandboxEditorEvent,
) -> GestureEndAction {
    let Some((gesture_id, origin, has_value)) = gesture else {
        return GestureEndAction::AbortBatch;
    };
    let Some(expected_origin) = gesture_origin(event.kind) else {
        return GestureEndAction::AbortBatch;
    };
    if gesture_id != event.gesture_id || origin != expected_origin {
        GestureEndAction::AbortBatch
    } else if !has_value {
        GestureEndAction::ContinueNoop
    } else {
        GestureEndAction::CommitValue
    }
}

fn settle_pending_before_synthetic_begin(
    pending_is_due: bool,
    parameter_id: u32,
    settle: impl FnOnce(u32) -> bool,
) -> bool {
    !pending_is_due || settle(parameter_id)
}

fn synthetic_parameter_is_due<G>(
    pending: &HashMap<u32, PendingSyntheticGesture<G>>,
    parameter_id: u32,
    now: Instant,
) -> bool {
    pending
        .get(&parameter_id)
        .is_some_and(|held| held.deadline <= now)
}

fn fence_is_proven_stale(current_target_matches: Option<bool>) -> bool {
    current_target_matches == Some(false)
}

fn accept_parameter_restore<E>(result: Result<(), E>, mark_uncertain: impl FnOnce()) -> bool {
    if result.is_ok() {
        true
    } else {
        mark_uncertain();
        false
    }
}

struct PendingSyntheticGesture<G> {
    gesture: G,
    started_at: Instant,
    deadline: Instant,
    sequence: u64,
}

const MAX_PENDING_SYNTHETIC_GESTURES: usize = 32;
const SYNTHETIC_GESTURE_WINDOW: Duration = Duration::from_millis(180);
const MAX_SYNTHETIC_GESTURE_HOLD: Duration = Duration::from_secs(1);

fn synthetic_gesture_deadline(started_at: Instant, now: Instant) -> Instant {
    (now + SYNTHETIC_GESTURE_WINDOW).min(started_at + MAX_SYNTHETIC_GESTURE_HOLD)
}

fn queue_synthetic_gesture<G>(
    pending: &mut HashMap<u32, PendingSyntheticGesture<G>>,
    parameter_id: u32,
    gesture: G,
    now: Instant,
    sequence: u64,
    same_target_epoch: impl FnOnce(&G, &G) -> bool,
) {
    if let Some(previous) = pending.get_mut(&parameter_id)
        && same_target_epoch(&previous.gesture, &gesture)
    {
        previous.gesture = gesture;
        previous.deadline = synthetic_gesture_deadline(previous.started_at, now);
        previous.sequence = sequence;
        return;
    }
    // A superseding target epoch makes the old preview stale. Discard it
    // without restoring over the newer processor value or poisoning capture.
    pending.remove(&parameter_id);
    pending.insert(
        parameter_id,
        PendingSyntheticGesture {
            gesture,
            started_at: now,
            deadline: synthetic_gesture_deadline(now, now),
            sequence,
        },
    );
}

fn can_acknowledge_event_batch(
    capture_uncertain: bool,
    close_requested: bool,
    close_sent: bool,
    active_gestures: usize,
    pending_synthetic: usize,
) -> bool {
    !capture_uncertain
        && !close_requested
        && !close_sent
        && active_gestures == 0
        && pending_synthetic == 0
}

fn gesture_origin(kind: SandboxEditorEventKind) -> Option<GestureOrigin> {
    match kind {
        SandboxEditorEventKind::BeginEdit
        | SandboxEditorEventKind::PerformEdit
        | SandboxEditorEventKind::EndEdit => Some(GestureOrigin::Explicit),
        SandboxEditorEventKind::SyntheticBeginEdit
        | SandboxEditorEventKind::SyntheticPerformEdit
        | SandboxEditorEventKind::SyntheticEndEdit => Some(GestureOrigin::Synthetic),
        SandboxEditorEventKind::WindowClosed | SandboxEditorEventKind::ExternalState => None,
    }
}

fn expired_synthetic_parameters<G>(
    pending: &HashMap<u32, PendingSyntheticGesture<G>>,
    now: Instant,
) -> Vec<(u32, u64)> {
    let mut expired = pending
        .iter()
        .filter(|(_, held)| held.deadline <= now)
        .map(|(parameter_id, held)| (*parameter_id, held.sequence))
        .collect::<Vec<_>>();
    expired.sort_by_key(|(_, sequence)| *sequence);
    expired
}

fn oldest_synthetic_parameter<G>(
    pending: &HashMap<u32, PendingSyntheticGesture<G>>,
) -> Option<u32> {
    pending
        .iter()
        .min_by_key(|(_, held)| held.sequence)
        .map(|(parameter_id, _)| *parameter_id)
}

fn synthetic_capacity_eviction_parameter<G>(
    pending: &HashMap<u32, PendingSyntheticGesture<G>>,
    incoming_parameter: u32,
) -> Option<u32> {
    (pending.len() >= MAX_PENDING_SYNTHETIC_GESTURES && !pending.contains_key(&incoming_parameter))
        .then(|| oldest_synthetic_parameter(pending))
        .flatten()
}

impl Gesture {
    fn parameter(state: &PluginEditorState, event: &SandboxEditorEvent) -> Option<String> {
        if event.gesture_id == 0 {
            return None;
        }
        Some(match state.plugin_id.backend {
            PluginBackendKind::Au => event.parameter_id.to_string(),
            PluginBackendKind::Vst3 => format!("vst3:{}", event.parameter_id),
            _ => return None,
        })
    }

    fn begin(
        state: &PluginEditorState,
        event: &SandboxEditorEvent,
        fence: float_engine::PluginEditorGestureFence,
        origin: GestureOrigin,
    ) -> Option<Self> {
        let parameter = Self::parameter(state, event)?;
        if fence.instance() != state.instance_id {
            return None;
        }
        let metadata = state.parameters.iter().find(|p| p.id == parameter)?;
        Some(Self {
            id: event.gesture_id,
            parameter,
            minimum: metadata.minimum,
            maximum: metadata.maximum,
            value: None,
            fence,
            origin,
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
) -> bool {
    if gesture.value.is_none() {
        // A BeginEdit without PerformEdit has not changed the processor value.
        return true;
    }
    let restored = facade
        .committed_plugin_parameter_overrides(instance)
        .ok()
        .filter(|(backend, _, _)| {
            matches!(backend, PluginBackendKind::Au | PluginBackendKind::Vst3)
        })
        .and_then(|(_, _, overrides)| explicit_rollback_value(&overrides, &gesture.parameter))
        .is_some_and(|value| {
            value.is_finite() && editor.restore_parameter(native_id, value).is_ok()
        });
    if !restored {
        // Missing overrides may be supplied by an opaque state blob; a metadata
        // default is not evidence of the parameter's prior native value.
        editor.mark_capture_uncertain();
    }
    restored
}

fn commit_or_rollback(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    committed: &mut Option<PluginEditorState>,
    parameter_id: u32,
    gesture: Gesture,
) -> bool {
    let Some(value) = gesture.value else {
        return true;
    };
    if let Ok(updated) = facade.commit_plugin_editor_gesture(gesture.fence.clone(), value) {
        record_committed_state(committed, updated);
        true
    } else {
        rollback(facade, instance, editor, parameter_id, &gesture)
    }
}

fn flush_pending_synthetic(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    committed: &mut Option<PluginEditorState>,
    pending: &mut HashMap<u32, PendingSyntheticGesture<Gesture>>,
    parameter_id: u32,
) -> bool {
    let Some(held) = pending.remove(&parameter_id) else {
        return true;
    };
    let Some(value) = held.gesture.value else {
        return true;
    };
    if let Ok(updated) = facade.commit_plugin_editor_gesture(held.gesture.fence.clone(), value) {
        record_committed_state(committed, updated);
        return true;
    }

    // A newer edit can advance this parameter's target epoch while a value is
    // held. If the service can prove that the old fence is stale, the preview
    // has already been superseded and must not be restored over the new value.
    let current_target_matches = facade
        .plugin_editor_gesture_context(instance, held.gesture.parameter.clone(), editor)
        .ok()
        .map(|(_, current_fence)| held.gesture.fence.same_target_epoch(&current_fence));
    if fence_is_proven_stale(current_target_matches) {
        return true;
    }

    rollback(facade, instance, editor, parameter_id, &held.gesture)
}

fn flush_expired_synthetic(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    committed: &mut Option<PluginEditorState>,
    pending: &mut HashMap<u32, PendingSyntheticGesture<Gesture>>,
    active_synthetic_parameters: &HashSet<u32>,
    now: Instant,
) -> bool {
    let mut safe = true;
    for (parameter_id, _) in
        expired_synthetic_parameters_excluding(pending, active_synthetic_parameters, now)
    {
        safe &= flush_pending_synthetic(facade, instance, editor, committed, pending, parameter_id);
    }
    safe
}

fn expired_synthetic_parameters_excluding<G>(
    pending: &HashMap<u32, PendingSyntheticGesture<G>>,
    protected_parameters: &HashSet<u32>,
    now: Instant,
) -> Vec<(u32, u64)> {
    expired_synthetic_parameters(pending, now)
        .into_iter()
        .filter(|(parameter_id, _)| !protected_parameters.contains(parameter_id))
        .collect()
}

fn flush_all_pending_synthetic(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    committed: &mut Option<PluginEditorState>,
    pending: &mut HashMap<u32, PendingSyntheticGesture<Gesture>>,
) -> bool {
    let mut ordered = pending
        .iter()
        .map(|(parameter_id, held)| (*parameter_id, held.sequence))
        .collect::<Vec<_>>();
    ordered.sort_by_key(|(_, sequence)| *sequence);
    let mut safe = true;
    for (parameter_id, _) in ordered {
        safe &= flush_pending_synthetic(facade, instance, editor, committed, pending, parameter_id);
    }
    safe
}

fn rollback_pending_synthetic(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    pending: &mut HashMap<u32, PendingSyntheticGesture<Gesture>>,
) -> bool {
    let mut ordered = pending
        .drain()
        .map(|(parameter_id, held)| (parameter_id, held.sequence, held.gesture))
        .collect::<Vec<_>>();
    ordered.sort_by_key(|(_, sequence, _)| *sequence);
    let mut safe = true;
    for (parameter_id, _, gesture) in ordered {
        safe &= rollback(facade, instance, editor, parameter_id, &gesture);
    }
    safe
}

fn settle_window_close(
    flush_completed: impl FnOnce() -> bool,
    rollback_active: impl FnOnce() -> bool,
    acknowledge_close: impl FnOnce() -> bool,
) -> bool {
    let completed_safe = flush_completed();
    let active_safe = rollback_active();
    completed_safe && active_safe && acknowledge_close()
}

fn explicit_rollback_value(
    overrides: &std::collections::BTreeMap<String, f64>,
    parameter: &str,
) -> Option<f64> {
    overrides
        .get(parameter)
        .copied()
        .filter(|value| value.is_finite())
}

/// Upper bound per supervision tick. The host takes at most this many from the shared counter and
/// leaves the rest there, so a backlog is drained over later ticks without losing a press.
const MAX_FORWARDED_TOGGLES_PER_TICK: u32 = 8;
/// Pressed-but-unacknowledged requests held per editor instance. Presses beyond this stay in the shared
/// counter (the source of truth) until there is room; an unacknowledged press is never dropped.
const MAX_PENDING_NATIVE_TOGGLES: u32 = 64;

/// Per-editor-instance press queue, owned by the project session's facade.
///
/// Every press keeps a stable `<client>:<sequence>` id until the backend acknowledges it, so a retry after
/// an ambiguous failure cannot toggle twice. The queue lives with the facade (project session), not in a
/// process-global: a project switch drops it, and opening another editor never touches this one.
#[derive(Debug)]
pub(crate) struct NativeToggleQueue {
    client: String,
    next_sequence: u64,
    pending: std::collections::VecDeque<String>,
}

impl NativeToggleQueue {
    pub(crate) fn new(client: String) -> Self {
        Self {
            client,
            next_sequence: 1,
            pending: std::collections::VecDeque::new(),
        }
    }

    /// The registration ticket this queue's request ids are issued under.
    pub(crate) fn client(&self) -> &str {
        &self.client
    }

    /// Editor closed: bounded delivery attempts of what is already queued; the rest is cancelled.
    pub(crate) fn finish(&mut self, sink: &dyn Fn(&str) -> bool) {
        for _ in 0..3 {
            self.tick(|_| 0, sink);
            if self.pending.is_empty() {
                break;
            }
        }
        self.pending.clear();
    }

    /// One supervision tick. `take(n)` removes at most `n` presses from the shared counter; it is only
    /// asked for as many as the queue can hold, so a full queue leaves the backlog in the counter.
    pub(crate) fn tick(&mut self, take: impl FnOnce(u32) -> u32, sink: &dyn Fn(&str) -> bool) {
        let free = MAX_PENDING_NATIVE_TOGGLES.saturating_sub(self.pending.len() as u32);
        let want = free.min(MAX_FORWARDED_TOGGLES_PER_TICK);
        let taken = if want == 0 { 0 } else { take(want).min(want) };
        for _ in 0..taken {
            self.pending
                .push_back(format!("{}:{}", self.client, self.next_sequence));
            self.next_sequence += 1;
        }
        while let Some(id) = self.pending.front() {
            if !sink(id) {
                break; // keep it (same id) and retry on the next tick
            }
            self.pending.pop_front();
        }
    }
}

/// Source name a native editor instance registers its transport ticket under (internal, never client-supplied).
fn native_source(instance: InstanceId) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    instance.hash(&mut hasher);
    format!("native:{:016x}", hasher.finish())
}

fn record_committed_state(committed: &mut Option<PluginEditorState>, updated: PluginEditorState) {
    *committed = Some(updated);
}

fn changed_parameters<'a>(
    previous: Option<&PluginEditorState>,
    current: &'a PluginEditorState,
) -> Vec<&'a crate::facade::PluginEditorParameter> {
    let old_values = previous
        .map(|state| {
            state
                .parameters
                .iter()
                .map(|parameter| (parameter.id.as_str(), parameter.value))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    current
        .parameters
        .iter()
        .filter(|parameter| {
            old_values
                .get(parameter.id.as_str())
                .is_none_or(|old_value| *old_value != parameter.value)
        })
        .collect()
}

/// Runs one editor session and, however it ends, delivers/cancels its queued Space presses and retires its
/// transport ticket (bounded; nothing queued can execute after the session).
fn supervise(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    stop: &AtomicBool,
    inspection: &Mutex<()>,
    flush_requests: &std::sync::mpsc::Receiver<std::sync::mpsc::SyncSender<Result<bool, String>>>,
) -> Result<(), &'static str> {
    let result = supervise_session(facade, instance, editor, stop, inspection, flush_requests);
    facade.native_toggle_close(instance, &native_source(instance));
    result
}

fn supervise_session(
    facade: &DesktopFacade,
    instance: InstanceId,
    editor: &NativePluginEditor,
    stop: &AtomicBool,
    inspection: &Mutex<()>,
    flush_requests: &std::sync::mpsc::Receiver<std::sync::mpsc::SyncSender<Result<bool, String>>>,
) -> Result<(), &'static str> {
    let mut gestures: HashMap<u32, Gesture> = HashMap::new();
    let mut pending_synthetic: HashMap<u32, PendingSyntheticGesture<Gesture>> = HashMap::new();
    let mut next_pending_sequence = 0_u64;
    let mut pending_ack_sequence = None;
    let mut checked = Instant::now();
    let mut committed = facade.plugin_editor_state(instance).ok();
    let mut close_sent = false;
    let mut close_error = false;
    let mut boundary_seen = false;
    let mut close_boundary_sequence = None;
    let mut close_boundary_uncertain = false;
    let mut editor_current = true;
    let mut pending_external_state_sequence = None;

    loop {
        let mut close_requested = stop.load(Ordering::Acquire);
        // Loading replaces the processor before saving the project. Do not close
        // the old view in that interval: the settings worker still needs to
        // distinguish a user close from a replacement. Never block gesture drains.
        if checked.elapsed() >= Duration::from_millis(500)
            && let Ok(_guard) = inspection.try_lock()
        {
            if !facade
                .native_plugin_editor(instance)
                .ok()
                .flatten()
                .is_some_and(|current| editor.same_processor(&current))
            {
                close_requested = true;
                editor_current = false;
            }
            if !matches!(editor.status(), Ok(Some(_))) {
                close_requested = true;
            }
            let Ok(revision) = facade.plugin_instance_revision(instance) else {
                break;
            };
            if !revision.exists {
                close_requested = true;
                editor_current = false;
            }
            if committed
                .as_ref()
                .is_none_or(|old| old.revision != revision.revision.get())
            {
                let Ok(current) = facade.plugin_editor_state(instance) else {
                    break;
                };
                // Global revisions also advance for unrelated parameters, mix,
                // and arrangement edits. Target-specific fences decide whether
                // each pending target remains safe when it is flushed.
                let mut restore_failed = false;
                for parameter in changed_parameters(committed.as_ref(), &current) {
                    let id = parameter
                        .id
                        .strip_prefix("vst3:")
                        .unwrap_or(&parameter.id)
                        .parse::<u32>();
                    if let Ok(id) = id
                        && !accept_parameter_restore(
                            editor
                                .restore_parameter(id, parameter.value)
                                .map_err(|_| ()),
                            || editor.mark_capture_uncertain(),
                        )
                    {
                        restore_failed = true;
                        break;
                    }
                }
                committed = Some(current);
                if restore_failed {
                    // The committed project has advanced, but the native
                    // processor did not accept its matching parameter restore.
                    // Close and keep capture blocked instead of treating the
                    // editor/project pair as settled.
                    editor_current = false;
                    close_requested = true;
                }
            }
            checked = Instant::now();
        }

        if close_requested && !close_sent {
            // A normal close flushes completed synthetic values before asking
            // the child to publish WindowClosed. Stale processors are rolled
            // back instead; their old fences must never be committed.
            let safe = if editor_current {
                flush_all_pending_synthetic(
                    facade,
                    instance,
                    editor,
                    &mut committed,
                    &mut pending_synthetic,
                )
            } else {
                rollback_pending_synthetic(facade, instance, editor, &mut pending_synthetic)
            };
            if !safe {
                editor.mark_capture_uncertain();
            }
            close_sent = true;
            close_error = editor.close().is_err();
            if close_error {
                break;
            }
        }

        facade.native_toggle_tick(instance, &native_source(instance), |max| {
            editor.take_transport_toggles(max)
        });
        let batch = editor.drain_events(128);
        let unsafe_action = unsafe_editor_event_action(
            batch
                .dropped
                .max(u64::from(pending_external_state_sequence.is_some())),
            None,
            !gestures.is_empty(),
        );
        if unsafe_action == UnsafeEditorEventAction::CaptureExternalState
            && (batch.capture_uncertain
                || (gestures.is_empty() && !editor.has_active_user_gesture()))
            && !batch
                .events
                .iter()
                .any(|event| event.kind == SandboxEditorEventKind::WindowClosed)
        {
            // A vendor preset can publish more callbacks than the gesture ring,
            // or continue a burst while the host catches up. Rolling back the
            // retained tail would apply stale project overrides over the vendor
            // state. Discard parameter interpretation and recover with one full
            // state capture while keeping the editor open.
            if !editor.has_active_user_gesture() {
                gestures.clear();
                pending_synthetic.clear();
                pending_ack_sequence = None;
            }
            pending_external_state_sequence = (!editor
                .acknowledge_external_state_change(batch.publication_sequence))
            .then_some(batch.publication_sequence);
            std::thread::sleep(Duration::from_millis(30));
            continue;
        }

        let batch_had_events = !batch.events.is_empty();
        if batch_had_events {
            pending_ack_sequence = Some(batch.publication_sequence);
        }
        let batch_uncertain = batch.capture_uncertain;
        let mut close_requested_by_event = false;
        let mut external_state_change = false;

        for event in batch.events {
            if editor.is_external_event(event.kind) {
                continue;
            }
            match event.kind {
                SandboxEditorEventKind::ExternalState => {
                    unreachable!("external event already handled")
                }
                SandboxEditorEventKind::WindowClosed => {
                    boundary_seen = true;
                    close_boundary_sequence = Some(batch.publication_sequence);
                    close_boundary_uncertain = batch_uncertain;
                    break;
                }
                SandboxEditorEventKind::BeginEdit | SandboxEditorEventKind::SyntheticBeginEdit => {
                    if !editor_current {
                        continue;
                    }
                    if event.kind.is_synthetic()
                        && !settle_pending_before_synthetic_begin(
                            synthetic_parameter_is_due(
                                &pending_synthetic,
                                event.parameter_id,
                                Instant::now(),
                            ),
                            event.parameter_id,
                            |parameter_id| {
                                flush_pending_synthetic(
                                    facade,
                                    instance,
                                    editor,
                                    &mut committed,
                                    &mut pending_synthetic,
                                    parameter_id,
                                )
                            },
                        )
                    {
                        // The event batch is already drained. Stop before
                        // obtaining a new fence or dropping later events.
                        editor.mark_capture_uncertain();
                        close_requested_by_event = true;
                        break;
                    }
                    if !event.kind.is_synthetic()
                        && !flush_all_pending_synthetic(
                            facade,
                            instance,
                            editor,
                            &mut committed,
                            &mut pending_synthetic,
                        )
                    {
                        close_requested_by_event = true;
                    }
                    if let Some(old) = gestures.remove(&event.parameter_id)
                        && !rollback(facade, instance, editor, event.parameter_id, &old)
                    {
                        close_requested_by_event = true;
                    }
                    if gestures.len() >= 32 {
                        close_requested_by_event = true;
                        editor.mark_capture_uncertain();
                        break;
                    }
                    let state = committed
                        .clone()
                        .or_else(|| facade.plugin_editor_state(instance).ok());
                    let context = state.as_ref().and_then(|state| {
                        Gesture::parameter(state, &event).and_then(|parameter| {
                            facade
                                .plugin_editor_gesture_context(instance, parameter, editor)
                                .ok()
                        })
                    });
                    if let Some((state, fence)) = context
                        && let Some(gesture) = Gesture::begin(
                            &state,
                            &event,
                            fence,
                            gesture_origin(event.kind).expect("begin events have a gesture origin"),
                        )
                    {
                        record_committed_state(&mut committed, state);
                        gestures.insert(event.parameter_id, gesture);
                    } else {
                        editor.mark_capture_uncertain();
                        close_requested_by_event = true;
                    }
                }
                SandboxEditorEventKind::PerformEdit
                | SandboxEditorEventKind::SyntheticPerformEdit => {
                    if !editor_current {
                        continue;
                    }
                    let expected_origin =
                        gesture_origin(event.kind).expect("perform events have a gesture origin");
                    let valid = gestures
                        .get_mut(&event.parameter_id)
                        .is_some_and(|gesture| {
                            gesture.origin == expected_origin && gesture.update(&event)
                        });
                    if valid {
                        if editor
                            .restore_parameter(event.parameter_id, event.value)
                            .is_err()
                        {
                            // The batch has already been drained; the remainder
                            // can no longer be replayed safely.
                            editor.mark_capture_uncertain();
                            close_requested_by_event = true;
                            break;
                        }
                    } else if let Some(gesture) = gestures.remove(&event.parameter_id) {
                        if !rollback(facade, instance, editor, event.parameter_id, &gesture) {
                            close_requested_by_event = true;
                        }
                    } else {
                        match unsafe_editor_event_action(0, Some(event.kind), !gestures.is_empty())
                        {
                            UnsafeEditorEventAction::CaptureExternalState => {
                                external_state_change = true;
                                break;
                            }
                            UnsafeEditorEventAction::CloseAndRollback => {
                                editor.mark_capture_uncertain();
                                close_requested_by_event = true;
                            }
                        }
                    }
                }
                SandboxEditorEventKind::EndEdit | SandboxEditorEventKind::SyntheticEndEdit => {
                    if !editor_current {
                        continue;
                    }
                    let gesture = gestures.remove(&event.parameter_id);
                    let action = gesture_end_action(
                        gesture
                            .as_ref()
                            .map(|gesture| (gesture.id, gesture.origin, gesture.value.is_some())),
                        &event,
                    );
                    match action {
                        GestureEndAction::AbortBatch => {
                            if let Some(gesture) = gesture.as_ref()
                                && !rollback(facade, instance, editor, event.parameter_id, gesture)
                            {
                                editor.mark_capture_uncertain();
                            }
                            // The drained remainder cannot be replayed after a
                            // malformed boundary, even when rollback succeeded.
                            editor.mark_capture_uncertain();
                            close_requested_by_event = true;
                            break;
                        }
                        GestureEndAction::ContinueNoop => {
                            // A click without a value change is a valid no-op.
                            // Continue with subsequent drained events.
                            let gesture = gesture.as_ref().expect("no-op has an active gesture");
                            let _ = rollback(facade, instance, editor, event.parameter_id, gesture);
                            continue;
                        }
                        GestureEndAction::CommitValue => {}
                    }
                    let gesture = gesture.expect("commit action has an active gesture");
                    if gesture.origin == GestureOrigin::Synthetic {
                        if let Some(oldest) = synthetic_capacity_eviction_parameter(
                            &pending_synthetic,
                            event.parameter_id,
                        ) && !flush_pending_synthetic(
                            facade,
                            instance,
                            editor,
                            &mut committed,
                            &mut pending_synthetic,
                            oldest,
                        ) {
                            editor.mark_capture_uncertain();
                            close_requested_by_event = true;
                        }
                        if close_requested_by_event {
                            if !rollback(facade, instance, editor, event.parameter_id, &gesture) {
                                editor.mark_capture_uncertain();
                            }
                            break;
                        }
                        next_pending_sequence = next_pending_sequence.saturating_add(1);
                        // Same-target synthetic triplets replace the held value;
                        // a target-epoch change discards the stale value and starts
                        // a new window. Explicit gestures always flush before BeginEdit.
                        queue_synthetic_gesture(
                            &mut pending_synthetic,
                            event.parameter_id,
                            gesture,
                            Instant::now(),
                            next_pending_sequence,
                            |previous, next| previous.fence.same_target_epoch(&next.fence),
                        );
                    } else if !commit_or_rollback(
                        facade,
                        instance,
                        editor,
                        &mut committed,
                        event.parameter_id,
                        gesture,
                    ) {
                        editor.mark_capture_uncertain();
                        close_requested_by_event = true;
                    }
                }
            }
            if close_requested_by_event {
                break;
            }
        }

        if boundary_seen {
            // Finalization below flushes completed values, rolls back active
            // gestures, then acknowledges this boundary in that order.
            break;
        }

        if external_state_change {
            gestures.clear();
            pending_synthetic.clear();
            pending_ack_sequence = None;
            pending_external_state_sequence = (!editor
                .acknowledge_external_state_change(batch.publication_sequence))
            .then_some(batch.publication_sequence);
            std::thread::sleep(Duration::from_millis(30));
            continue;
        }

        if batch_uncertain {
            for (id, gesture) in gestures.drain() {
                rollback(facade, instance, editor, id, &gesture);
            }
            if !rollback_pending_synthetic(facade, instance, editor, &mut pending_synthetic) {
                editor.mark_capture_uncertain();
            }
            if !close_sent {
                close_sent = true;
                close_error = editor.close().is_err();
                if close_error {
                    break;
                }
            }
        }

        if close_requested_by_event {
            if !rollback_pending_synthetic(facade, instance, editor, &mut pending_synthetic) {
                editor.mark_capture_uncertain();
            }
            if !close_sent {
                close_sent = true;
                close_error = editor.close().is_err();
                if close_error {
                    break;
                }
            }
        }

        let active_synthetic_parameters = gestures
            .iter()
            .filter_map(|(parameter_id, gesture)| {
                (gesture.origin == GestureOrigin::Synthetic).then_some(*parameter_id)
            })
            .collect::<HashSet<_>>();
        let safe = flush_expired_synthetic(
            facade,
            instance,
            editor,
            &mut committed,
            &mut pending_synthetic,
            &active_synthetic_parameters,
            Instant::now(),
        );
        if !safe {
            editor.mark_capture_uncertain();
            if !close_sent {
                close_sent = true;
                close_error = editor.close().is_err();
                if close_error {
                    break;
                }
            }
        }

        while let Ok(response) = flush_requests.try_recv() {
            let mut settled =
                !close_sent && !close_requested_by_event && !batch_uncertain && gestures.is_empty();
            if settled {
                settled = flush_all_pending_synthetic(
                    facade,
                    instance,
                    editor,
                    &mut committed,
                    &mut pending_synthetic,
                );
            }
            if settled && pending_synthetic.is_empty() {
                if let Some(sequence) = pending_ack_sequence
                    && editor.acknowledge_events(sequence)
                {
                    pending_ack_sequence = None;
                }
                settled = pending_ack_sequence.is_none();
            } else {
                settled = false;
            }
            let _ = response.send(Ok(settled));
        }

        if can_acknowledge_event_batch(
            batch_uncertain,
            close_requested_by_event,
            close_sent,
            gestures.len(),
            pending_synthetic.len(),
        ) && let Some(sequence) = pending_ack_sequence
            && editor.acknowledge_events(sequence)
        {
            pending_ack_sequence = None;
        }

        if close_sent && !batch_had_events {
            close_error = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    if let Some(sequence) = close_boundary_sequence {
        let mut active = std::mem::take(&mut gestures);
        let acknowledged = settle_window_close(
            || {
                if close_boundary_uncertain {
                    rollback_pending_synthetic(facade, instance, editor, &mut pending_synthetic)
                } else {
                    flush_all_pending_synthetic(
                        facade,
                        instance,
                        editor,
                        &mut committed,
                        &mut pending_synthetic,
                    )
                }
            },
            || {
                let mut safe = true;
                for (id, gesture) in active.drain() {
                    safe &= rollback(facade, instance, editor, id, &gesture);
                }
                safe
            },
            || !close_boundary_uncertain && editor.acknowledge_close(sequence),
        );
        if !acknowledged {
            editor.mark_capture_uncertain();
            close_error = true;
        }
    } else {
        for (id, gesture) in gestures {
            if !rollback(facade, instance, editor, id, &gesture) {
                editor.mark_capture_uncertain();
            }
        }
        if !pending_synthetic.is_empty()
            && !rollback_pending_synthetic(facade, instance, editor, &mut pending_synthetic)
        {
            editor.mark_capture_uncertain();
        }
    }
    if !close_sent && !boundary_seen {
        editor.mark_capture_uncertain();
        close_error |= editor.close().is_err();
    }
    if close_sent && !boundary_seen {
        close_error = true;
    }
    if close_error {
        Err("plugin editor could not be closed")
    } else {
        facade.learn_closed_plugin_sound(instance, editor.clone());
        Ok(())
    }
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
            sample_rate: 48_000,
            media_slots: Vec::new(),
            drum_track: None,
            note_range: None,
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
    fn gesture_parameter_domain_is_backend_specific_and_values_are_bounded() {
        assert_eq!(
            Gesture::parameter(
                &state(PluginBackendKind::Au),
                &event(SandboxEditorEventKind::BeginEdit, 0.0)
            ),
            Some("3".to_owned())
        );
        assert_eq!(
            Gesture::parameter(
                &state(PluginBackendKind::Vst3),
                &event(SandboxEditorEventKind::BeginEdit, 0.0)
            ),
            Some("vst3:3".to_owned())
        );
        let mut invalid = event(SandboxEditorEventKind::PerformEdit, 3000.0);
        invalid.gesture_id = 0;
        assert_eq!(
            Gesture::parameter(&state(PluginBackendKind::Au), &invalid),
            None
        );
    }

    #[test]
    fn successful_native_commit_advances_the_supervisor_snapshot() {
        let mut committed = Some(state(PluginBackendKind::Vst3));
        let mut updated = state(PluginBackendKind::Vst3);
        updated.revision = 8;
        updated.parameters[0].value = 9000.0;

        record_committed_state(&mut committed, updated);

        let committed = committed.unwrap();
        assert_eq!(committed.revision, 8);
        assert_eq!(committed.parameters[0].value, 9000.0);
    }

    #[test]
    fn rollback_does_not_use_metadata_default_for_opaque_state() {
        let overrides = std::collections::BTreeMap::new();
        assert_eq!(explicit_rollback_value(&overrides, "vst3:3"), None);
    }

    #[test]
    fn rollback_requires_an_explicit_project_override() {
        let mut overrides = std::collections::BTreeMap::new();
        assert_eq!(explicit_rollback_value(&overrides, "vst3:3"), None);

        overrides.insert("vst3:3".to_owned(), 0.75);
        assert_eq!(explicit_rollback_value(&overrides, "vst3:3"), Some(0.75));
        overrides.insert("vst3:4".to_owned(), f64::NAN);
        assert_eq!(explicit_rollback_value(&overrides, "vst3:4"), None);
    }

    #[test]
    fn gesture_origin_keeps_synthetic_and_explicit_wire_phases_distinct() {
        assert_eq!(
            gesture_origin(SandboxEditorEventKind::BeginEdit),
            Some(GestureOrigin::Explicit)
        );
        assert_eq!(
            gesture_origin(SandboxEditorEventKind::PerformEdit),
            Some(GestureOrigin::Explicit)
        );
        assert_eq!(
            gesture_origin(SandboxEditorEventKind::EndEdit),
            Some(GestureOrigin::Explicit)
        );
        assert_eq!(
            gesture_origin(SandboxEditorEventKind::SyntheticBeginEdit),
            Some(GestureOrigin::Synthetic)
        );
        assert_eq!(
            gesture_origin(SandboxEditorEventKind::SyntheticPerformEdit),
            Some(GestureOrigin::Synthetic)
        );
        assert_eq!(
            gesture_origin(SandboxEditorEventKind::SyntheticEndEdit),
            Some(GestureOrigin::Synthetic)
        );
        assert_eq!(gesture_origin(SandboxEditorEventKind::WindowClosed), None);
    }

    #[test]
    fn valueless_end_continues_batch_and_following_parameter_triplet_commits() {
        let end = event(SandboxEditorEventKind::EndEdit, 0.0);
        assert_eq!(
            gesture_end_action(Some((42, GestureOrigin::Explicit, false)), &end),
            GestureEndAction::ContinueNoop,
            "the production end-action used by supervise keeps the drained batch open"
        );

        let next_parameter_end = SandboxEditorEvent {
            kind: SandboxEditorEventKind::SyntheticEndEdit,
            parameter_id: 4,
            value: 0.7,
            gesture_id: 100,
        };
        assert_eq!(
            gesture_end_action(
                Some((100, GestureOrigin::Synthetic, true)),
                &next_parameter_end,
            ),
            GestureEndAction::CommitValue,
            "the following target's completed value takes the production commit path"
        );
        assert_eq!(
            gesture_end_action(None, &next_parameter_end),
            GestureEndAction::AbortBatch,
            "a missing gesture must stop processing the drained remainder"
        );
    }

    #[test]
    fn event_batch_ack_waits_for_synthetic_and_explicit_gestures_and_close() {
        assert!(!can_acknowledge_event_batch(false, false, false, 0, 1));
        assert!(!can_acknowledge_event_batch(false, false, false, 1, 0));
        assert!(!can_acknowledge_event_batch(false, false, true, 0, 0));
        assert!(!can_acknowledge_event_batch(true, false, false, 0, 0));
        assert!(!can_acknowledge_event_batch(false, true, false, 0, 0));
        assert!(can_acknowledge_event_batch(false, false, false, 0, 0));
    }

    #[test]
    fn overflow_and_orphan_perform_capture_vendor_state_without_force_close() {
        assert_eq!(
            unsafe_editor_event_action(0, Some(SandboxEditorEventKind::ExternalState), true),
            UnsafeEditorEventAction::CaptureExternalState,
            "vendor streaming does not force-close or roll back a simultaneous user gesture"
        );
        assert_eq!(
            unsafe_editor_event_action(1, None, false),
            UnsafeEditorEventAction::CaptureExternalState
        );
        assert_eq!(
            unsafe_editor_event_action(0, Some(SandboxEditorEventKind::PerformEdit), false,),
            UnsafeEditorEventAction::CaptureExternalState
        );
        assert_eq!(
            unsafe_editor_event_action(0, Some(SandboxEditorEventKind::PerformEdit), true),
            UnsafeEditorEventAction::CloseAndRollback,
            "a malformed active user gesture keeps the protected rollback path"
        );
    }

    #[test]
    fn synthetic_trailing_window_has_a_one_second_maximum_hold() {
        let started = Instant::now();
        assert_eq!(
            synthetic_gesture_deadline(started, started + Duration::from_millis(400)),
            started + Duration::from_millis(580)
        );
        assert_eq!(
            synthetic_gesture_deadline(started, started + Duration::from_millis(950)),
            started + MAX_SYNTHETIC_GESTURE_HOLD
        );
        assert_eq!(
            synthetic_gesture_deadline(started, started + Duration::from_secs(2)),
            started + MAX_SYNTHETIC_GESTURE_HOLD
        );
    }

    #[test]
    fn synthetic_queue_replaces_same_epoch_and_discards_superseded_epochs() {
        let start = Instant::now();
        let update = start + Duration::from_millis(100);
        let mut pending = HashMap::new();
        queue_synthetic_gesture(&mut pending, 3, (7_u8, 1_u8), start, 1, |left, right| {
            left.0 == right.0
        });
        queue_synthetic_gesture(&mut pending, 3, (7_u8, 2_u8), update, 2, |left, right| {
            left.0 == right.0
        });
        let held = pending.get(&3).expect("same target coalesces");
        assert_eq!(held.gesture, (7, 2));
        assert_eq!(held.started_at, start);
        assert_eq!(held.deadline, update + SYNTHETIC_GESTURE_WINDOW);
        assert_eq!(held.sequence, 2);

        queue_synthetic_gesture(
            &mut pending,
            3,
            (8_u8, 9_u8),
            update + Duration::from_millis(20),
            3,
            |left, right| left.0 == right.0,
        );
        let replacement = pending.get(&3).expect("new target epoch replaces old");
        assert_eq!(replacement.gesture, (8, 9));
        assert_eq!(replacement.started_at, update + Duration::from_millis(20));
        assert_eq!(replacement.sequence, 3);
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn synthetic_expiry_orders_by_sequence_and_capacity_evicts_oldest_only_for_new_target() {
        let now = Instant::now();
        let mut pending = HashMap::new();
        for (id, sequence, expired) in [(2, 9, true), (1, 3, true), (3, 5, false)] {
            pending.insert(
                id,
                PendingSyntheticGesture {
                    gesture: id,
                    started_at: now,
                    deadline: if expired {
                        now
                    } else {
                        now + Duration::from_secs(1)
                    },
                    sequence,
                },
            );
        }
        assert_eq!(
            expired_synthetic_parameters(&pending, now),
            vec![(1, 3), (2, 9)]
        );

        let mut bounded = HashMap::new();
        for id in 0..MAX_PENDING_SYNTHETIC_GESTURES as u32 {
            bounded.insert(
                id,
                PendingSyntheticGesture {
                    gesture: (),
                    started_at: now,
                    deadline: now + Duration::from_secs(1),
                    sequence: u64::from(id),
                },
            );
        }
        assert_eq!(synthetic_capacity_eviction_parameter(&bounded, 0), None);
        assert_eq!(synthetic_capacity_eviction_parameter(&bounded, 99), Some(0));
    }

    #[test]
    fn synthetic_begin_preserves_coalescing_but_settles_due_same_target_before_new_fence() {
        let now = Instant::now();
        let mut pending = HashMap::new();
        pending.insert(
            3,
            PendingSyntheticGesture {
                gesture: "prior value",
                started_at: now,
                deadline: now + SYNTHETIC_GESTURE_WINDOW,
                sequence: 1,
            },
        );
        let order = std::cell::RefCell::new(Vec::new());
        assert!(settle_pending_before_synthetic_begin(
            synthetic_parameter_is_due(&pending, 3, now),
            3,
            |_| { panic!("an unexpired trailing-window hold must remain coalescible") },
        ));
        order.borrow_mut().push("acquire unexpired new fence");
        assert_eq!(pending.len(), 1);

        pending.get_mut(&3).unwrap().deadline = now;
        assert!(settle_pending_before_synthetic_begin(
            synthetic_parameter_is_due(&pending, 3, now),
            3,
            |parameter_id| {
                assert_eq!(parameter_id, 3);
                order.borrow_mut().push("settle previous fence");
                pending.remove(&parameter_id);
                true
            },
        ));
        order.borrow_mut().push("acquire due replacement fence");
        assert_eq!(
            *order.borrow(),
            [
                "acquire unexpired new fence",
                "settle previous fence",
                "acquire due replacement fence"
            ]
        );
        assert!(pending.is_empty());

        pending.insert(
            3,
            PendingSyntheticGesture {
                gesture: "held completed value",
                started_at: now,
                deadline: now,
                sequence: 2,
            },
        );
        pending.insert(
            4,
            PendingSyntheticGesture {
                gesture: "other completed value",
                started_at: now,
                deadline: now,
                sequence: 3,
            },
        );
        let protected = HashSet::from([3]);
        assert_eq!(
            expired_synthetic_parameters_excluding(&pending, &protected, now),
            vec![(4, 3)],
            "an active same-parameter triplet must retain its old pending value until End"
        );
    }

    #[test]
    fn restore_failure_marks_capture_uncertain_and_is_not_reported_as_success() {
        let mut uncertain = false;
        assert!(!accept_parameter_restore(
            Err("backend rejected restore"),
            || {
                uncertain = true;
            }
        ));
        assert!(uncertain);

        let mut success_marked_uncertain = false;
        assert!(accept_parameter_restore(Ok::<(), &str>(()), || {
            success_marked_uncertain = true;
        }));
        assert!(!success_marked_uncertain);
    }

    #[test]
    fn stale_synthetic_fence_is_discarded_only_when_the_new_target_is_proven() {
        assert!(fence_is_proven_stale(Some(false)));
        assert!(!fence_is_proven_stale(Some(true)));
        assert!(!fence_is_proven_stale(None));
    }

    #[test]
    fn clean_window_close_flushes_then_rolls_back_then_acknowledges() {
        let order = std::cell::RefCell::new(Vec::new());
        assert!(settle_window_close(
            || {
                order.borrow_mut().push("flush completed synthetic");
                true
            },
            || {
                order.borrow_mut().push("rollback active gestures");
                true
            },
            || {
                order.borrow_mut().push("acknowledge close");
                true
            },
        ));
        assert_eq!(
            *order.borrow(),
            [
                "flush completed synthetic",
                "rollback active gestures",
                "acknowledge close"
            ]
        );
    }

    #[test]
    fn failed_close_settlement_never_acknowledges_boundary() {
        let mut acknowledged = false;
        assert!(!settle_window_close(
            || false,
            || true,
            || {
                acknowledged = true;
                true
            },
        ));
        assert!(!acknowledged);

        assert!(!settle_window_close(|| true, || false, || true));
    }

    #[test]
    fn changed_parameters_are_matched_by_id_without_reordering_assumptions() {
        let previous = state(PluginBackendKind::Vst3);
        let mut current = previous.clone();
        current.parameters.reverse();
        current.parameters[0].value = 9000.0;
        current.parameters.push(PluginEditorParameter {
            id: "vst3:4".into(),
            name: "Resonance".into(),
            unit: "".into(),
            minimum: 0.0,
            maximum: 1.0,
            default_value: 0.5,
            value: 0.5,
        });

        let changed = changed_parameters(Some(&previous), &current);
        let ids = changed
            .iter()
            .map(|parameter| parameter.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["vst3:3", "vst3:4"]);
    }

    #[test]
    fn blocked_instance_lifecycle_does_not_block_other_instances() {
        let editors = NativeEditors::default();
        let slow = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let fast = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let (slow_started_tx, slow_started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let slow_registry = editors.clone();
        let slow_worker = std::thread::spawn(move || {
            slow_registry.with_instance_operation(slow, || {
                slow_started_tx.send(()).unwrap();
                release_rx
                    .recv_timeout(Duration::from_secs(2))
                    .map_err(|_| "test operation release timed out".to_owned())?;
                Ok(())
            })
        });
        slow_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first instance operation should start");

        let (fast_done_tx, fast_done_rx) = std::sync::mpsc::channel();
        let fast_registry = editors.clone();
        std::thread::spawn(move || {
            let result = fast_registry.with_instance_operation(fast, || Ok(()));
            let _ = fast_done_tx.send(result.is_ok());
        });
        assert!(
            fast_done_rx
                .recv_timeout(Duration::from_millis(250))
                .unwrap()
        );

        let (same_started_tx, same_started_rx) = std::sync::mpsc::channel();
        let same_registry = editors.clone();
        std::thread::spawn(move || {
            let result = same_registry.with_instance_operation(slow, || {
                let _ = same_started_tx.send(());
                Ok(())
            });
            assert!(result.is_ok());
        });
        assert!(
            same_started_rx
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );

        release_tx.send(()).unwrap();
        slow_worker.join().unwrap().unwrap();
        same_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("same-instance operation should continue after release");
    }

    #[test]
    fn simultaneous_window_opens_build_once_per_instance_without_relocking_native() {
        let editors = NativeEditors::default();
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let other = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let created = AtomicBool::new(false);
        let (first_checked, entered) = std::sync::mpsc::channel();
        let (release, first_can_build) = std::sync::mpsc::channel();
        let (second_attempting, attempted) = std::sync::mpsc::channel();
        let (second_done, done) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let first = scope.spawn({
                let editors = &editors;
                let created = &created;
                move || {
                    editors.with_window_operation(instance, || {
                        // Native preparation must be able to take its lock inside the UI gate.
                        let native_lock = editors.instance_lock(instance).unwrap();
                        drop(
                            native_lock
                                .try_lock()
                                .expect("native lifecycle lock is free"),
                        );
                        assert!(!created.load(Ordering::Acquire));
                        first_checked.send(()).unwrap();
                        first_can_build
                            .recv_timeout(Duration::from_secs(5))
                            .unwrap();
                        created.store(true, Ordering::Release);
                        Ok(())
                    })
                }
            });
            entered.recv_timeout(Duration::from_secs(2)).unwrap();
            let second = scope.spawn(|| {
                second_attempting.send(()).unwrap();
                second_done
                    .send(editors.with_window_operation(instance, || {
                        // The existing window should be visible instead of creating another.
                        Ok(created.load(Ordering::Acquire))
                    }))
                    .unwrap();
            });
            attempted.recv_timeout(Duration::from_secs(2)).unwrap();
            editors.with_window_operation(other, || Ok(())).unwrap();
            let while_building = done.recv_timeout(Duration::from_millis(30));
            release.send(()).unwrap();
            first.join().unwrap().unwrap();
            second.join().unwrap();
            assert!(matches!(
                while_building,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            assert_eq!(done.recv_timeout(Duration::from_secs(2)).unwrap(), Ok(true));
        });
    }

    #[test]
    fn handoff_waits_for_admitted_editor_open_before_closing_sessions() {
        let editors = NativeEditors::default();
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let instance_lock = editors.instance_lock(instance).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let open_lock_worker = std::thread::spawn(move || {
            let _guard = instance_lock.lock().unwrap();
            entered_tx.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("open operation should be released");
        });
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("simulated admitted open should hold its instance lock");

        let handoff_editors = editors.clone();
        let (handoff_tx, handoff_rx) = std::sync::mpsc::channel();
        let handoff_worker = std::thread::spawn(move || {
            let _ = handoff_tx.send(handoff_editors.begin_handoff());
        });
        assert!(handoff_rx.recv_timeout(Duration::from_millis(30)).is_err());
        release_tx.send(()).unwrap();
        open_lock_worker.join().unwrap();
        handoff_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("handoff should continue after the admitted open settles")
            .unwrap();
        handoff_worker.join().unwrap();
        editors.end_handoff();
    }

    #[test]
    fn completed_supervisor_failure_is_propagated_to_close() {
        let worker = std::thread::spawn(|| Err("plugin editor could not be closed"));
        assert_eq!(
            join_worker(worker),
            Err("plugin editor could not be closed")
        );
    }

    #[test]
    fn completed_successful_supervisor_can_be_reaped_before_reopen() {
        let worker = std::thread::spawn(|| Ok(()));
        assert_eq!(join_worker(worker), Ok(()));
    }

    #[test]
    fn failed_close_is_reaped_without_poisoning_the_next_open() {
        let worker = std::thread::spawn(|| Err("plugin editor could not be closed"));
        let mut uncertain = false;
        let reopen = || -> Result<bool, &'static str> {
            reap_before_reopen(join_worker(worker), || uncertain = true);
            // The old failure cannot short-circuit the new vendor open.
            Ok(true)
        };
        assert_eq!(reopen(), Ok(true));
        assert!(uncertain, "an unproven old close still protects capture");
    }

    #[test]
    fn timed_out_capture_rearm_leaves_supervisor_free_and_next_flush_succeeds() {
        let (request, receiver) =
            std::sync::mpsc::sync_channel::<std::sync::mpsc::SyncSender<Result<bool, String>>>(1);
        let worker = std::thread::spawn(move || {
            for _ in 0..3 {
                receiver.recv().unwrap().send(Ok(true)).unwrap();
            }
        });
        let flush = || {
            flush_session_requests(
                vec![(
                    InstanceId::from_uuid(uuid::Uuid::new_v4()),
                    uuid::Uuid::new_v4(),
                    request.clone(),
                )],
                |_, _| panic!("live supervisor"),
            )
        };
        let result = flush_then_settle_capture(flush, || {
            // The supervisor still services requests while the caller awaits a receipt.
            flush()?;
            Err("audio re-arm timed out waiting for a clean receipt".into())
        });
        assert_eq!(
            result.unwrap_err(),
            "audio re-arm timed out waiting for a clean receipt"
        );
        flush_then_settle_capture(flush, || Ok(())).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn flush_preserves_distinct_playback_rearm_error() {
        let (request, receiver) =
            std::sync::mpsc::sync_channel::<std::sync::mpsc::SyncSender<Result<bool, String>>>(1);
        let worker = std::thread::spawn(move || {
            receiver
                .recv()
                .unwrap()
                .send(Err("audio discontinuity; stop playback to re-arm".into()))
                .unwrap();
        });
        let result = flush_session_requests(
            vec![(
                InstanceId::from_uuid(uuid::Uuid::new_v4()),
                uuid::Uuid::new_v4(),
                request,
            )],
            |_, _| panic!("live session"),
        );
        assert_eq!(
            result.unwrap_err(),
            "audio discontinuity; stop playback to re-arm"
        );
        worker.join().unwrap();
    }

    #[test]
    fn flush_reaps_finished_session_and_flushes_live_session_in_same_call() {
        let (finished_sender, finished_receiver) = std::sync::mpsc::sync_channel(1);
        drop(finished_receiver);
        let finished_worker = std::thread::spawn(|| Ok(()));
        let mut finished_worker = Some(finished_worker);
        let finished_instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let live_instance = InstanceId::from_uuid(uuid::Uuid::new_v4());

        let (live_sender, live_receiver) =
            std::sync::mpsc::sync_channel::<std::sync::mpsc::SyncSender<Result<bool, String>>>(1);
        let live_worker = std::thread::spawn(move || {
            let response = live_receiver.recv().expect("flush request");
            response.send(Ok(true)).expect("flush response receiver");
            Ok(())
        });
        let finished_session = uuid::Uuid::new_v4();
        let live_session = uuid::Uuid::new_v4();
        flush_session_requests(
            vec![
                (finished_instance, finished_session, finished_sender),
                (live_instance, live_session, live_sender),
            ],
            |instance, session_id| {
                assert_eq!(
                    (instance, session_id),
                    (finished_instance, finished_session)
                );
                join_worker(finished_worker.take().expect("finished worker")).map_err(str::to_owned)
            },
        )
        .expect("finished session reaps normally while live session flushes");
        assert_eq!(join_worker(live_worker), Ok(()));
    }

    #[test]
    fn flush_reaps_when_response_disconnects_after_request_was_accepted() {
        let (request_sender, request_receiver) =
            std::sync::mpsc::sync_channel::<std::sync::mpsc::SyncSender<Result<bool, String>>>(1);
        let worker = std::thread::spawn(move || {
            let response = request_receiver.recv().expect("accepted request");
            drop(response);
            Ok(())
        });
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let session_id = uuid::Uuid::new_v4();
        let mut worker = Some(worker);
        flush_session_requests(vec![(instance, session_id, request_sender)], |seen, id| {
            assert_eq!((seen, id), (instance, session_id));
            join_worker(worker.take().expect("disconnected response worker")).map_err(str::to_owned)
        })
        .expect("a normal exit racing its response is a settled session");
    }

    #[test]
    fn flush_propagates_failure_from_a_finished_disconnected_supervisor() {
        let (request_sender, request_receiver) =
            std::sync::mpsc::sync_channel::<std::sync::mpsc::SyncSender<Result<bool, String>>>(1);
        drop(request_receiver);
        let worker = std::thread::spawn(|| Err("plugin editor lifecycle failed"));
        let mut worker = Some(worker);
        let result = flush_session_requests(
            vec![(
                InstanceId::from_uuid(uuid::Uuid::new_v4()),
                uuid::Uuid::new_v4(),
                request_sender,
            )],
            |_, _| {
                join_worker(worker.take().expect("failed finished worker")).map_err(str::to_owned)
            },
        );
        assert_eq!(result.unwrap_err(), "plugin editor lifecycle failed");
    }

    #[test]
    fn flush_queue_full_remains_a_safe_busy_error() {
        let (request_sender, request_receiver) =
            std::sync::mpsc::sync_channel::<std::sync::mpsc::SyncSender<Result<bool, String>>>(1);
        let (occupied_sender, occupied_receiver) = std::sync::mpsc::sync_channel(1);
        request_sender.send(occupied_sender).unwrap();
        let result = flush_session_requests(
            vec![(
                InstanceId::from_uuid(uuid::Uuid::new_v4()),
                uuid::Uuid::new_v4(),
                request_sender,
            )],
            |_, _| Ok(()),
        );
        assert_eq!(
            result.unwrap_err(),
            "native plug-in gesture flush is already pending"
        );
        // Keep the receiving endpoint alive through the assertion. If it is
        // dropped on another thread first, std::sync::mpsc prefers Disconnected
        // to Full, making this test depend on thread scheduling.
        drop(request_receiver);
        drop(occupied_receiver);
    }
}

#[cfg(test)]
mod native_toggle_tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn ok(_: &str) -> bool {
        true
    }

    /// A model of the shared counter plus the bounded `take` the editor offers.
    struct Shared(Cell<u32>);
    impl Shared {
        fn take(&self, max: u32) -> u32 {
            let n = self.0.get().min(max);
            self.0.set(self.0.get() - n);
            n
        }
    }

    #[test]
    fn seventeen_presses_drain_8_8_1_0_with_distinct_stable_ids() {
        let shared = Shared(Cell::new(17));
        let mut queue = NativeToggleQueue::new("native:1:a".into());
        let delivered = RefCell::new(Vec::new());
        let mut per_tick = Vec::new();
        for _ in 0..4 {
            let before = delivered.borrow().len();
            queue.tick(|m| shared.take(m), &|id| {
                delivered.borrow_mut().push(id.to_owned());
                true
            });
            per_tick.push(delivered.borrow().len() - before);
        }
        assert_eq!(per_tick, vec![8, 8, 1, 0]);
        let ids = delivered.borrow();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 17);
        assert_eq!(ids[0], "native:1:a:1");
    }

    #[test]
    fn unacknowledged_press_is_retained_and_retried_with_the_same_id() {
        let shared = Shared(Cell::new(1));
        let mut queue = NativeToggleQueue::new("native:1:a".into());
        let seen = RefCell::new(Vec::<String>::new());
        let fail = Cell::new(true);
        let sink = |id: &str| {
            seen.borrow_mut().push(id.to_owned());
            !fail.get()
        };
        queue.tick(|m| shared.take(m), &sink);
        queue.tick(|m| shared.take(m), &sink);
        fail.set(false);
        queue.tick(|m| shared.take(m), &sink);
        queue.tick(|m| shared.take(m), &sink);
        let seen = seen.borrow();
        assert_eq!(seen.len(), 3);
        assert!(seen.iter().all(|id| *id == seen[0]));
    }

    #[test]
    fn a_full_queue_leaves_the_backlog_in_the_shared_counter_and_drops_nothing() {
        // 200 presses while the backend is unavailable: at most 64 are held, 136 stay in the counter.
        let shared = Shared(Cell::new(200));
        let mut queue = NativeToggleQueue::new("native:1:a".into());
        for _ in 0..40 {
            queue.tick(|m| shared.take(m), &|_| false);
        }
        assert_eq!(queue.pending.len() as u32, MAX_PENDING_NATIVE_TOGGLES);
        assert_eq!(shared.0.get(), 200 - MAX_PENDING_NATIVE_TOGGLES);
        // Backend recovers: every one of the 200 presses is delivered exactly once, in order.
        let delivered = RefCell::new(Vec::new());
        for _ in 0..60 {
            queue.tick(|m| shared.take(m), &|id| {
                delivered.borrow_mut().push(id.to_owned());
                true
            });
        }
        let ids = delivered.borrow();
        assert_eq!(ids.len(), 200);
        let expected: Vec<String> = (1..=200).map(|n| format!("native:1:a:{n}")).collect();
        assert_eq!(*ids, expected);
        assert_eq!(shared.0.get(), 0);
    }

    #[test]
    fn queues_are_per_editor_so_opening_another_editor_keeps_unacknowledged_presses() {
        let a_shared = Shared(Cell::new(3));
        let b_shared = Shared(Cell::new(0));
        let mut a = NativeToggleQueue::new("native:1:a".into());
        let mut b = NativeToggleQueue::new("native:1:b".into());
        a.tick(|m| a_shared.take(m), &|_| false); // editor A: 3 presses, backend down
        b.tick(|m| b_shared.take(m), &ok); // editor B starts supervising meanwhile
        assert_eq!(
            a.pending.len(),
            3,
            "B's start did not discard A's unacknowledged presses"
        );
        let delivered = RefCell::new(Vec::new());
        a.tick(|m| a_shared.take(m), &|id| {
            delivered.borrow_mut().push(id.to_owned());
            true
        });
        assert_eq!(delivered.borrow().len(), 3);
    }
}

#[cfg(test)]
mod save_flush_tests {
    use super::{SaveEditorFlush, save_flush_outcome};

    #[test]
    fn settled_flush_is_reported_without_checking_the_transport() {
        let outcome = save_flush_outcome(Ok(()), || panic!("成功時は再生状態を見ない"));
        assert_eq!(outcome, Ok(SaveEditorFlush::Settled));
    }

    #[test]
    fn unsettled_editor_input_during_playback_defers_only_plugin_state() {
        for error in [
            "finish the active native plug-in gesture first",
            "native plug-in gesture flush timed out",
        ] {
            let outcome = save_flush_outcome(Err(error.to_owned()), || true);
            assert_eq!(outcome, Ok(SaveEditorFlush::Deferred), "{error}");
        }
    }

    #[test]
    fn unsettled_editor_input_while_stopped_still_blocks_the_save() {
        let outcome = save_flush_outcome(
            Err("finish the active native plug-in gesture first".to_owned()),
            || false,
        );
        assert_eq!(
            outcome,
            Err("finish the active native plug-in gesture first".to_owned())
        );
    }
}
