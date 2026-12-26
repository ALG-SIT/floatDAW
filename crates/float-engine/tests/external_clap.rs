//! Real isolated CLAP workers. Build float-vst3-scanner and float-plugin-host first.
use float_core::{BeatTick, EffectInstance, MidiClipContent, Note, PluginBackendKind, PluginId};
use float_plugin_sandbox::PluginHealth;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
#[path = "../../float-clap-host-adapter/tests/fixtures/build_fixture.rs"]
mod build_fixture;
use float_core::{
    Actor, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, Db, InsertEffect, InstanceId, MediaAsset,
    MediaId, MediaStorageMode, MixerState, Pan, Project, ProjectId, ProjectMeta, SampleTime,
    SetEffectEnabled, StretchMode, TimeSignature, Timestamp, Track, TrackId, TrackKind,
    TrackMixState,
};
use float_engine::{
    EngineService, EngineServiceError, ExternalClapCatalog, PlaybackMedia, RtProcessor,
};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
const SAMPLE_RATE: u32 = 48_000;
const MEDIA: u128 = 0x4113_0001;
const DRY: u128 = 0x4113_0002;
const WET: u128 = 0x4113_0003;
const FIXTURE_INSTANCE: u128 = 0x4113_0004;
fn uid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn context(n: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(n),
        CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
    )
}
fn clip(id: u128, len: i64) -> Clip {
    Clip::new(
        ClipId::from_uuid(uid(id)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                MediaId::from_uuid(uid(MEDIA)),
                SampleTime::ZERO,
                len,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn panned_track(id: u128, name: &str, pan: f64, len: i64) -> Track {
    Track::from_parts(
        TrackId::from_uuid(uid(id)),
        TrackKind::Audio,
        name,
        vec![clip(id + 0x100, len)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(pan).unwrap(),
            ..TrackMixState::default()
        },
    )
}

fn audio(source: Vec<f32>) -> (Project, PlaybackMedia) {
    let len = source.len() as i64;
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uid(0x4113_00ff)),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let media_id = MediaId::from_uuid(uid(MEDIA));
    let project = Project::new(
        meta,
        vec![
            Track::new(
                TrackId::from_uuid(uid(0x4113_0005)),
                TrackKind::Master,
                "Master",
            ),
            panned_track(DRY, "dry", -1.0, len),
            panned_track(WET, "wet", 1.0, len),
        ],
        MixerState::new(Some(TrackId::from_uuid(uid(0x4113_0005)))),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/t04.wav",
            "t04-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Arc<[f32]> = Arc::from(source);
    let media =
        PlaybackMedia::from([(media_id, MediaBuffer::new(source, 1, SAMPLE_RATE).unwrap())]);
    (project, media)
}
fn midi_project(project: Project) -> Project {
    midi_project_with_length(project, float_core::TICKS_PER_QUARTER / 24)
}
fn midi_project_with_length(project: Project, length: i64) -> Project {
    midi_chord(project, length, 1, 1, false)
}
fn midi_chord(project: Project, length: i64, keys: u8, channels: u8, pedal: bool) -> Project {
    let ticks = BeatTick::new(length).unwrap();
    let midi = Track::from_parts(
        TrackId::from_uuid(uid(WET)),
        TrackKind::Midi,
        "Synth",
        vec![
            Clip::new(
                ClipId::from_uuid(uid(0xce02)),
                ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                ClipExtent::Musical {
                    len: BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap(),
                },
                ClipContent::Midi(MidiClipContent {
                    notes: (0..channels)
                        .flat_map(|channel| {
                            (0..keys).map(move |key| Note {
                                channel,
                                start: BeatTick::ZERO,
                                len: ticks,
                                key: if keys == 1 { 60 } else { key },
                                velocity: 110,
                            })
                        })
                        .collect(),
                    events: (0..channels)
                        .filter(|_| pedal)
                        .map(|channel| float_core::MidiEvent {
                            channel,
                            at: BeatTick::ZERO,
                            kind: float_core::MidiEventKind::ControlChange {
                                controller: 64,
                                value: 127,
                            },
                        })
                        .collect(),
                    local_start: BeatTick::ZERO,
                    local_len: BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap(),
                }),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap(),
        ],
        vec![],
        vec![],
        TrackMixState::default(),
    );
    Project::new(
        project.meta().clone(),
        vec![project.tracks()[0].clone(), midi],
        project.mixer().clone(),
        vec![],
    )
    .unwrap()
}

struct Rig {
    dir: tempfile::TempDir,
    catalog: ExternalClapCatalog,
}
impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        build_fixture::build(dir.path(), true);
        let catalog = ExternalClapCatalog {
            directories: vec![dir.path().to_owned()],
            cache_directory: dir.path().join("cache"),
        };
        let rig = Self { dir, catalog };
        rig.scan();
        rig
    }
    fn scan(&self) {
        let scanner = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!(
                "float-vst3-scanner{}",
                std::env::consts::EXE_SUFFIX
            ));
        assert!(
            scanner.is_file(),
            "build float-plugin --bin float-vst3-scanner"
        );
        let scan = float_plugin::ClapBackend.scan_directories(
            &self.catalog.directories,
            &scanner,
            &self.catalog.cache_directory,
            Duration::from_secs(30),
        );
        assert!(
            scan.plugins.iter().any(|p| p.plugin_id.id == "test.synth"
                && p.capability == float_plugin::PluginCapability::Instrument),
            "{:?}",
            scan.failures
        );
    }
    fn pids(&self, id: &str) -> Vec<u32> {
        std::fs::read_to_string(self.dir.path().join(format!("{id}.pid")))
            .unwrap_or_default()
            .lines()
            .map(|x| x.parse().unwrap())
            .collect()
    }
    fn service(&self, (project, media): (Project, PlaybackMedia), frames: usize) -> EngineService {
        let mut s = EngineService::new_music_making_with_external_clap(
            CommandBus::new(project),
            media,
            64,
            self.dir.path(),
            vec![],
            self.catalog.clone(),
        )
        .unwrap();
        s.set_plugin_block_frames(frames).unwrap();
        s
    }
}
fn iid(id: u128) -> InstanceId {
    InstanceId::from_uuid(uid(id))
}
fn insert(track: u128, id: u128, plugin: &str, at: usize) -> Command {
    Command::InsertEffect(InsertEffect {
        track: TrackId::from_uuid(uid(track)),
        instance: iid(id),
        plugin_id: plugin.into(),
        at,
    })
}
fn wet(plugin: &str) -> Command {
    insert(WET, FIXTURE_INSTANCE, plugin, 0)
}
fn toggle(enabled: bool) -> Command {
    Command::SetEffectEnabled(SetEffectEnabled {
        instance: iid(FIXTURE_INSTANCE),
        enabled,
    })
}
fn apply(s: &mut EngineService, commands: Vec<Command>) {
    s.apply_batch(Batch::new("edit", commands), context(1))
        .unwrap();
}
fn process(rt: &mut RtProcessor, n: usize) -> Vec<f32> {
    let mut out = vec![0.; n * 2];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut out));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert!(out.iter().all(|x| x.is_finite()));
    std::thread::sleep(Duration::from_millis(12));
    out
}
fn start(s: &mut EngineService) -> RtProcessor {
    s.transport().play();
    s.take_rt_processor().unwrap()
}
fn plan(s: &EngineService, id: u128) -> u32 {
    s.plugin_bus_layout_snapshot().descriptors()[&iid(id)].latency_samples
}
fn health(s: &EngineService, id: u128) -> PluginHealth {
    s.snapshot()
        .plugin_health()
        .iter()
        .find(|h| h.instance_id == iid(id))
        .unwrap()
        .health
}
fn signal() -> Vec<f32> {
    (0..32768).map(|i| (i % 59) as f32 / 128. - 0.25).collect()
}
fn rms(v: &[f32]) -> f32 {
    (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
}
fn peak(v: &[f32]) -> f32 {
    v.iter().map(|x| x.abs()).fold(0., f32::max)
}
#[test]
fn gain_bypass_and_reconnect() {
    let rig = Rig::new();
    let mut s = rig.service(audio(signal()), 128);
    apply(&mut s, vec![wet("clap:test.gain"), toggle(false)]);
    let mut rt = start(&mut s);
    for n in [128, 64] {
        if n == 64 {
            assert!(s.set_plugin_block_frames(n).unwrap());
        }
        for on in [false, true, false] {
            if on {
                apply(&mut s, vec![toggle(on)]);
            }
            assert_eq!(plan(&s, FIXTURE_INSTANCE), n as u32);
            // As in music_vst3_bypass, measure steady PCM after the publication de-click.
            for _ in 0..(2048 / n) {
                process(&mut rt, n);
            }
            let position = s.transport().position() as usize;
            let out = process(&mut rt, n);
            let dry = out.iter().step_by(2).copied().collect::<Vec<_>>();
            let wet = out.iter().skip(1).step_by(2).copied().collect::<Vec<_>>();
            let diff = wet.iter().zip(&dry).map(|(a, b)| a - b).collect::<Vec<_>>();
            assert_eq!(&dry[..], &signal()[position - n..position]);
            let gain = if on { 10f32.powf(-6. / 20.) } else { 1. };
            eprintln!(
                "gain n={n} on={on} peak={} rms={} diff={} ",
                peak(&wet),
                rms(&wet),
                rms(&diff)
            );
            assert!(peak(&dry) > 0.1 && rms(&wet) > 0.01);
            assert!(
                wet.iter()
                    .zip(&dry)
                    .all(|(a, b)| (a - b * gain).abs() < 1e-6)
            );
            if on {
                assert!(rms(&diff) > 0.01);
                apply(&mut s, vec![toggle(false)]);
            } else {
                assert_eq!(dry, wet);
            }
        }
        process(&mut rt, 31);
    }
    assert_eq!(rig.pids("test.gain").len(), 1);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
}

fn existing(id: &str) -> (Project, PlaybackMedia) {
    existing_with_lanes(id, vec![])
}
fn existing_with_lanes(
    id: &str,
    lanes: Vec<float_core::AutomationLane>,
) -> (Project, PlaybackMedia) {
    let (p, m) = audio(signal());
    let old = &p.tracks()[2];
    let wet = Track::from_parts(
        old.id(),
        TrackKind::Audio,
        "old",
        old.clips().to_vec(),
        vec![EffectInstance::new(
            iid(FIXTURE_INSTANCE),
            PluginId {
                backend: PluginBackendKind::Clap,
                id: id.into(),
            },
            "old",
            0,
        )],
        lanes,
        TrackMixState {
            pan: Pan::new(1.).unwrap(),
            ..Default::default()
        },
    );
    (
        Project::new(
            p.meta().clone(),
            vec![p.tracks()[0].clone(), p.tracks()[1].clone(), wet],
            p.mixer().clone(),
            vec![
                p.media_asset(MediaId::from_uuid(uid(MEDIA)))
                    .unwrap()
                    .clone(),
            ],
        )
        .unwrap(),
        m,
    )
}
fn automated(param: &str, value: f64) -> (Project, PlaybackMedia) {
    use float_core::{
        AutomationLane, AutomationLaneId, AutomationPoint, AutomationTarget, AutomationTimebase,
        CurveShape,
    };
    let lane = AutomationLane::new(
        AutomationLaneId::from_uuid(uid(0x4113_00aa)),
        AutomationTarget::Plugin {
            instance_id: iid(FIXTURE_INSTANCE),
            stable_slot_id: "old".into(),
            plugin_id: PluginId {
                backend: PluginBackendKind::Clap,
                id: "test.gain".into(),
            },
            param_id: param.into(),
        },
        AutomationTimebase::AbsoluteSample,
    );
    let mut json = serde_json::to_value(lane).unwrap();
    json["points"] =
        serde_json::json!([(0, -12.), (2080, -12.), (2112, value), (4096, value)].map(
            |(at, value)| AutomationPoint {
                at: ClipPlacement::Absolute {
                    start: SampleTime::new(at).unwrap()
                },
                value,
                curve: CurveShape::Linear,
            }
        ));
    existing_with_lanes("test.gain", vec![serde_json::from_value(json).unwrap()])
}

fn point(param: &str, value: f64) -> Command {
    Command::AddAutomationPoint(float_core::AddAutomationPoint {
        target: format!("{}:{param}", uid(FIXTURE_INSTANCE)),
        at: ClipPlacement::Absolute {
            start: SampleTime::new(0).unwrap(),
        },
        value,
        curve: None,
    })
}
fn set(key: &str, value: f64) -> Command {
    Command::SetEffectParam(float_core::SetEffectParam {
        instance: iid(FIXTURE_INSTANCE),
        param_id: key.into(),
        value,
    })
}
fn read(s: &EngineService) -> f64 {
    s.external_clap_value(iid(FIXTURE_INSTANCE), 7).unwrap()
}
#[test]
fn external_plain_batch() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    for (k, v) in [
        ("8", 1.),
        ("10", 1.),
        ("07", 1.),
        ("+7", 1.),
        ("au:7", 1.),
        ("7", 25.),
        ("7", -25.),
        ("7", f64::NAN),
        ("7", f64::INFINITY),
    ] {
        reject(&mut s, vec![set("7", 12.), set(k, v)]);
        assert_eq!(read(&s), -6.);
    }
    apply(&mut s, vec![set("7", -24.)]);
    assert_eq!(read(&s), -6.); // no flush implementation: pending until process
    let mut rt = start(&mut s);
    for v in [-24., 24., -3., 6.] {
        if v != -24. {
            apply(&mut s, vec![set("7", v)]);
        }
        process(&mut rt, 128);
        assert_eq!(read(&s), v);
    }
}

// Build only in the test temp directory. Reuse the workspace lock resolution
// and cached self-CLAP dependencies, without loading vendor code in the engine.
fn flush_rig() -> Rig {
    let rig = Rig::new();
    let bytes = {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("flush.rs"),
            include_str!("../../float-clap-host-adapter/tests/fixtures/flush.rs"),
        )
        .unwrap();
        std::fs::write(root.join("Cargo.lock"), include_str!("../../../Cargo.lock")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            r#"[workspace]
[package]
name="flush_fixture"
version="0.0.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="flush.rs"
[dependencies]
clack-plugin="=0.1.0"
clack-extensions={version="=0.1.0",features=["clack-plugin","audio-ports","params","state"]}
"#,
        )
        .unwrap();
        let status = std::process::Command::new(env!("CARGO"))
            .current_dir(root)
            .env("CARGO_TARGET_DIR", root.join("target"))
            .env("FLUSH_SIGNALS", rig.dir.path())
            .args(["build", "--offline"])
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::read(root.join("target/debug").join(format!(
            "{}flush_fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )))
        .unwrap()
    };
    std::fs::write(rig.dir.path().join("flush.clap"), bytes).unwrap();
    rig.scan();
    rig
}
fn flush_once(id: &str, v: f64, expected: f64) {
    let rig = flush_rig();
    let mut s = rig.service(existing("test.flush"), 128);
    let value = |s: &EngineService, key| s.external_clap_value(iid(FIXTURE_INSTANCE), key);
    assert_eq!(value(&s, 8), Some(0.));
    apply(&mut s, vec![set(id, v)]);
    eprintln!(
        "flush {id} {v} {:?} {:?}",
        value(&s, id.parse().unwrap()),
        s.snapshot().plugin_health()
    );
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
    assert_eq!(value(&s, id.parse().unwrap()), Some(expected));
    assert_eq!(value(&s, 8), Some(1.));
    let mut rt = start(&mut s);
    for _ in 0..3 {
        process(&mut rt, 128);
    }
    assert_eq!(value(&s, id.parse().unwrap()), Some(expected));
    assert_eq!(value(&s, 8), Some(1.));
}
#[test]
fn external_stopped_stepped_param_rounds_without_crash() {
    flush_once("9", 1.5, 2.);
}
#[test]
fn external_stopped_float_param_is_not_replayed() {
    flush_once("7", 0.1, f64::from(0.1f32));
}
#[test]
fn external_history_snapshot_precedes_saved_flush_override() {
    let rig = flush_rig();
    let project = {
        let mut s = rig.service(existing("test.flush"), 128);
        apply(&mut s, vec![set("7", 3.)]);
        s.project().clone()
    };
    // ID 9 is read by the snapshot, not by the ID 7 flush readback.
    std::fs::write(rig.dir.path().join("trace-order"), []).unwrap();
    let s = rig.service((project, audio(signal()).1), 128);
    assert_eq!(read(&s), 3.);
    assert_eq!(s.external_clap_value(iid(FIXTURE_INSTANCE), 8), Some(1.));
    assert!(rig.dir.path().join("before-override").exists());
}

#[test]
fn external_stopped_flush_applies_exactly_once() {
    flush_once("7", 0.5, 0.5);
}
#[test]
fn external_saved_unknown_param_preserves_slot_and_known_value() {
    let rig = Rig::new();
    let (project, media) = existing("test.gain");
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new("seed", vec![set("1234", 0.4), set("7", -12.)]),
        context(1),
    )
    .unwrap();
    let mut s = rig.service((bus.project().clone(), media), 128);
    let mut rt = start(&mut s);
    process(&mut rt, 128);
    assert_eq!(read(&s), -12.);
    reject(&mut s, vec![set("7", -3.), set("1234", 0.7)]);
    process(&mut rt, 128);
    assert_eq!(read(&s), -12.);
    assert_eq!(s.project().tracks()[2].chain()[0].params()["1234"], 0.4);
    let preview = s.render_current(0, 4097).unwrap();
    assert!(
        preview
            .warnings
            .iter()
            .all(|w| w.code != "plugin_parameter_invalid")
    );
    let wav = offline::export(&rig, &mut s).unwrap();
    for samples in [&preview.samples[..], &wav[..]] {
        assert!(peak(samples) > 0.);
        let gain = 10f32.powf(-12. / 20.);
        assert!(
            samples
                .chunks_exact(2)
                .all(|x| (x[1] - x[0] * gain).abs() < 1e-6)
        );
    }
}
#[test]
fn external_saved_out_of_range_param_warns_and_bypasses_slot() {
    invalid_slot(vec![set("7", 25.)]);
}
#[test]
fn external_saved_pending_overflow_warns_and_bypasses_slot() {
    invalid_slot((10..267).map(|i| set(&i.to_string(), 1.)).collect());
}
fn invalid_slot(mut commands: Vec<Command>) {
    let rig = Rig::new();
    if commands.len() > 256 {
        std::fs::write(rig.dir.path().join("many"), []).unwrap();
    }
    let (p, m) = existing("test.gain");
    let mut bus = CommandBus::new(p);
    let state = float_persist::store_plugin_state(rig.dir.path(), &(-9f64).to_le_bytes()).unwrap();
    commands.insert(
        0,
        Command::LoadPluginPreset(float_core::LoadPluginPreset {
            instance: iid(FIXTURE_INSTANCE),
            preset_ref: state.hash.clone(),
            clear_parameter_overrides: false,
        }),
    );
    for batch in commands.chunks(12) {
        bus.apply_batch(Batch::new("seed", batch.to_vec()), context(1))
            .unwrap();
    }
    let old = bus.project().clone();
    let mut s = rig.service((old.clone(), m), 128);
    assert_eq!(
        s.snapshot().plugin_health()[0].reason.as_deref(),
        Some("plugin_parameter_invalid")
    );
    reject(&mut s, vec![set("7", 27.)]);
    s.save_project(rig.dir.path(), "test").unwrap();
    let loaded = float_persist::load_project(rig.dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(
        loaded.project().tracks()[2].chain(),
        old.tracks()[2].chain()
    );
    let mut rt = start(&mut s);
    let out = process(&mut rt, 128);
    assert!(peak(&out) > 0.);
    assert!(out.chunks_exact(2).all(|x| x[0] == x[1]));
}
#[test]
fn external_latency_change_then_edit_keeps_stream() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, vec![insert(DRY, 805, "clap:test.delay", 0)]);
    let mut rt = start(&mut s);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    process(&mut rt, 17);
    wait_for(|| {
        s.snapshot()
            .plugin_health()
            .iter()
            .any(|p| p.latency_replan_required)
    });
    apply(&mut s, vec![set("7", 5.)]);
    let replanned = s.replan_music_latency_if_needed().unwrap();
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    let status = s.activation_status();
    let out = process(&mut rt, 128);
    eprintln!("replanned={replanned} {status:?} peak={}", peak(&out));
    assert_eq!(plan(&s, 805), 141);
    assert_eq!(
        status.callback_active_generation,
        Some(status.published_generation)
    );
    assert!(peak(&out) > 0.);
    assert_eq!(read(&s), 5.);
}
#[test]
fn external_pending_graph_keeps_quiesce_receipt_on_param_edit() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let mut rt = start(&mut s);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    apply(&mut s, vec![insert(WET, 803, "builtin:float.eq", 0)]);
    let pending = s.activation_status();
    assert_ne!(
        pending.callback_active_generation,
        Some(pending.published_generation)
    );
    apply(&mut s, vec![set("7", 5.)]);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    let status = s.activation_status();
    let out = process(&mut rt, 128);
    eprintln!("STATUS {status:?} peak={}", peak(&out));
    assert_eq!(
        status.callback_active_generation,
        Some(status.published_generation)
    );
    assert!(peak(&out) > 0.);
    assert_eq!(read(&s), 5.);
    apply(&mut s, vec![set("7", 2.)]);
}
#[test]
fn external_same_value_does_not_republish() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let mut rt = start(&mut s);
    for _ in 0..4 {
        process(&mut rt, 128);
    }
    apply(&mut s, vec![set("7", 5.)]);
    process(&mut rt, 128);
    let before = s.activation_status().published_generation;
    apply(&mut s, vec![set("7", 5.)]);
    assert_eq!(s.activation_status().published_generation, before);
}
#[test]
fn external_vst3_peer_keeps_pcm_and_health_across_clap_edit() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(
        &mut s,
        // Keep the trace IDs 801 and 802 exclusive to mixed_stage_order.
        vec![insert(DRY, 804, "vst3:dev.floatdaw.sandbox-gain-test", 0)],
    );
    let mut rt = start(&mut s);
    for v in [-6., 5.] {
        if v == 5. {
            let peer_underruns = |s: &EngineService| {
                s.snapshot()
                    .plugin_health()
                    .iter()
                    .find(|h| h.instance_id == iid(804))
                    .unwrap()
                    .underruns
            };
            let before = peer_underruns(&s);
            apply(&mut s, vec![set("7", v)]);
            let pos = s.transport().position() as usize;
            let immediate = process(&mut rt, 128);
            assert_eq!(
                immediate.iter().step_by(2).copied().collect::<Vec<_>>(),
                signal()[pos - 128..pos]
            );
            assert_eq!(peer_underruns(&s), before);
        }
        for _ in 0..16 {
            process(&mut rt, 128);
        }
        let position = s.transport().position() as usize;
        let out = process(&mut rt, 128);
        assert_eq!(health(&s, 804), PluginHealth::Available);
        let left = out.iter().step_by(2).copied().collect::<Vec<_>>();
        assert_eq!(left, signal()[position - 128..position]);
        assert_eq!(read(&s), v);
    }
}
#[test]
fn external_corrected_saved_value_restores_slot() {
    let rig = Rig::new();
    let (p, m) = existing("test.gain");
    let mut bus = CommandBus::new(p);
    bus.apply_batch(Batch::new("seed", vec![set("7", 25.)]), context(1))
        .unwrap();
    let mut s = rig.service((bus.project().clone(), m), 128);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
    apply(&mut s, vec![set("7", 3.)]);
    let mut rt = start(&mut s);
    for _ in 0..4 {
        process(&mut rt, 128);
    }
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
    assert_eq!(read(&s), 3.);
}
#[test]
fn external_playing_edit_survives_immediate_seek() {
    discontinuity(false);
}
#[test]
fn external_playing_edit_survives_immediate_stop() {
    discontinuity(true);
}
fn discontinuity(stop: bool) {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let mut rt = start(&mut s);
    for _ in 0..4 {
        process(&mut rt, 128);
    }
    apply(&mut s, vec![set("7", 5.)]);
    if stop {
        s.transport().stop()
    } else {
        assert!(s.transport().seek(2048));
    }
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    eprintln!(
        "stop={stop} model={:?} value={} health={:?}",
        s.project().tracks()[2].chain()[0].params(),
        read(&s),
        s.snapshot().plugin_health()
    );
    assert_eq!(read(&s), 5.);
}
#[test]
fn external_published_edit_survives_immediate_seek() {
    published_edit_during_latency_replan(false);
}
#[test]
fn external_published_edit_survives_immediate_stop_and_play() {
    published_edit_during_latency_replan(true);
}
/// The value edit and the EQ share one graph, and the moved latency of the
/// other track is not planned yet, when the transport changes.
fn published_edit_during_latency_replan(stop: bool) {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, vec![insert(DRY, 805, "clap:test.delay", 0)]);
    let mut rt = start(&mut s);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    // The fixture moves its latency from 37 to 13 after this short block.
    process(&mut rt, 17);
    wait_for(|| {
        s.snapshot()
            .plugin_health()
            .iter()
            .any(|p| p.latency_replan_required)
    });
    process(&mut rt, 128);
    apply(
        &mut s,
        vec![set("7", 5.), insert(WET, 806, "builtin:float.eq", 0)],
    );
    if stop {
        s.transport().stop();
        assert!(s.transport().play());
    } else {
        assert!(s.transport().seek(2048));
    }
    process(&mut rt, 128);
    let status = s.activation_status();
    eprintln!("stop={stop} {status:?}");
    assert_eq!(status.published_generation, 2);
    assert_eq!(status.callback_active_generation, Some(2));
    assert_eq!(status.deferred_reason, None);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    let level = peak(&process(&mut rt, 128));
    eprintln!("stop={stop} value={} peak={level}", read(&s));
    assert_eq!(read(&s), 5.);
    assert!(level > 0.1);
}
/// The automatic latency re-plan meets a child that is resetting after a seek
/// or stop: it waits for a later turn instead of silencing the song. That also
/// holds while stopped, where the children keep running.
#[test]
fn external_latency_replan_after_seek_or_stop_keeps_sound() {
    for (change, gap) in [
        ("seek", 0),
        ("seek", 1),
        ("seek", 2),
        ("stop+play", 1),
        ("stop", 1),
        ("stopped seek", 1),
    ] {
        let stopped = matches!(change, "stop" | "stopped seek");
        let rig = Rig::new();
        let mut s = rig.service(existing("test.gain"), 128);
        apply(&mut s, vec![insert(DRY, 805, "clap:test.delay", 0)]);
        let mut rt = start(&mut s);
        for _ in 0..8 {
            process(&mut rt, 128);
        }
        process(&mut rt, 17);
        wait_for(|| {
            s.snapshot()
                .plugin_health()
                .iter()
                .any(|p| p.latency_replan_required)
        });
        process(&mut rt, 128);
        let required = |s: &EngineService| {
            s.snapshot()
                .plugin_health()
                .iter()
                .any(|p| p.latency_replan_required)
        };
        assert!(required(&s));
        if change != "seek" {
            s.transport().stop();
        }
        match change {
            "stop+play" => assert!(s.transport().play()),
            "stopped seek" => {
                // Let the stop's own reset finish first.
                for _ in 0..8 {
                    process(&mut rt, 128);
                }
                assert!(s.transport().seek(2048));
            }
            "seek" => assert!(s.transport().seek(2048)),
            _ => {}
        }
        for _ in 0..gap {
            process(&mut rt, 128);
        }
        assert_eq!(s.transport().is_playing(), !stopped);
        let started = Instant::now();
        let first = s.replan_music_latency_if_needed().unwrap();
        eprintln!(
            "case {change} gap={gap} first={first} {:?}",
            started.elapsed()
        );
        assert_eq!(required(&s), !first);
        for _ in 0..4 {
            process(&mut rt, 128);
        }
        let check = |s: &EngineService, rt: &mut RtProcessor| {
            let status = s.activation_status();
            assert_eq!(
                status.callback_active_generation,
                Some(status.published_generation),
                "{change} gap={gap} {status:?}"
            );
            assert_eq!(status.deferred_reason, None);
            let level = peak(&process(rt, 128));
            assert!(!s.transport().is_playing() || level > 0.1);
        };
        check(&s, &mut rt);
        if !first {
            // Seeks may meet several turns in a row; the re-plan stays due.
            for _ in 0..3 {
                assert!(s.transport().seek(2048));
                process(&mut rt, 128);
                assert!(!s.replan_music_latency_if_needed().unwrap());
                assert!(required(&s));
            }
            for _ in 0..4 {
                process(&mut rt, 128);
            }
        }
        // The next turn of the Service thread finds the child idle again.
        assert_eq!(s.replan_music_latency_if_needed().unwrap(), !first);
        assert!(!required(&s));
        for _ in 0..4 {
            process(&mut rt, 128);
        }
        check(&s, &mut rt);
        assert_eq!(first, gap != 1, "{change} gap={gap}");
        if stopped {
            assert!(s.transport().play());
            for _ in 0..4 {
                process(&mut rt, 128);
            }
            check(&s, &mut rt);
        }
    }
}
#[test]
fn external_stopped_flush_pending_batch_and_crash() {
    let rig = Rig::new();
    std::fs::write(rig.dir.path().join("mixed-budget"), []).unwrap();
    let mut s = rig.service(existing("test.gain"), 128);
    let mut rt = s.take_rt_processor().unwrap();
    apply(&mut s, vec![set("7", 1.), set("9", 2.)]);
    apply(&mut s, vec![set("7", 3.25), set("9", 4.)]);
    assert_eq!(read(&s), -6.);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    assert_eq!(read(&s), 3.25);
    assert_eq!(s.external_clap_value(iid(FIXTURE_INSTANCE), 9), Some(4.));
    std::fs::write(rig.dir.path().join("abort-value"), []).unwrap();
    apply(&mut s, vec![set("9", 5.)]);
    assert_eq!(s.project().tracks()[2].chain()[0].params()["9"], 5.);
    wait_for(|| health(&s, FIXTURE_INSTANCE) == PluginHealth::Crashed);
}
#[test]
fn external_stopped_flush_supersedes_pending_playing_edit() {
    let rig = flush_rig();
    for (lane, warm) in [(false, false), (false, true), (true, true)] {
        let (p, m) = existing("test.flush");
        let mut tracks = p.tracks().to_vec();
        let voice = iid(7195);
        let mut synth = EffectInstance::new(
            voice,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "Monitor",
            0,
        );
        synth.set_param("release_ms".into(), 1.);
        tracks.push(Track::from_parts(
            TrackId::from_uuid(uid(7194)),
            TrackKind::Midi,
            "Monitor",
            vec![],
            vec![synth],
            vec![],
            Default::default(),
        ));
        let project = Project::new(
            p.meta().clone(),
            tracks,
            p.mixer().clone(),
            vec![
                p.media_asset(MediaId::from_uuid(uid(MEDIA)))
                    .unwrap()
                    .clone(),
            ],
        )
        .unwrap();
        let mut s = rig.service((project, m), 128);
        if lane {
            apply(&mut s, vec![set("7", 3.25)]);
            apply(&mut s, vec![point("7", 4.)]);
        }
        let mut rt = start(&mut s);
        for _ in 0..8 {
            process(&mut rt, 128);
        }
        if !lane {
            apply(&mut s, vec![set("7", 1.)]);
        }
        s.transport().stop();
        assert!(s.trigger_instrument_note(voice, 60, 110));
        if warm {
            for _ in 0..6 {
                process(&mut rt, 128);
            }
            assert!(peak(&process(&mut rt, 128)) > 0.1);
        }
        let transport = s.transport();
        let hold = rig.dir.path().join("hold");
        let reading = rig.dir.path().join("reading");
        std::fs::write(&hold, []).unwrap();
        std::thread::scope(|scope| {
            let edit = scope.spawn(move || {
                if lane {
                    s.undo(
                        &CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
                        false,
                    )
                    .unwrap();
                } else {
                    apply(&mut s, vec![set("7", 3.25)]);
                }
                s
            });
            wait_for(|| reading.exists());
            // The main thread has sampled the new value. The worker can now
            // process the stop barrier and try to drain the old playing edit.
            let peaks: Vec<_> = (0..6).map(|_| peak(&process(&mut rt, 128))).collect();
            if warm && !lane {
                assert!(transport.seek(2048));
                assert!(transport.play());
                for _ in 0..3 {
                    process(&mut rt, 128);
                }
            }
            std::fs::remove_file(hold).unwrap();
            let mut s = edit.join().unwrap();
            std::fs::remove_file(reading).unwrap();
            for _ in 0..5 {
                process(&mut rt, 128);
            }
            assert_eq!(s.project().tracks()[2].chain()[0].params()["7"], 3.25);
            assert_eq!(read(&s), 3.25);
            if !lane && !warm {
                assert_eq!(s.external_clap_value(iid(FIXTURE_INSTANCE), 8), Some(1.));
            }
            assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
            assert!(s.trigger_instrument_note(voice, 60, 0));
            s.transport().play();
            for _ in 0..10 {
                process(&mut rt, 128);
            }
            check_blob_gain(&mut rt, 3.25);
            // Lane removal publishes a graph: its first delayed block is also
            // empty when the first callback runs after the edit returns.
            assert!(
                peaks[usize::from(lane)..].iter().all(|&peak| peak > 0.),
                "monitor interrupted: {peaks:?}"
            );
        });
    }
}

// Known limitation: an unconsumed block prevents graph activation during restart.
#[test]
fn external_restart_with_pending_audio_blocks_other_track_edit() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.busy"), 128);
    let mut rt = start(&mut s);
    process(&mut rt, 17);
    wait_for(|| rig.dir.path().join("restarting").exists());
    process(&mut rt, 128);
    let result = s.apply_batch(
        Batch::new("other", vec![insert(DRY, 93, "builtin:float.eq", 0)]),
        context(1),
    );
    std::fs::write(rig.dir.path().join("resume"), []).unwrap();
    eprintln!("playing restart {result:?}");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("audio graph activation is busy")
    );
}

// Same held helper restart as the edit above, but with the revision-fenced import commit.
#[test]
fn external_restart_with_pending_audio_refuses_import_commit() {
    let rig = Rig::new();
    let wav = rig.dir.path().join("import.wav");
    float_media::write_f32_wave(&wav, &[0.0; 128], 1, SAMPLE_RATE).unwrap();
    let imported = float_media::MediaImportService::new(rig.dir.path(), SAMPLE_RATE)
        .import_wav(&wav, MediaId::from_uuid(uid(0x4113_0100)))
        .unwrap();
    let mut s = rig.service(existing("test.busy"), 128);
    let mut rt = start(&mut s);
    process(&mut rt, 17);
    wait_for(|| rig.dir.path().join("restarting").exists());
    process(&mut rt, 128);
    let revision = s.revision();
    let before = s.project().pool().len();
    let batch = Batch::new(
        "Import while helper is restarting",
        vec![
            Command::AddMediaAsset(float_core::AddMediaAsset {
                asset: imported.asset().clone(),
            }),
            Command::AddClip(float_core::AddClip {
                track: TrackId::from_uuid(uid(DRY)),
                clip: ClipId::from_uuid(uid(0x4113_0101)),
                placement: ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                extent: ClipExtent::Samples { len: 128 },
                content: ClipContent::Audio(
                    AudioClipContent::new(
                        imported.asset().id(),
                        SampleTime::ZERO,
                        128,
                        StretchMode::None,
                    )
                    .unwrap(),
                ),
            }),
        ],
    );
    let result =
        s.apply_imported_media_many_at_revision(vec![imported], batch, revision, context(1));
    std::fs::write(rig.dir.path().join("resume"), []).unwrap();
    assert!(
        matches!(
            result,
            Err(EngineServiceError::GraphActivationNotAdmissible)
        ),
        "{result:?}"
    );
    assert_eq!(s.revision(), revision);
    assert_eq!(s.project().pool().len(), before);
}

#[test]
fn external_busy_read() {
    let rig = Rig::new();
    let s = rig.service(existing("test.busy"), 128);
    s.transport().play();
    let (svc, mut rt) = float_engine::EngineServiceThread::spawn(s).unwrap();
    let editor = svc
        .native_plugin_editor(iid(FIXTURE_INSTANCE))
        .unwrap()
        .unwrap();
    let before = editor.read_parameter(7).unwrap();
    process(&mut rt, 17);
    wait_for(|| rig.dir.path().join("restarting").exists());
    std::thread::scope(|scope| {
        let t = scope.spawn(|| editor.read_parameter(7));
        wait_for(|| editor.waiting_for_clap_restart_for_test());
        assert!(!t.is_finished());
        let result = svc.apply_batch(
            Batch::new("other", vec![insert(DRY, 92, "clap:test.gain", 0)]),
            context(1),
        );
        eprintln!("busy edit={result:?} pending={}", !t.is_finished());
        assert!(editor.waiting_for_clap_restart_for_test());
        std::fs::write(rig.dir.path().join("resume"), []).unwrap();
        assert!(result.is_ok());
        assert_eq!(t.join().unwrap().unwrap(), before);
    });
}
#[test]
fn external_restart_lane() {
    let rig = Rig::new();
    let mut s = rig.service(automated("7", 6.), 128);
    let mut rt = start(&mut s);
    process(&mut rt, 23);
    wait_for(|| {
        s.snapshot()
            .plugin_health()
            .iter()
            .any(|h| h.reason.as_deref() == Some("plugin_automation_unavailable"))
    });
    reject(&mut s, vec![point("7", 2.)]);
    apply(&mut s, vec![set("7", 3.)]);
    for _ in 0..3 {
        process(&mut rt, 128);
    }
    assert_eq!(read(&s), 3.);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
}
#[test]
fn external_lane_admission() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    for id in [
        "8",
        "9",
        "10",
        "+7",
        "07",
        "gain",
        "au:7",
        "vst3:7",
        "4294967295",
    ] {
        reject(&mut s, vec![point(id, 0.)]);
    }
    for v in [-25., 25., f64::NAN, f64::INFINITY] {
        reject(&mut s, vec![point("7", -24.), point("7", v)]);
    }
    apply(&mut s, vec![point("7", 24.)]);
}
#[test]
fn external_lane_plain_pcm() {
    let rig = Rig::new();
    for n in [128, 64] {
        let mut service = rig.service(automated("7", 6.), n);
        let snapshot = service.snapshot();
        let gain = &snapshot.plugin_parameters()[&iid(FIXTURE_INSTANCE)][0];
        assert_eq!(
            (
                gain.id,
                gain.name.as_str(),
                gain.min_plain,
                gain.max_plain,
                gain.default_plain
            ),
            (7, "G", -24., 24., -6.)
        );
        let mut rt = start(&mut service);
        let mut live = Vec::new();
        for _ in 0..(2304 / n + 1) {
            live.extend(process(&mut rt, n));
        }
        live.extend(process(&mut rt, 17));
        eprintln!(
            "live n={n} peak={} pos={} health={:?} at={:?}",
            peak(&live),
            service.transport().position(),
            health(&service, FIXTURE_INSTANCE),
            &live[2 * (2048 + n)..2 * (2048 + n) + 4]
        );
        let offline = service.render_current(0, (2321 + n) as u64).unwrap();
        eprintln!(
            "offline n={n} peak={} warnings={:?} at={:?}",
            peak(&offline.samples),
            offline.warnings,
            &offline.samples[4096..4100]
        );
        assert_eq!(offline.samples.len(), (2321 + n) * 2);
        let source = signal();
        for pcm in [&live[n * 2..], &offline.samples[n * 2..]] {
            for i in 2048..2321 {
                let db = -12. + 18. * ((i as f32 - 2080.) / 32.).clamp(0., 1.);
                let dry = pcm[2 * i];
                let wet = pcm[2 * i + 1];
                assert_eq!(dry, source[i]);
                assert!(
                    (wet - dry * 10f32.powf(db / 20.)).abs() < 1e-5,
                    "n={n} i={i} dry={dry} wet={wet} db={db}"
                );
            }
        }
    }
}
#[test]
fn disabled_save_preserves_external_slot_and_history() {
    preserve_slot(false);
}
fn seed_blob(rig: &Rig, id: &str, bytes: &[u8]) -> (Project, PlaybackMedia) {
    let state = float_persist::store_plugin_state(rig.dir.path(), bytes).unwrap();
    let (p, m) = existing(id);
    let mut b = CommandBus::new(p);
    b.apply_batch(
        Batch::new(
            "seed",
            vec![Command::LoadPluginPreset(float_core::LoadPluginPreset {
                instance: iid(FIXTURE_INSTANCE),
                preset_ref: state.hash,
                clear_parameter_overrides: false,
            })],
        ),
        context(1),
    )
    .unwrap();
    (b.project().clone(), m)
}
#[test]
fn external_state_load_rejection_is_local() {
    let rig = Rig::new();
    let (p, m) = seed_blob(&rig, "test.gain", &[13]);
    let mut s = rig.service((p.clone(), m), 128);
    assert_eq!(
        s.snapshot().plugin_health()[0].reason.as_deref(),
        Some("plugin_state_load_failed")
    );
    s.save_project(rig.dir.path(), "test").unwrap();
    assert_eq!(s.project().tracks()[2].chain(), p.tracks()[2].chain());
    let mut rt = start(&mut s);
    assert!(peak(&process(&mut rt, 128)) > 0.);
}
#[test]
fn external_state_first_process_commits_preset_before_readback() {
    let rig = Rig::new();
    // load leaves -6 dB; only the first process applies preset 42.
    let s = rig.service(seed_blob(&rig, "test.busy", &[42]), 128);
    assert_eq!(read(&s), -9.);
}
#[test]
fn external_state_capture_then_seek_and_stop() {
    let rig = Rig::new();
    for stop in [false, true] {
        let mut s = rig.service(existing("test.gain"), 128);
        let saved = s.save_project(rig.dir.path(), "test").unwrap();
        assert!(!saved.plugin_state_capture_incomplete);
        let state = s.project().tracks()[2].chain()[0].state_ref().unwrap();
        assert_eq!(
            float_persist::load_plugin_state(rig.dir.path(), state).unwrap(),
            (-6f64).to_le_bytes()
        );
        let mut rt = start(&mut s);
        for _ in 0..4 {
            process(&mut rt, 128);
        }
        apply(&mut s, vec![set("7", 5.)]);
        if stop {
            s.transport().stop()
        } else {
            assert!(s.transport().seek(2048));
        }
        for _ in 0..8 {
            process(&mut rt, 128);
        }
        eprintln!("stop={stop} value={} {:?}", read(&s), s.activation_status());
        assert_eq!(read(&s), 5.);
    }
}
#[test]
fn external_state_retry_after_playback_then_immediate_transport_change() {
    for stop in [false, true] {
        let rig = Rig::new();
        let mut s = rig.service(existing("test.gain"), 128);
        apply(&mut s, vec![set("7", -11.)]);
        let mut rt = start(&mut s);
        for _ in 0..4 {
            process(&mut rt, 128);
        }
        assert!(
            s.save_project(rig.dir.path(), "test")
                .unwrap()
                .plugin_state_capture_deferred
        );
        assert!(
            s.autosave_project_status(rig.dir.path(), "test", 1, 2)
                .unwrap()
                .plugin_state_capture_deferred
        );
        s.transport().stop();
        for _ in 0..4 {
            process(&mut rt, 128);
        }
        let retry = s.save_project(rig.dir.path(), "test").unwrap();
        assert!(!retry.plugin_state_capture_deferred && !retry.plugin_state_capture_incomplete);
        assert!(s.project().tracks()[2].chain()[0].state_ref().is_some());
        s.transport().play();
        for _ in 0..4 {
            process(&mut rt, 128);
        }
        apply(&mut s, vec![set("7", 5.)]);
        if stop {
            s.transport().stop()
        } else {
            assert!(s.transport().seek(2048));
        }
        for _ in 0..8 {
            process(&mut rt, 128);
        }
        eprintln!("stop={stop} value={} {:?}", read(&s), s.activation_status());
        assert_eq!(read(&s), 5.);
    }
}
#[test]
fn external_history_delete_before_first_process() {
    let rig = Rig::new();
    let mut s = rig.service(audio(signal()), 128);
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    apply(&mut s, vec![wet("clap:test.gain")]);
    apply(&mut s, vec![set("7", 3.)]);
    apply(&mut s, vec![toggle(false)]);
    let first = rig.pids("test.gain");
    apply(
        &mut s,
        vec![Command::RemoveEffect(float_core::RemoveEffect {
            track: TrackId::from_uuid(uid(WET)),
            instance: iid(FIXTURE_INSTANCE),
        })],
    );
    s.undo(&policy, true).unwrap();
    eprintln!(
        "restored {:?} value {}",
        s.project().tracks()[2].chain(),
        read(&s)
    );
    assert_ne!(first, rig.pids("test.gain"));
    assert_eq!(
        s.project().tracks()[2].chain()[0].params().get("7"),
        Some(&3.)
    );
    s.save_project(rig.dir.path(), "test").unwrap();
    s.undo(&policy, true).unwrap();
    let mut rt = start(&mut s);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    assert_eq!(read(&s), 3.);
}
#[test]
fn external_state_processed_save_then_edit() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let mut rt = start(&mut s);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    apply(&mut s, vec![set("7", -4.)]);
    for _ in 0..5 {
        process(&mut rt, 128);
    }
    s.transport().stop();
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    assert!(
        !s.save_project(rig.dir.path(), "test")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let p = float_persist::load_project(rig.dir.path())
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    drop(rt);
    drop(s);
    let mut s = rig.service((p, audio(signal()).1), 128);
    assert_eq!(read(&s), -4.);
    assert!(
        !s.save_project(rig.dir.path(), "test")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let mut rt = start(&mut s);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    apply(&mut s, vec![set("7", 5.)]);
    assert!(s.transport().seek(2048));
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    eprintln!("value={} {:?}", read(&s), s.activation_status());
    assert_eq!(read(&s), 5.);
}
#[test]
fn external_history_after_one_stop_block() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let mut rt = start(&mut s);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    for v in [1.5, 3.] {
        apply(&mut s, vec![set("7", v)]);
        process(&mut rt, 128);
    }
    s.transport().stop();
    process(&mut rt, 128);
    assert!(
        s.snapshot()
            .plugin_health()
            .iter()
            .all(|h| !h.latency_replan_required)
    );
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    s.undo(&policy, false).unwrap();
    process(&mut rt, 128);
    assert_eq!(read(&s), 1.5);
    s.redo(&policy, false).unwrap();
    process(&mut rt, 128);
    assert_eq!(read(&s), 3.);
}
#[test]
fn external_history_first_key_preserves_departure() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    apply(&mut s, vec![set("7", -10.)]);
    let mut rt = start(&mut s);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    s.transport().stop();
    for _ in 0..5 {
        process(&mut rt, 128);
    }
    s.undo(&policy, false).unwrap();
    assert!(s.project().tracks()[2].chain()[0].params().is_empty());
    assert_eq!(read(&s), -6.);
    process(&mut rt, 128);
    s.redo(&policy, false).unwrap();
    let effect = &s.project().tracks()[2].chain()[0];
    assert_eq!(effect.params()["7"], -10.);
    assert_eq!(
        float_persist::load_plugin_state(rig.dir.path(), effect.state_ref().unwrap()).unwrap(),
        (-10f64).to_le_bytes()
    );
    assert_eq!(read(&s), -10.);
}
#[test]
fn external_history_vst3_retirement_still_clears_overrides() {
    let rig = Rig::new();
    let mut s = rig.service(audio(signal()), 128);
    apply(&mut s, vec![wet("vst3:dev.floatdaw.sandbox-gain-test")]);
    apply(&mut s, vec![set("vst3:0", 0.5)]);
    let mut rt = s.take_rt_processor().unwrap();
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    apply(
        &mut s,
        vec![Command::RemoveEffect(float_core::RemoveEffect {
            track: TrackId::from_uuid(uid(WET)),
            instance: iid(FIXTURE_INSTANCE),
        })],
    );
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    s.undo(&policy, true).unwrap();
    let effect = &s.project().tracks()[2].chain()[0];
    assert!(effect.state_ref().is_some());
    assert!(effect.params().is_empty());
}
#[test]
fn external_state_delay_roundtrip_and_copy() {
    let rig = Rig::new();
    let dir = rig.dir.path();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(
        &mut s,
        vec![insert(DRY, 805, "clap:test.delay", 0), set("7", -8.)],
    );
    let mut rt = start(&mut s);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    process(&mut rt, 17);
    wait_for(|| {
        s.snapshot()
            .plugin_health()
            .iter()
            .any(|h| h.latency_replan_required)
    });
    s.replan_music_latency_if_needed().unwrap();
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    s.transport().stop();
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    let previous = s.project().clone();
    let auto = s.autosave_project_status(dir, "test", 1, 2).unwrap();
    assert!(!auto.plugin_state_capture_incomplete);
    assert_eq!(&previous, s.project());
    assert!(
        !s.save_project(dir, "test")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let loaded = float_persist::load_project(dir)
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    let delay = &loaded.tracks()[1].chain()[0];
    let state = delay.state_ref().unwrap();
    assert_eq!(float_persist::load_plugin_state(dir, state).unwrap(), [13]);
    assert_eq!(loaded.tracks()[2].chain()[0].params()["7"], -8.);
    let reference = s.render_current(0, 4096).unwrap().samples;
    assert!(peak(&reference) > 0.);
    let pids = rig.pids("test.delay");
    drop(rt);
    drop(s);
    let mut s = rig.service((loaded.clone(), audio(signal()).1), 128);
    assert_ne!(pids, rig.pids("test.delay"));
    assert_eq!(plan(&s, 805), 141);
    assert_eq!(read(&s), -8.);
    assert!(
        !s.save_project(dir, "test")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    assert_eq!(s.project().tracks()[1].chain(), loaded.tracks()[1].chain());
    assert_eq!(s.project().tracks()[2].chain(), loaded.tracks()[2].chain());
    assert_eq!(reference, s.render_current(0, 4096).unwrap().samples);
    apply(
        &mut s,
        vec![Command::DuplicateTracks(float_core::DuplicateTracks {
            tracks: vec![TrackId::from_uuid(uid(DRY))],
            seed: uid(777),
            include_clips: true,
        })],
    );
    let copied = &s.project().tracks()[2].chain()[0];
    assert_ne!(copied.id(), delay.id());
    assert_eq!(copied.plugin_id(), delay.plugin_id());
    assert_eq!(copied.state_ref(), Some(state));
    assert_eq!(
        s.plugin_bus_layout_snapshot().descriptors()[&copied.id()].latency_samples,
        141
    );
    let mut rt = start(&mut s);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    assert!(peak(&process(&mut rt, 128)) > 0.);
}
#[test]
fn external_state_missing_or_corrupt_is_local() {
    for corrupt in [false, true] {
        let rig = Rig::new();
        let dir = rig.dir.path();
        let (p, m) = seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes());
        let state = p.tracks()[2].chain()[0].state_ref().unwrap();
        let path = dir.join(float_persist::PLUGIN_STATE_DIR).join(&state.hash);
        if corrupt {
            std::fs::write(path, b"broken").unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
        let mut s = rig.service((p.clone(), m), 128);
        assert_eq!(
            s.snapshot().plugin_health()[0].reason.as_deref(),
            Some("plugin_state_load_failed")
        );
        apply(&mut s, vec![insert(DRY, 805, "clap:test.gain", 0)]);
        assert_eq!(health(&s, 805), PluginHealth::Available);
        assert_eq!(s.project().tracks()[2].chain(), p.tracks()[2].chain());
        let mut rt = start(&mut s);
        for _ in 0..6 {
            process(&mut rt, 128);
        }
        assert!(peak(&process(&mut rt, 128)) > 0.);
    }
}
#[test]
fn external_state_previous_blob_survives_failed_save() {
    let rig = Rig::new();
    let dir = rig.dir.path();
    let mut s = rig.service(existing("test.gain"), 128);
    s.save_project(dir, "test").unwrap();
    let original = s.project().tracks()[2].chain()[0]
        .state_ref()
        .unwrap()
        .clone();
    std::fs::write(dir.join("fail-save"), []).unwrap();
    let saved = s.save_project(dir, "test").unwrap();
    assert!(saved.plugin_state_capture_incomplete);
    assert_eq!(
        s.project().tracks()[2].chain()[0].state_ref(),
        Some(&original)
    );
    assert_eq!(
        float_persist::load_plugin_state(dir, &original).unwrap(),
        (-6f64).to_le_bytes()
    );
}
fn remove_gain() -> Command {
    Command::RemoveEffect(float_core::RemoveEffect {
        track: TrackId::from_uuid(uid(WET)),
        instance: iid(FIXTURE_INSTANCE),
    })
}
#[test]
fn external_history_complete_cycle_with_save() {
    let rig = Rig::new();
    let mut s = rig.service(audio(signal()), 128);
    let mut rt = s.take_rt_processor().unwrap();
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    let mut check = |s: &mut EngineService, step: usize| {
        for _ in 0..6 {
            process(&mut rt, 128);
        }
        let chain = s.project().tracks()[2].chain();
        let enabled = matches!(step, 1 | 2);
        let db = if step == 1 { -6. } else { 3. };
        if (1..=3).contains(&step) {
            assert_eq!(chain.len(), 1);
            assert_eq!(chain[0].id(), iid(FIXTURE_INSTANCE));
            assert_eq!(chain[0].plugin_id().id, "test.gain");
            assert_eq!(chain[0].enabled(), enabled);
            assert_eq!(read(s), db);
        } else {
            assert!(chain.is_empty());
        }
        let gain = if enabled {
            10f32.powf(db as f32 / 20.)
        } else {
            1.
        };
        let pcm = s.render_current(0, 4096).unwrap().samples;
        assert!(peak(&pcm) > 0.1);
        assert!(
            pcm[4096..]
                .chunks_exact(2)
                .all(|x| (x[1] - x[0] * gain).abs() < 1e-6),
            "step {step}"
        );
    };
    for (i, command) in [
        wet("clap:test.gain"),
        set("7", 3.),
        toggle(false),
        remove_gain(),
    ]
    .into_iter()
    .enumerate()
    {
        let rev = s.revision();
        apply(&mut s, vec![command]);
        assert!(s.revision() > rev);
        check(&mut s, i + 1);
    }
    let first = rig.pids("test.gain");
    for i in (0..4).rev() {
        let rev = s.revision();
        s.undo(&policy, false).unwrap();
        assert!(s.revision() > rev);
        if i == 3 {
            assert_ne!(first, rig.pids("test.gain"));
        }
        check(&mut s, i);
        if i == 2 {
            s.save_project(rig.dir.path(), "test").unwrap();
        }
    }
    for i in 1..=4 {
        let rev = s.revision();
        s.redo(&policy, false).unwrap();
        assert!(s.revision() > rev);
        check(&mut s, i);
    }
}
#[test]
fn external_state_storage_failure_preserves_pending_activation() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, vec![insert(DRY, 805, "clap:test.delay", 0)]);
    let mut rt = s.take_rt_processor().unwrap();
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    apply(&mut s, vec![insert(DRY, 806, "builtin:float.eq", 0)]);
    let path = rig.dir.path();
    let reference = float_persist::store_plugin_state(path, &(-6f64).to_le_bytes()).unwrap();
    let file = path
        .join(float_persist::PLUGIN_STATE_DIR)
        .join(reference.hash);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let rev = s.revision();
    let err = s
        .apply_batch(Batch::new("fail", vec![remove_gain()]), context(1))
        .unwrap_err();
    eprintln!("seal {err:?}");
    assert_eq!(s.revision(), rev);
    for _ in 0..8 {
        process(&mut rt, 128);
    }
    let st = s.activation_status();
    assert_eq!(
        st.callback_active_generation,
        Some(st.published_generation),
        "{st:?}"
    );
}
#[test]
fn external_state_replacement_does_not_replay_old_pending_edit() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, vec![set("7", 3.)]);
    let state = float_persist::store_plugin_state(rig.dir.path(), &(-9f64).to_le_bytes()).unwrap();
    apply(
        &mut s,
        vec![Command::LoadPluginPreset(float_core::LoadPluginPreset {
            instance: iid(FIXTURE_INSTANCE),
            preset_ref: state.hash,
            clear_parameter_overrides: true,
        })],
    );
    let mut rt = start(&mut s);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    assert_eq!(read(&s), -9.);
}
fn check_blob_gain(rt: &mut RtProcessor, db: f32) {
    for _ in 0..16 {
        process(rt, 128);
    }
    let pcm = process(rt, 128);
    assert!(peak(&pcm) > 0.1);
    assert!(
        pcm.chunks_exact(2)
            .all(|x| (x[1] - x[0] * 10f32.powf(db / 20.)).abs() < 1e-6)
    );
}

#[test]
fn external_history_live_first_key_restores_blob_on_same_child() {
    let rig = Rig::new();
    let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    let mut rt = start(&mut s);
    check_blob_gain(&mut rt, -9.);
    apply(&mut s, vec![set("7", 3.)]);
    check_blob_gain(&mut rt, 3.);
    let pids = rig.pids("test.gain");
    s.undo(&policy, false).unwrap();
    assert!(s.project().tracks()[2].chain()[0].params().is_empty());
    check_blob_gain(&mut rt, -9.);
    assert_eq!(read(&s), -9.);
    s.redo(&policy, false).unwrap();
    assert_eq!(s.project().tracks()[2].chain()[0].params()["7"], 3.);
    check_blob_gain(&mut rt, 3.);
    assert_eq!(read(&s), 3.);
    assert_eq!(pids, rig.pids("test.gain"));
}
#[test]
fn external_history_live_first_key_rapid_edits_keep_the_initial_value() {
    let rig = Rig::new();
    let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
    let mut rt = start(&mut s);
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    check_blob_gain(&mut rt, -9.);
    apply(&mut s, vec![set("7", 3.)]);
    check_blob_gain(&mut rt, 3.);
    s.undo(&policy, false).unwrap();
    apply(&mut s, vec![set("7", 5.)]);
    s.undo(&policy, false).unwrap();
    check_blob_gain(&mut rt, -9.);
    assert_eq!(read(&s), -9.);
    assert!(s.project().tracks()[2].chain()[0].params().is_empty());
    assert_eq!(rig.pids("test.gain").len(), 1);
    s.transport().stop();
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    assert!(
        !s.save_project(rig.dir.path(), "restored")
            .unwrap()
            .plugin_state_capture_incomplete
    );
}
#[test]
fn external_history_live_first_key_untrusted_snapshot_does_not_replace_child() {
    for restart in [false, true] {
        let rig = Rig::new();
        if !restart {
            std::fs::write(rig.dir.path().join("reject-value"), []).unwrap();
        }
        let mut s = rig.service(
            if restart {
                automated("7", 6.)
            } else {
                existing("test.gain")
            },
            128,
        );
        let mut rt = start(&mut s);
        if restart {
            process(&mut rt, 23);
            wait_for(|| {
                s.snapshot()
                    .plugin_health()
                    .iter()
                    .any(|h| h.reason.as_deref() == Some("plugin_automation_unavailable"))
            });
        }
        apply(&mut s, vec![set("7", 3.)]);
        for _ in 0..6 {
            process(&mut rt, 128);
        }
        let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
        assert!(matches!(
            s.undo(&policy, false),
            Err(EngineServiceError::Command(
                float_core::CommandError::ConfirmationRequired { .. }
            ))
        ));
        assert_eq!(read(&s), 3.);
        assert_eq!(rig.pids("test.gain").len(), 1);
    }
}
#[test]
fn external_history_live_first_key_save_without_callback() {
    let rig = Rig::new();
    for seeded in [true, false] {
        for stop in [false, true] {
            let seed = if seeded {
                seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes())
            } else {
                existing("test.gain")
            };
            let expected = if seeded { -9. } else { -6. };
            let mut s = rig.service(seed, 128);
            let mut rt = start(&mut s);
            check_blob_gain(&mut rt, expected);
            apply(&mut s, vec![set("7", 3.)]);
            check_blob_gain(&mut rt, 3.);
            s.undo(
                &CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
                false,
            )
            .unwrap();
            if stop {
                s.transport().stop();
            }
            let saved = s.save_project(rig.dir.path(), "test").unwrap();
            eprintln!(
                "seeded={seeded} stop={stop} incomplete={} deferred={}",
                saved.plugin_state_capture_incomplete, saved.plugin_state_capture_deferred
            );
            assert!(saved.plugin_state_capture_incomplete || saved.plugin_state_capture_deferred);
            let p = float_persist::load_project(rig.dir.path())
                .into_loaded()
                .unwrap()
                .project()
                .clone();
            assert!(p.tracks()[2].chain()[0].params().is_empty());
            drop(rt);
            drop(s);
            let mut s = rig.service((p, audio(signal()).1), 128);
            assert_eq!(read(&s), f64::from(expected));
            check_blob_gain(&mut start(&mut s), expected);
        }
    }
}
#[test]
fn external_history_live_first_key_invalidated_by_restart_preserves_slot() {
    for restart in [false, true] {
        let rig = Rig::new();
        let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
        apply(&mut s, vec![insert(DRY, 902, "clap:test.delay", 0)]);
        let mut rt = start(&mut s);
        for _ in 0..6 {
            process(&mut rt, 128);
        }
        let st = float_persist::store_plugin_state(rig.dir.path(), &[37]).unwrap();
        let load = Command::LoadPluginPreset(float_core::LoadPluginPreset {
            instance: iid(902),
            preset_ref: st.hash,
            clear_parameter_overrides: false,
        });
        apply(&mut s, vec![set("7", 3.), load]);
        for _ in 0..10 {
            process(&mut rt, 128);
        }
        assert_eq!(read(&s), 3.);
        let before = s.project().clone();
        let hold = rig.dir.path().join("hold-activate");
        std::fs::write(&hold, []).unwrap();
        let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
        let (result, s) = std::thread::scope(|scope| {
            let task = scope.spawn(move || (s.undo(&policy, false).map(|_| ()), s));
            wait_for(|| rig.dir.path().join("activating").exists());
            if restart {
                process(&mut rt, 23);
                wait_for(|| {
                    process(&mut rt, 128);
                    rig.dir.path().join("after-restart").exists()
                });
            }
            assert!(!task.is_finished());
            std::fs::remove_file(hold).unwrap();
            task.join().unwrap()
        });
        for _ in 0..10 {
            process(&mut rt, 128);
        }
        eprintln!(
            "restart={restart} undo={result:?} health={:?} value={:?}",
            s.snapshot().plugin_health(),
            s.external_clap_value(iid(FIXTURE_INSTANCE), 7)
        );
        if restart {
            assert!(matches!(
                result,
                Err(EngineServiceError::ClapRestoreUnavailable)
            ));
            assert_eq!(s.project(), &before);
        } else {
            result.unwrap();
        }
        assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
        assert_eq!(read(&s), if restart { 3. } else { -9. });
        assert_eq!(rig.pids("test.gain").len(), 1);
        drop(rt);
        s.shutdown().unwrap();
    }
}
#[test]
fn external_history_live_first_key_get_value_crash_retries_once() {
    let rig = Rig::new();
    std::fs::write(rig.dir.path().join("abort-value"), []).unwrap();
    let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
    let mut rt = start(&mut s);
    check_blob_gain(&mut rt, -9.);
    assert_eq!(read(&s), -9.);
    assert_eq!(rig.pids("test.gain").len(), 2);
    apply(&mut s, vec![set("7", 3.)]);
    check_blob_gain(&mut rt, 3.);
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    assert!(matches!(
        s.undo(&policy, false),
        Err(EngineServiceError::Command(
            float_core::CommandError::ConfirmationRequired { .. }
        ))
    ));
    s.transport().stop();
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    s.undo(&policy, false).unwrap();
    assert_eq!(read(&s), -9.);
    assert_eq!(rig.pids("test.gain").len(), 3);
}
fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }
}

/// Dropping an engine without `shutdown` must not leave its plug-in children behind.
#[test]
fn external_children_exit_when_the_engine_is_dropped() {
    for rt_outlives_service in [false, true] {
        let rig = Rig::new();
        let mut s = rig.service(audio(signal()), 128);
        apply(&mut s, vec![wet("clap:test.gain")]);
        let mut rt = start(&mut s);
        for _ in 0..6 {
            process(&mut rt, 128);
        }
        // Leaves a displaced graph the callback has not moved on from yet.
        apply(&mut s, vec![toggle(false)]);
        let pids = rig.pids("test.gain");
        assert!(pids.iter().any(|pid| alive(*pid)));
        if rt_outlives_service {
            drop(s);
            process(&mut rt, 128);
            drop(rt);
        } else {
            drop(rt);
            drop(s);
        }
        wait_for(|| !pids.iter().any(|pid| alive(*pid)));
    }
}

#[test]
fn external_history_live_first_key_timeout_replaces_only_once() {
    let rig = Rig::new();
    let now = Instant::now();
    let mut s = rig.service(seed_blob(&rig, "test.busy", &[42]), 128);
    let first = rig.pids("test.busy")[0];
    let record = std::fs::read_to_string(rig.dir.path().join(format!("{first}.shm"))).unwrap();
    eprintln!("timeout plus retry {:?}", now.elapsed());
    assert_eq!(read(&s), -9.);
    wait_for(|| !alive(first) && !std::path::Path::new(&record).exists());
    assert_eq!(rig.pids("test.busy").len(), 2);
    // Graph state lease is only acquired for published DSP. Exercise its
    // acquisition on the replacement and again during stopped retirement.
    let mut rt = start(&mut s);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    apply(&mut s, vec![set("7", 3.)]);
    for _ in 0..6 {
        process(&mut rt, 128);
    }
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    let before = s.project().clone();
    assert!(matches!(
        s.undo(&policy, false),
        Err(EngineServiceError::Command(
            float_core::CommandError::ConfirmationRequired { .. }
        ))
    ));
    assert_eq!(s.project(), &before);
    assert_eq!(read(&s), 3.);
    s.transport().stop();
    for _ in 0..5 {
        process(&mut rt, 128);
    }
    s.undo(&policy, false).unwrap();
    assert_eq!(read(&s), -9.);
    assert_eq!(rig.pids("test.busy").len(), 3);
}

#[test]
fn external_history_first_key_after_restore() {
    let rig = Rig::new();
    let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
    let before = s.project().tracks()[2].chain()[0].clone();
    assert_eq!(read(&s), -9.);
    apply(&mut s, vec![set("7", 3.)]);
    let mut rt = start(&mut s);
    check_blob_gain(&mut rt, 3.);
    assert_eq!(read(&s), 3.);
    s.transport().stop();
    for _ in 0..5 {
        process(&mut rt, 128);
    }
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    let pids = rig.pids("test.gain");
    s.undo(&policy, false).unwrap();
    assert_eq!(s.project().tracks()[2].chain()[0], before);
    assert_ne!(pids, rig.pids("test.gain"));
    assert_eq!(read(&s), -9.);
    process(&mut rt, 128);
    s.transport().play();
    check_blob_gain(&mut rt, -9.);
    s.transport().stop();
    for _ in 0..5 {
        process(&mut rt, 128);
    }
    s.redo(&policy, false).unwrap();
    assert_eq!(read(&s), 3.);
}
#[test]
fn external_history_reads_back_each_edit() {
    let rig = flush_rig();
    let mut s = rig.service(existing("test.flush"), 128);
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    apply(&mut s, vec![set("7", 1.)]);
    apply(&mut s, vec![set("7", 3.)]);
    assert_eq!(read(&s), 3.);
    s.undo(&policy, true).unwrap();
    assert_eq!(read(&s), 1.);
    s.redo(&policy, true).unwrap();
    assert_eq!(read(&s), 3.);
}
#[test]
fn external_enabled_save_preserves_slot() {
    preserve_slot(true);
}
fn preserve_slot(enabled: bool) {
    let rig = Rig::new();
    let dir = &rig.dir;
    let state = float_persist::store_plugin_state(dir.path(), &(-9f64).to_le_bytes()).unwrap();
    let (p, m) = existing("test.gain");
    let mut bus = CommandBus::new(p);
    let instance = iid(FIXTURE_INSTANCE);
    bus.apply_batch(
        Batch::new(
            "seed",
            vec![
                Command::LoadPluginPreset(float_core::LoadPluginPreset {
                    instance,
                    preset_ref: state.hash.clone(),
                    clear_parameter_overrides: false,
                }),
                Command::SetEffectParam(float_core::SetEffectParam {
                    instance,
                    param_id: "7".into(),
                    value: -6.,
                }),
            ],
        ),
        context(1),
    )
    .unwrap();
    let old = bus.project().clone();
    let effect = &old.tracks()[2].chain()[0];
    assert_eq!(effect.state_ref(), Some(&state));
    assert_eq!(effect.params().get("7"), Some(&-6.));
    let mut service = if enabled {
        rig.service((old.clone(), m), 128)
    } else {
        EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(old.clone()),
            m,
            128,
            dir.path(),
            vec![],
        )
        .unwrap()
    };
    let revision = service.revision();
    service.save_project(dir.path(), "test").unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(
        loaded.project().tracks()[2].chain(),
        old.tracks()[2].chain()
    );
    assert_eq!(service.revision(), revision);
    assert!(service.snapshot().history().is_empty());
    assert!(service.snapshot().redo_history().is_empty());
    if enabled {
        apply(&mut service, vec![set("7", 4.)]);
        service.save_project(dir.path(), "test").unwrap();
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        let edited = &loaded.project().tracks()[2].chain()[0];
        assert_eq!(edited.state_ref(), Some(&state));
        assert_eq!(edited.params().get("7"), Some(&4.));
    }
}
#[test]
fn defaults_and_unresolved_project() {
    let rig = Rig::new();
    let (p, m) = existing("test.gain");
    let mut off = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(p),
        m,
        64,
        rig.dir.path(),
        vec![],
    )
    .unwrap();
    let old = off.project().clone();
    let rev = off.revision();
    assert!(matches!(
        off.apply_batch(
            Batch::new("insert", vec![insert(DRY, 91, "clap:test.gain", 0)]),
            context(1)
        ),
        Err(EngineServiceError::ClapPluginNotHosted { .. })
    ));
    assert_eq!(off.revision(), rev);
    assert_eq!(off.project(), &old);
    for mut s in [off, rig.service(existing("missing"), 128)] {
        assert_eq!(
            s.snapshot().plugin_health()[0].reason.as_deref(),
            Some("plugin_instantiate_failed")
        );
        assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
        let mut rt = start(&mut s);
        let out = process(&mut rt, 128);
        assert!(peak(&out) > 0.);
        assert!(out.chunks_exact(2).all(|x| x[0] == x[1]));
    }
    assert!(rig.pids("test.gain").is_empty());
}
fn reject(s: &mut EngineService, commands: Vec<Command>) {
    let old = s.project().clone();
    let rev = s.revision();
    let batch = Batch::new("reject", commands);
    assert!(
        s.propose_batch(
            batch.clone(),
            ApplyContext::propose(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16)
            )
        )
        .is_err()
    );
    let err = s.apply_batch(batch, context(1)).unwrap_err();
    eprintln!("rejection {err}");
    assert_eq!(s.revision(), rev);
    assert_eq!(s.project(), &old);
}
#[test]
fn atomic_admission() {
    let rig = Rig::new();
    let mut s = rig.service(audio(signal()), 128);
    for bad in [
        "clap:missing",
        "clap:float.eq",
        "clap:test.wide",
        "clap:test.midi",
        "clap:test.nomain",
        "clap:test.synth",
    ] {
        reject(&mut s, vec![insert(DRY, 20, "clap:test.gain", 0), wet(bad)]);
    }
    for id in ["dev.floatdaw.self-eq", "dev.floatdaw.self-comp"] {
        assert!(
            float_plugin::resolve_clap_target_in(
                id,
                &rig.catalog.directories,
                &rig.catalog.cache_directory
            )
            .is_none()
        );
        reject(&mut s, vec![wet(&format!("clap:clap:{id}"))]);
    }
    reject(
        &mut s,
        vec![Command::ReplacePluginChain(
            float_core::ReplacePluginChain {
                track: TrackId::from_uuid(uid(WET)),
                plugin_ids: vec!["clap:test.gain".into(), "clap:test.wide".into()],
            },
        )],
    );
    apply(&mut s, vec![wet("clap:test.gain")]);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
}
#[test]
#[ignore = "run with FLOAT_PLUGIN_HOST pointing at a --no-default-features build"]
fn host_without_clap_child() {
    let rig = Rig::new();
    let mut s = rig.service(audio(signal()), 128);
    reject(
        &mut s,
        vec![
            insert(DRY, 20, "builtin:float.eq", 0),
            wet("clap:test.gain"),
        ],
    );
    assert!(rig.pids("test.gain").is_empty());
}
#[path = "external_clap/held_note.rs"]
mod held_note;
#[path = "external_clap/lane_release.rs"]
mod lane_release;
#[path = "external_clap/offline.rs"]
mod offline;
#[path = "external_clap/stateless.rs"]
mod stateless;

#[test]
fn synth_notes_and_role() {
    let rig = Rig::new();
    for n in [128, 64] {
        for on in [true, false] {
            let mut s = rig.service((midi_project(audio(signal()).0), PlaybackMedia::new()), n);
            apply(&mut s, vec![wet("clap:test.synth")]);
            reject(&mut s, vec![insert(WET, 72, "clap:test.synth", 1)]);
            reject(&mut s, vec![insert(WET, 73, "clap:test.gain", 0)]);
            if !on {
                apply(&mut s, vec![toggle(false)]);
            }
            assert!(
                s.plugin_bus_layout_snapshot().descriptors()[&iid(FIXTURE_INSTANCE)]
                    .inputs
                    .is_empty()
            );
            let mut rt = start(&mut s);
            let mut out = Vec::new();
            for _ in 0..(2048 / n) {
                out.extend(process(&mut rt, n));
            }
            out.extend(process(&mut rt, 31));
            eprintln!("synth n={n} enabled={on} peak={}", peak(&out));
            if on {
                assert!(peak(&out) > 0.1);
                assert_eq!(peak(&out[3072..]), 0.);
            } else {
                assert_eq!(peak(&out), 0.);
            }
            assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
        }
    }
}

fn impulses() -> Vec<f32> {
    (0..65536)
        .map(|i| if i % 4096 == 2048 { 0.25 } else { 0. })
        .collect()
}
fn measure(s: &EngineService, rt: &mut RtProcessor, n: usize, delay: usize, gain: f32) {
    let start = s.transport().position() as usize;
    let mut data = Vec::new();
    for _ in 0..4096 / n {
        data.extend(process(rt, n));
    }
    let expected = (2048 + 4096 + delay - start % 4096) % 4096;
    let arrival = |ch: usize| {
        data.chunks_exact(2)
            .enumerate()
            .filter(|(_, x)| x[ch].abs() > 1e-6)
            .map(|(i, x)| (i, x[ch]))
            .collect::<Vec<_>>()
    };
    let left = arrival(0);
    let right = arrival(1);
    let null = data
        .chunks_exact(2)
        .map(|x| (x[0] * gain - x[1]).abs())
        .fold(0., f32::max);
    eprintln!(
        "block={n} start={start} plan={delay} expected={expected} dry={left:?} wet={right:?} null={null}"
    );
    assert_eq!(left, vec![(expected, 0.25)]);
    assert_eq!(right, vec![(expected, 0.25 * gain)]);
    assert_eq!(null, 0.);
}
fn wait_for(mut condition: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < until, "condition timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn impulse_pdc_and_restart() {
    let rig = Rig::new();
    for n in [128usize, 64] {
        let mut s = rig.service(audio(impulses()), n);
        apply(&mut s, vec![wet("clap:test.delay")]);
        let mut rt = start(&mut s);
        for on in [true, false, true] {
            if s.transport().position() != 0 {
                apply(&mut s, vec![toggle(on)]);
            }
            let raw = s.snapshot().plugin_health()[0].raw_latency;
            eprintln!(
                "delay enabled={on} raw={raw} plan={}",
                plan(&s, FIXTURE_INSTANCE)
            );
            assert_eq!(raw, 37);
            assert_eq!(plan(&s, FIXTURE_INSTANCE), n as u32 + 37);
            measure(&s, &mut rt, n, n + 37, 1.);
        }
        process(&mut rt, 17);
        wait_for(|| s.snapshot().plugin_health()[0].latency_replan_required);
        assert!(s.replan_music_latency_if_needed().unwrap());
        assert_eq!(s.snapshot().plugin_health()[0].raw_latency, 13);
        assert_eq!(plan(&s, FIXTURE_INSTANCE), n as u32 + 13);
        measure(&s, &mut rt, n, n + 13, 1.);
        apply(&mut s, vec![insert(WET, 92, "clap:test.delay", 1)]);
        assert_eq!(plan(&s, 92), n as u32 + 37);
        measure(&s, &mut rt, n, 2 * n + 13 + 37, 1.);
        process(&mut rt, 31);
    }
}
#[test]
fn mixed_stage_order() {
    let rig = Rig::new();
    for plugin in ["vst3:dev.floatdaw.sandbox-gain-test", "builtin:float.eq"] {
        let mut s = rig.service(audio(impulses()), 128);
        apply(
            &mut s,
            vec![
                insert(WET, 801, plugin, 0),
                insert(WET, 802, "clap:test.gain", 1),
            ],
        );
        let chain = s.project().tracks()[2].chain();
        assert_eq!(chain[0].id(), iid(801));
        assert_eq!(chain[1].id(), iid(802));
        let mut rt = start(&mut s);
        let total = if plugin.starts_with("vst3:") {
            assert_eq!(plan(&s, 801), 128);
            256
        } else {
            128
        };
        assert_eq!(plan(&s, 802), 128);
        measure(&s, &mut rt, 128, total, 10f32.powf(-6. / 20.));
        #[cfg(debug_assertions)]
        if plugin.starts_with("vst3:") {
            let dispatch = float_engine::take_foreign_stage_execution_trace()
                .into_iter()
                .filter(|(id, _, _)| *id == iid(801) || *id == iid(802))
                .collect::<Vec<_>>();
            let expected = (0..4096)
                .step_by(128)
                .flat_map(|t| [(iid(801), t, 128), (iid(802), t, 128)])
                .collect::<Vec<_>>();
            assert_eq!(dispatch, expected);
        }
    }
}
#[test]
fn crash_isolated_and_retry() {
    let rig = Rig::new();
    let mut s = rig.service(audio(signal()), 128);
    apply(
        &mut s,
        vec![insert(DRY, 92, "clap:test.gain", 0), wet("clap:test.abort")],
    );
    let good = rig.pids("test.gain");
    let bad = rig.pids("test.abort");
    assert_eq!((good.len(), bad.len()), (1, 1));
    assert_ne!(good, bad);
    let mut rt = start(&mut s);
    process(&mut rt, 128);
    wait_for(|| {
        process(&mut rt, 128);
        health(&s, FIXTURE_INSTANCE) == PluginHealth::Crashed
    });
    assert_eq!(health(&s, 92), PluginHealth::Available);
    for enabled in [false, true] {
        apply(
            &mut s,
            vec![Command::SetEffectEnabled(SetEffectEnabled {
                instance: iid(92),
                enabled,
            })],
        );
        process(&mut rt, 128);
    }
    for _ in 0..20 {
        process(&mut rt, 128);
    }
    let out = process(&mut rt, 128);
    assert!(peak(&out) > 0.1);
    let gain = 10f32.powf(-6. / 20.);
    let pos = s.transport().position() as usize;
    eprintln!(
        "pos={pos} probes={:?} expected={:?} health={:?}",
        &out[..8],
        &signal()[pos - 256..pos - 252],
        s.snapshot().plugin_health()
    );
    assert!(
        out.chunks_exact(2)
            .zip(&signal()[pos - 256..pos - 128])
            .all(|(a, b)| (a[0] - b * gain).abs() < 1e-6)
    );
    assert_eq!(rig.pids("test.abort"), bad);
    s.reinstantiate_plugin(Some(iid(FIXTURE_INSTANCE))).unwrap();
    let retry = rig.pids("test.abort");
    eprintln!(
        "parent={} gain={good:?} aborted/retry={retry:?}",
        std::process::id()
    );
    assert_eq!(retry.len(), 2);
    assert_ne!(retry[0], retry[1]);
    assert_eq!(rig.pids("test.gain"), good);
    for _ in 0..20 {
        process(&mut rt, 128);
    }
    let out = process(&mut rt, 128);
    assert!(peak(&out) > 0.2);
    assert!(
        out.chunks_exact(2)
            .all(|x| (x[0] + x[1] * gain).abs() < 1e-6)
    );
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
}
#[test]
fn hang_and_single_miss() {
    let rig = Rig::new();
    for id in ["test.hang", "test.basic"] {
        let mut s = rig.service(audio(signal()), 128);
        apply(&mut s, vec![wet(&format!("clap:{id}"))]);
        let mut rt = start(&mut s);
        process(&mut rt, 127);
        let before = Instant::now();
        let out = process(&mut rt, 128);
        assert!(before.elapsed() < Duration::from_millis(250));
        assert!(peak(&out) > 0.);
        assert!(s.snapshot().plugin_health()[0].underruns > 0);
        if id == "test.hang" {
            wait_for(|| {
                process(&mut rt, 128);
                health(&s, FIXTURE_INSTANCE) == PluginHealth::BypassedUnhealthy
            });
        } else {
            std::thread::sleep(Duration::from_millis(210));
            for _ in 0..8 {
                process(&mut rt, 128);
            }
            assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
        }
        eprintln!("{id} {:?}", s.snapshot().plugin_health()[0]);
    }
}
#[test]
fn refused_start_identity() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.wide"), 128);
    let count = || rig.pids("test.wide").len();
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
    assert_eq!(count(), 1);
    s.set_plugin_block_frames(64).unwrap();
    assert_eq!(count(), 1);
    s.reinstantiate_plugin(Some(iid(FIXTURE_INSTANCE))).unwrap();
    assert_eq!(count(), 2);
    std::fs::OpenOptions::new()
        .write(true)
        .open(rig.dir.path().join("fixture.clap"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    rig.scan();
    s.set_plugin_block_frames(128).unwrap();
    assert_eq!(count(), 3);
}
