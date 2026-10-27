//! ENGINE-CAPTURE-01: a late real CLAP callback must not make stale state authoritative.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const INSTANCE: u128 = 0xec01;
const OLD: f64 = -3.0;
const NEW: f64 = 6.0;
const WAIT: Duration = Duration::from_secs(10);

fn instance() -> InstanceId {
    InstanceId::from_uuid(uuid::Uuid::from_u128(INSTANCE))
}

/// Only the exact watchdog child arms these process-local barriers. RT checkpoints
/// use atomics and spin_loop only: no allocation, lock, logging, or OS wait.
pub(crate) mod hooks {
    use super::*;

    pub(super) static ARMED: AtomicBool = AtomicBool::new(false);
    pub(super) static READY: AtomicBool = AtomicBool::new(false);
    pub(super) static RELEASE_READY: AtomicBool = AtomicBool::new(false);
    pub(super) static POPPED: AtomicBool = AtomicBool::new(false);
    pub(super) static RELEASE_POP: AtomicBool = AtomicBool::new(false);
    pub(super) static DENIED: AtomicBool = AtomicBool::new(false);

    pub(crate) fn readiness_checkpoint() {
        if ARMED.load(Ordering::Acquire) {
            READY.store(true, Ordering::Release);
            while ARMED.load(Ordering::Acquire) && !RELEASE_READY.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
        }
    }

    pub(crate) fn popped(event: BlockEvent) {
        if ARMED.load(Ordering::Acquire)
            && matches!(event.event, RtEvent::SetPluginParam {
                instance: id,
                parameter: crate::event::RtPluginParameter::ClapParamId(0),
                value,
                write: AutomationWrite::Commit,
            } if id == instance() && value == NEW)
        {
            POPPED.store(true, Ordering::Release);
            while ARMED.load(Ordering::Acquire) && !RELEASE_POP.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
        }
    }

    pub(crate) fn callback_denied() {
        if ARMED.load(Ordering::Acquire) {
            DENIED.store(true, Ordering::Release);
        }
    }

    pub(super) struct Armed;
    impl Armed {
        pub(super) fn new(test: &str) -> Self {
            assert_eq!(
                std::env::var("FLOAT_INLINE_CLAP_GAP_CHILD").as_deref(),
                Ok(test)
            );
            for flag in [&READY, &RELEASE_READY, &POPPED, &RELEASE_POP, &DENIED] {
                flag.store(false, Ordering::Release);
            }
            assert!(!ARMED.swap(true, Ordering::AcqRel));
            Self
        }
    }
    impl Drop for Armed {
        fn drop(&mut self) {
            RELEASE_READY.store(true, Ordering::Release);
            RELEASE_POP.store(true, Ordering::Release);
            ARMED.store(false, Ordering::Release);
        }
    }
}

fn phase(value: &str) {
    eprintln!("ENGINE-CAPTURE-01 phase={value}");
    let path = std::env::var_os("FLOAT_INLINE_CLAP_GAP_PHASE").unwrap();
    std::fs::write(path, value).unwrap();
}

fn watchdog(test: &str) -> bool {
    if std::env::var("FLOAT_INLINE_CLAP_GAP_CHILD").as_deref() == Ok(test) {
        return false;
    }
    let root = tempfile::tempdir().unwrap();
    let phase_path = root.path().join("phase");
    std::fs::write(&phase_path, "child-startup").unwrap();
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(format!(
            "{}float_self_clap{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ))
        .canonicalize()
        .expect("requires the retained selfCLAP binary in this worktree's target/debug");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .env("FLOAT_INLINE_CLAP_GAP_CHILD", test)
        .env("FLOAT_INLINE_CLAP_GAP_PHASE", &phase_path)
        .env("FLOAT_SELF_CLAP_PATH", binary)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(
                status.success(),
                "{test}: child failed at phase {}",
                std::fs::read_to_string(&phase_path).unwrap()
            );
            return true;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!(
                "{test}: watchdog killed and reaped child at phase {}",
                std::fs::read_to_string(&phase_path).unwrap()
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for(label: &str, predicate: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !predicate() {
        assert!(
            Instant::now() < deadline,
            "ENGINE-CAPTURE-01 timed out: {label}"
        );
        std::thread::yield_now();
    }
}

// Seed, raced callback, and follow-up callback all use one processing thread,
// including start_processing and destruction of the detached RtProcessor.
struct Callbacks {
    requests: mpsc::Sender<Option<mpsc::SyncSender<()>>>,
    join: Option<thread::JoinHandle<()>>,
}
impl Callbacks {
    fn new(mut rt: RtProcessor) -> Self {
        let (requests, receiver) = mpsc::channel::<Option<mpsc::SyncSender<()>>>();
        let join = thread::spawn(move || {
            while let Ok(Some(done)) = receiver.recv() {
                rt.process(&mut [0.0; 128]);
                let _ = done.send(());
            }
        });
        Self {
            requests,
            join: Some(join),
        }
    }
    fn step(&self) -> mpsc::Receiver<()> {
        let (done, result) = mpsc::sync_channel(1);
        self.requests.send(Some(done)).unwrap();
        result
    }
}
impl Drop for Callbacks {
    fn drop(&mut self) {
        hooks::RELEASE_READY.store(true, Ordering::Release);
        hooks::RELEASE_POP.store(true, Ordering::Release);
        hooks::ARMED.store(false, Ordering::Release);
        let _ = self.requests.send(None);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn fixture(path: &Path) -> EngineService {
    // Same retained self-EQ and display-domain seed as plugin_state_transaction_tests.
    let mut effect = float_core::EffectInstance::new(
        instance(),
        float_core::PluginId {
            backend: PluginBackendKind::Clap,
            id: "dev.floatdaw.self-eq".into(),
        },
        "Late callback EQ",
        0,
    );
    effect.set_param("low_gain_db".into(), OLD);
    let project = Project::new(
        float_core::ProjectMeta::new(
            float_persist::SCHEMA_VERSION,
            float_core::ProjectId::from_uuid(uuid::Uuid::new_v4()),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(INSTANCE + 1)),
            float_core::TrackKind::Audio,
            "CLAP only",
            vec![],
            vec![effect],
            vec![],
            float_core::TrackMixState::default(),
        )],
        float_core::MixerState::default(),
        vec![],
    )
    .unwrap();
    let engine = EngineService::new_with_project_dir(
        CommandBus::new(project),
        PlaybackMedia::new(),
        64,
        path,
    )
    .unwrap();
    assert!(
        engine
            .runtime
            .sandbox_capture_targets(engine.project())
            .is_empty()
    );
    assert!(
        engine
            .runtime
            .capture_external_plugin_states(engine.project())
            .states
            .iter()
            .any(|(id, _)| *id == instance()),
        "real retained selfCLAP required; degraded fixture is not a pass"
    );
    engine
}

fn effect(project: &Project) -> &float_core::EffectInstance {
    project.tracks()[0]
        .chain()
        .iter()
        .find(|effect| effect.id() == instance())
        .unwrap()
}

fn durable(path: &Path, autosave: bool) -> Result<(float_persist::LoadedProject, Vec<u8>), String> {
    let loaded = if autosave {
        float_persist::latest_valid_autosave(path)
            .ok_or_else(|| "no durable autosave generation".to_owned())?
            .loaded
    } else {
        float_persist::load_project(path)
            .into_loaded()
            .ok_or_else(|| "no durable project snapshot".to_owned())?
    };
    let state = effect(loaded.project())
        .state_ref()
        .ok_or_else(|| "missing durable vendor state reference".to_owned())?;
    let bytes = float_persist::load_plugin_state(path, state)
        .map_err(|error| format!("load vendor bytes: {error:?}"))?;
    Ok((loaded, bytes))
}

fn low_gain(bytes: &[u8]) -> f64 {
    serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["low_gain_db"]
        .as_f64()
        .unwrap()
}

// Queue actual Service requests without waiting on the caller thread. Normalize
// only the response flags; capture and persistence remain production operations.
fn queue_save(
    service: &EngineServiceThread,
    path: &Path,
    autosave: bool,
    sequence: u64,
) -> Box<dyn FnOnce() -> Result<(bool, bool), String>> {
    if autosave {
        let (response, result) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Autosave {
                project_dir: path.to_owned(),
                base_manifest_hash: float_persist::current_manifest_fingerprint(path).unwrap(),
                app_version: "inline-clap-gap".into(),
                sequence,
                max_generations: 2,
                response,
            })
            .unwrap();
        Box::new(move || {
            let saved = result
                .recv_timeout(WAIT)
                .map_err(|e| format!("autosave reply: {e}"))?
                .map_err(|e| format!("autosave: {e:?}"))?;
            Ok((
                saved.plugin_state_capture_incomplete,
                saved.plugin_state_capture_deferred,
            ))
        })
    } else {
        let (response, result) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Save {
                project_dir: path.to_owned(),
                app_version: "inline-clap-gap".into(),
                context: None,
                expected_revision: None,
                response,
            })
            .unwrap();
        Box::new(move || {
            let saved = result
                .recv_timeout(WAIT)
                .map_err(|e| format!("save reply: {e}"))?
                .map_err(|e| format!("save: {e:?}"))?;
            Ok((
                saved.plugin_state_capture_incomplete,
                saved.plugin_state_capture_deferred,
            ))
        })
    }
}

fn assert_history(before: &EngineSnapshot, after: &EngineSnapshot) {
    assert!(after.revision().get() >= before.revision().get());
    assert_eq!(before.history_cursor, after.history_cursor);
    assert_eq!(before.can_undo(), after.can_undo());
    assert_eq!(before.can_redo(), after.can_redo());
    assert_eq!(
        before
            .history
            .iter()
            .map(|entry| (entry.id(), entry.forward_commands()))
            .collect::<Vec<_>>(),
        after
            .history
            .iter()
            .map(|entry| (entry.id(), entry.forward_commands()))
            .collect::<Vec<_>>(),
    );
}

fn assert_reloaded_vendor(project: &Project, path: &Path, expected: f64) {
    let graph = GraphCompiler::with_project_dir(path)
        .compile(project, &PlaybackMedia::new(), 100)
        .unwrap();
    let states = graph.capture_external_plugin_states();
    assert!(states.failed_instances.is_empty());
    let bytes = &states
        .states
        .iter()
        .find(|(id, _)| *id == instance())
        .unwrap()
        .1;
    assert_eq!(
        low_gain(bytes),
        expected,
        "durable reload must restore actual self-EQ vendor value"
    );
}

fn regression(test: &str, autosave: bool) {
    if watchdog(test) {
        return;
    }
    phase("construct-real-clap-only-engine");
    let dir = tempfile::tempdir().unwrap();
    let (service, rt) = EngineServiceThread::spawn(fixture(dir.path())).unwrap();
    let callbacks = Callbacks::new(rt);
    callbacks.step().recv_timeout(WAIT).unwrap();
    let seeded = service
        .save_project(dir.path(), "inline-clap-seed")
        .unwrap();
    assert!(!seeded.plugin_state_capture_incomplete);
    let (seed, seed_bytes) = durable(dir.path(), false).unwrap();
    assert_eq!(
        low_gain(&seed_bytes),
        OLD,
        "preseed must contain real vendor -3 dB, not a fabricated reference"
    );
    assert_reloaded_vendor(seed.project(), dir.path(), OLD);
    let seed_history = float_persist::read_history_log(dir.path());
    assert!(!seed_history.truncated);
    service
        .apply_batch(
            Batch::new(
                "Committed EQ +6 dB",
                vec![Command::SetEffectParam(float_core::SetEffectParam {
                    instance: instance(),
                    param_id: "low_gain_db".into(),
                    value: NEW,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(20),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap();
    let before = service.snapshot().unwrap();
    assert_eq!(before.history().len(), 1);
    assert_eq!(
        effect(before.project()).params().get("low_gain_db"),
        Some(&NEW)
    );
    phase("committed-edit-armed-before-save");
    let armed = hooks::Armed::new(test);
    let reply = queue_save(&service, dir.path(), autosave, 1);
    wait_for("service readiness checkpoint", || {
        hooks::READY.load(Ordering::Acquire)
    });
    phase("service-readiness-blocked-start-one-callback");
    let callback_done = callbacks.step();
    wait_for(
        "target committed pop OR actual callback admission denial",
        || hooks::POPPED.load(Ordering::Acquire) || hooks::DENIED.load(Ordering::Acquire),
    );
    let popped = hooks::POPPED.load(Ordering::Acquire);
    let denied = hooks::DENIED.load(Ordering::Acquire);
    phase(if popped {
        "target-pop-blocked-before-apply"
    } else {
        "actual-callback-admission-denied"
    });
    hooks::RELEASE_READY.store(true, Ordering::Release);
    let first_reply = reply();
    phase(if first_reply.is_ok() {
        "save-success-reply-received"
    } else {
        "save-reply-error-or-timeout"
    });
    // Read project/autosave and content-addressed bytes before releasing pop.
    // Defer all result/contract assertions until callback release and join.
    let first_durable = durable(dir.path(), autosave);
    phase(if first_durable.is_err() {
        "durable-snapshot-or-state-read-failed"
    } else if popped {
        "durable-bytes-read-while-target-pop-blocked"
    } else {
        "durable-bytes-read-after-admission-denial"
    });
    drop(armed);
    let callback_finished = callback_done.recv_timeout(WAIT);
    let after_first = service.snapshot().unwrap();
    phase("capture-returned-real-follow-up-callback");
    callbacks.step().recv_timeout(WAIT).unwrap();
    let second_reply = queue_save(&service, dir.path(), autosave, 2)();
    let second_durable = durable(dir.path(), autosave);
    let after_second = service.snapshot().unwrap();
    drop(callbacks); // Releases and joins on panic too; no blocked RT at assertions.
    service.shutdown().unwrap();
    phase("callback-joined-service-shutdown-assert-contract");
    callback_finished.unwrap();
    assert_ne!(
        popped, denied,
        "must observe exactly one actual callback branch"
    );
    let (incomplete, deferred) = first_reply.unwrap();
    let (first, first_bytes) = first_durable.unwrap();
    assert!(!deferred);
    let retained = low_gain(&first_bytes) == OLD
        && first_bytes == seed_bytes
        && effect(first.project()).state_ref() == effect(seed.project()).state_ref()
        && effect(first.project()).params().get("low_gain_db") == Some(&NEW)
        && incomplete;
    if denied {
        assert!(
            retained,
            "ENGINE-CAPTURE-01: denied callback must retain old vendor blob + committed +6 dB override and report incomplete"
        );
    } else {
        assert!(
            low_gain(&first_bytes) == NEW || retained,
            "ENGINE-CAPTURE-01: callback popped committed +6 dB before apply; Save made stale vendor state authoritative: vendor={} override={:?} incomplete={incomplete}",
            low_gain(&first_bytes),
            effect(first.project()).params().get("low_gain_db")
        );
    }
    assert_eq!(first.revision(), after_first.revision());
    if denied {
        assert_eq!(after_first.revision(), before.revision());
    }
    assert_history(&before, &after_first);
    assert_history(&before, &after_second);
    if autosave {
        assert_eq!(
            before.project(),
            after_first.project(),
            "Autosave must preserve live project and overrides"
        );
        assert_eq!(before.project(), after_second.project());
    }
    assert_reloaded_vendor(first.project(), dir.path(), NEW);
    let (incomplete, deferred) = second_reply.unwrap();
    let (second, second_bytes) = second_durable.unwrap();
    assert!(
        !incomplete && !deferred,
        "Save after actual callback must complete capture"
    );
    assert_eq!(second.revision(), after_second.revision());
    assert_eq!(low_gain(&second_bytes), NEW);
    assert!(effect(second.project()).params().is_empty());
    assert_reloaded_vendor(second.project(), dir.path(), NEW);
    let history = float_persist::read_history_log(dir.path());
    assert!(!history.truncated, "durable history CRC must remain valid");
    assert_eq!(
        history.records.len(),
        seed_history.records.len() + 1 + usize::from(!autosave),
        "saves must not add user history entries"
    );
    assert_eq!(
        history.records[seed_history.records.len()].label,
        "Committed EQ +6 dB"
    );
    assert_eq!(
        history.records[seed_history.records.len()].entry_id,
        before.history()[0].id().get()
    );
    assert_eq!(
        history.records[seed_history.records.len()].revision,
        before.revision().get()
    );
    if !autosave {
        let maintenance = history.records.last().unwrap();
        assert_eq!(maintenance.label, "Capture live plug-in state");
        assert_eq!(maintenance.revision, after_second.revision().get());
    }
    phase("durable-contract-and-history-verified");
}

#[test]
#[ignore = "requires retained same-worktree target/debug selfCLAP binary"]
fn inline_clap_manual_save_late_callback_pop_gap() {
    regression(
        "service::inline_clap_capture_gap_tests::inline_clap_manual_save_late_callback_pop_gap",
        false,
    );
}

#[test]
#[ignore = "requires retained same-worktree target/debug selfCLAP binary"]
fn inline_clap_autosave_late_callback_pop_gap() {
    regression(
        "service::inline_clap_capture_gap_tests::inline_clap_autosave_late_callback_pop_gap",
        true,
    );
}
