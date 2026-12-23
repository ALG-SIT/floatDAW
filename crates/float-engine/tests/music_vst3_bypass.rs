//! Music public Service bypass with a real protocol child (not a vendor plugin).
//!
//! The VST3 child is the `vst3_latency_fixture_child` example of
//! `float-plugin-sandbox`: it reports a raw READY latency and physically
//! delays stereo audio by the same amount. It is a deterministic protocol
//! fixture, not SDK or native plug-in qualification. Build it first and name
//! it explicitly. Set `FLOAT_TEST_FIXTURE_BACKEND=au` to exercise the same
//! assertions through AU admission (still a protocol child, not a native AU):
//!
//! ```sh
//! cargo build -p float-plugin-sandbox --features vst3-latency-fixture \
//!   --example vst3_latency_fixture_child
//! FLOAT_PLUGIN_HOST=<target>/debug/examples/vst3_latency_fixture_child \
//!   cargo test -p float-engine --test music_vst3_bypass -- --ignored
//! ```

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use float_core::{
    Actor, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, Db, InsertEffect, InstanceId, MediaAsset,
    MediaId, MediaStorageMode, MixerState, Pan, Project, ProjectId, ProjectMeta, SampleTime,
    SetEffectEnabled, SetEffectParam, StretchMode, TimeSignature, Timestamp, Track, TrackId,
    TrackKind, TrackMixState,
};
use float_engine::{AudioBackendAdapter, EngineService, NullBackend, PlaybackMedia, StreamRequest};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[path = "music_vst3_bypass/midi.rs"]
mod midi;
#[path = "music_vst3_bypass/paused.rs"]
mod paused;
#[path = "music_vst3_bypass/prime.rs"]
mod prime;
#[path = "music_vst3_bypass/receipt.rs"]
mod receipt;
#[path = "music_vst3_bypass/reset.rs"]
mod reset;
#[path = "music_vst3_bypass/topology.rs"]
mod topology;
#[path = "music_vst3_bypass/transport_change.rs"]
mod transport_change;

/// Manifest file read by the fixture child (`float-plugin-sandbox` feature
/// `vst3-latency-fixture`); this crate does not enable that feature.
const VST3_LATENCY_FIXTURE_MANIFEST: &str = "float-vst3-latency-fixture.txt";
const SAMPLE_RATE: u32 = 48_000;
const BLOCK: u32 = 128;
const MEDIA: u128 = 0x4113_0001;
const DRY: u128 = 0x4113_0002;
const WET: u128 = 0x4113_0003;
const FIXTURE_INSTANCE: u128 = 0x4113_0004;

static FIXTURE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The quiescence gate path is global to the process.
static GATE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

/// Confirms the production host discovery selects the fixture child.
fn use_fixture_host() -> std::sync::MutexGuard<'static, ()> {
    let guard = FIXTURE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(
        std::env::var_os("FLOAT_PLUGIN_HOST_PATH").is_none(),
        "FLOAT_PLUGIN_HOST_PATH would override the fixture host"
    );
    let host = PathBuf::from(std::env::var_os("FLOAT_PLUGIN_HOST").expect(
        "prerequisite: FLOAT_PLUGIN_HOST must name the built vst3_latency_fixture_child example",
    ));
    assert!(host.is_file(), "missing fixture child {}", host.display());
    assert_eq!(
        host.file_stem().and_then(|stem| stem.to_str()),
        Some("vst3_latency_fixture_child"),
        "FLOAT_PLUGIN_HOST must be the latency fixture, not the SDK helper"
    );
    guard
}

struct FixtureBundle(PathBuf);

impl FixtureBundle {
    fn new(manifest: &str) -> Self {
        let root = std::env::temp_dir().join(format!("float-t04-{}", Uuid::new_v4()));
        let bundle = root.join("latency-fixture.vst3");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join(VST3_LATENCY_FIXTURE_MANIFEST), manifest).unwrap();
        Self(bundle)
    }

    fn plugin_id(&self) -> String {
        // Exercise the same retained-stream contract through both native-format
        // admissions. The child is an owned protocol fixture, never a vendor AU.
        let backend = std::env::var("FLOAT_TEST_FIXTURE_BACKEND").unwrap_or_else(|_| "vst3".into());
        assert!(matches!(backend.as_str(), "vst3" | "au"));
        format!("{backend}:{}", self.0.display())
    }
}

impl Drop for FixtureBundle {
    fn drop(&mut self) {
        if let Some(root) = self.0.parent() {
            let _ = std::fs::remove_dir_all(root);
        }
    }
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

fn service(source: Vec<f32>) -> EngineService {
    mapped_service(source, |project| project)
}

fn mapped_service(source: Vec<f32>, map: impl FnOnce(Project) -> Project) -> EngineService {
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
    EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(map(project)),
        media,
        16,
        std::env::temp_dir(),
        vec![],
    )
    .unwrap()
}

fn insert_fixture(bundle: &FixtureBundle) -> Command {
    Command::InsertEffect(InsertEffect {
        track: TrackId::from_uuid(uid(WET)),
        instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
        plugin_id: bundle.plugin_id(),
        at: 0,
    })
}

/// Renders through the real NullBackend callback, leaving the child one
/// callback period per block as a device would.
fn render(service: &mut EngineService, blocks: usize) -> Vec<f32> {
    let transport = service.transport();
    transport.seek(0);
    transport.play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(
            StreamRequest::stereo(SAMPLE_RATE, BLOCK),
            rt.into_callback(),
        )
        .unwrap();
    let block_samples = BLOCK as usize * 2;
    let mut output = vec![0.0; blocks * block_samples];
    for block in output.chunks_mut(block_samples) {
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| stream.process_block(block).unwrap());
        assert_eq!(assert_no_alloc::violation_count(), 0);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(stream);
    output
}

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_vst3_effect_bypass_public_latency_and_history() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("37");
    let mut service = service(vec![0.25; 8192]);
    service
        .apply_batch(
            Batch::new("insert", vec![insert_fixture(&bundle)]),
            context(1),
        )
        .unwrap();
    assert_eq!(service.snapshot().plugin_health()[0].raw_latency, 37);
    service
        .apply_batch(
            Batch::new(
                "bypass",
                vec![Command::SetEffectEnabled(SetEffectEnabled {
                    instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
                    enabled: false,
                })],
            ),
            context(2),
        )
        .expect("Music must admit stereo VST3 effect bypass");
    let output = render(&mut service, 8);
    let first = output.chunks_exact(2).position(|f| f[1] != 0.0);
    assert_eq!(first, Some(37 + BLOCK as usize));
}

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_foreign_bypass_long_latency_complete_pcm() {
    let _host = use_fixture_host();
    let latency = 4113usize;
    let bundle = FixtureBundle::new(&latency.to_string());
    let source: Vec<f32> = (0..32768).map(|i| (i % 197 + 1) as f32 / 1024.0).collect();
    for enabled in [true, false] {
        let mut service = service(source.clone());
        service
            .apply_batch(
                Batch::new(
                    "long latency",
                    vec![insert_fixture(&bundle), gain(0.5), enable(enabled)],
                ),
                context(1),
            )
            .unwrap();
        assert_eq!(
            service.snapshot().plugin_health()[0].raw_latency as usize,
            latency
        );
        let output = render(&mut service, 64);
        for (frame_index, frame) in output.chunks_exact(2).enumerate() {
            let dry = frame_index
                .checked_sub(latency + BLOCK as usize)
                .map_or(0.0, |i| source[i]);
            assert!(
                (frame[0] - dry).abs() < 1e-6,
                "dry frame={frame_index}: {frame:?}"
            );
            assert!(
                (frame[1] - dry * if enabled { 0.5 } else { 1.0 }).abs() < 1e-6,
                "wet enabled={enabled} frame={frame_index}: {frame:?}"
            );
        }
        service.shutdown().unwrap();
    }
}

fn enable(enabled: bool) -> Command {
    Command::SetEffectEnabled(SetEffectEnabled {
        instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
        enabled,
    })
}

fn gain(value: f64) -> Command {
    Command::SetEffectParam(SetEffectParam {
        instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
        param_id: "gain".into(),
        value,
    })
}

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_vst3_continuous_wet_bypass_and_undo_redo_pcm() {
    let _host = use_fixture_host();
    for latency in [0, 37, 257] {
        let bundle = FixtureBundle::new(&latency.to_string());
        let source: Vec<f32> = (0..32768).map(|i| (i % 197 + 1) as f32 / 1024.0).collect();
        let mut service = service(source.clone());
        service
            .apply_batch(
                Batch::new("insert gain", vec![insert_fixture(&bundle), gain(0.5)]),
                context(1),
            )
            .unwrap();
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
        for step in 0..5 {
            match step {
                1 => {
                    service
                        .apply_batch(Batch::new("bypass", vec![enable(false)]), context(2))
                        .unwrap();
                }
                2 => {
                    service.undo(&policy, false).unwrap();
                }
                3 => {
                    service.redo(&policy, false).unwrap();
                    service
                        .apply_batch(
                            Batch::new("parameter while bypassed", vec![gain(0.25)]),
                            context(4),
                        )
                        .unwrap();
                }
                4 => {
                    service
                        .apply_batch(Batch::new("resume", vec![enable(true)]), context(3))
                        .unwrap();
                }
                _ => {}
            }
            let enabled = step % 2 == 0;
            assert_eq!(service.project().tracks()[2].chain()[0].enabled(), enabled);
            for block in 0..16 {
                let position = service.transport().position() as usize;
                let mut output = [0.0; BLOCK as usize * 2];
                assert_no_alloc::reset_violation_count();
                assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
                assert_eq!(assert_no_alloc::violation_count(), 0);
                assert!(output.iter().all(|s| s.is_finite()));
                // Adoption's bounded quiescence and de-click are not steady PCM.
                // Distinct source samples discriminate stale FIFO and early/doubled PDC.
                if block >= 12 {
                    let status = service.activation_status();
                    assert_eq!(
                        status.callback_active_generation,
                        Some(status.published_generation),
                        "{status:?}"
                    );
                    for (offset, frame) in output.chunks_exact(2).enumerate() {
                        let content = position + offset - latency - BLOCK as usize;
                        assert!(
                            (frame[0] - source[content]).abs() < 1e-6,
                            "dry PDC step={step} block={block} offset={offset}: {frame:?}"
                        );
                        let expected = source[content]
                            * if enabled {
                                if step == 4 { 0.25 } else { 0.5 }
                            } else {
                                1.0
                            };
                        assert!(
                            (frame[1] - expected).abs() < 1e-6,
                            "wet step={step} block={block} offset={offset}: {frame:?}, expected {expected}"
                        );
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_vst3_bypass_save_shutdown_disk_reopen() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("37");
    let dir = tempfile::tempdir().unwrap();
    let source = vec![0.25; 8192];
    let mut service = service(source.clone());
    service
        .apply_batch(
            Batch::new("insert", vec![insert_fixture(&bundle), gain(0.5)]),
            context(1),
        )
        .unwrap();
    service
        .apply_batch(Batch::new("bypass", vec![enable(false)]), context(2))
        .unwrap();
    let before = render(&mut service, 8);
    service.transport().stop();
    let media_path = dir.path().join("media/proxy/t04.wav");
    std::fs::create_dir_all(media_path.parent().unwrap()).unwrap();
    let mut writer = hound::WavWriter::create(
        &media_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in source {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    let saved = service.save_project(dir.path(), "vst3-bypass").unwrap();
    assert!(!saved.plugin_state_capture_deferred);
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    let persisted = service.project().tracks()[2].chain()[0].clone();
    assert!(!persisted.enabled());
    assert!(
        persisted.state_ref().is_some(),
        "opaque child state must be captured"
    );
    service.shutdown().unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(loaded.project().tracks()[2].chain()[0], persisted);
    let media = PlaybackMedia::from([(
        MediaId::from_uuid(uid(MEDIA)),
        float_media::load_resident_wav_buffer(media_path).unwrap(),
    )]);
    let mut reopened = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(loaded.project().clone()),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    assert_eq!(reopened.snapshot().plugin_health()[0].raw_latency, 37);
    assert_eq!(render(&mut reopened, 8), before);
    reopened
        .apply_batch(Batch::new("resume", vec![enable(true)]), context(3))
        .unwrap();
    let active = reopened.render_current(0, 1024).unwrap().samples;
    for frame in active.chunks_exact(2).skip(37 + BLOCK as usize) {
        assert!((frame[0] - 0.25).abs() < 1e-6);
        assert!((frame[1] - 0.125).abs() < 1e-6);
    }
    reopened.shutdown().unwrap();
}

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_vst3_unsupported_batch_is_atomic() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("37");
    let mut service = service(vec![0.25; 8192]);
    service
        .apply_batch(
            Batch::new("insert", vec![insert_fixture(&bundle), gain(0.5)]),
            context(1),
        )
        .unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    for _ in 0..16 {
        rt.process(&mut [0.0; BLOCK as usize * 2]);
        std::thread::sleep(Duration::from_millis(20));
    }
    let project = service.project().clone();
    let status = service.activation_status();
    let revision = service.snapshot().revision();
    for plugin in ["clap:dev.floatdaw.self-eq", "au:unsupported-fixture"] {
        let position = service.transport().position();
        let result = service.apply_batch(
            Batch::new(
                "atomic rejection",
                vec![
                    enable(false),
                    Command::InsertEffect(InsertEffect {
                        track: TrackId::from_uuid(uid(WET)),
                        instance: InstanceId::from_uuid(uid(0x4113_1111)),
                        plugin_id: plugin.into(),
                        at: 1,
                    }),
                ],
            ),
            context(2),
        );
        assert!(result.is_err(), "{result:?}");
        assert_eq!(service.project(), &project);
        assert_eq!(service.snapshot().revision(), revision);
        assert_eq!(service.activation_status(), status);
        assert_eq!(service.transport().position(), position);
        let mut output = [0.0; BLOCK as usize * 2];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        for frame in output.chunks_exact(2) {
            assert_eq!(frame, &[0.25, 0.125], "rejection changed live DSP");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    service.undo(&policy, false).unwrap();
    assert!(
        service.project().tracks()[2].chain().is_empty(),
        "rejected batch must not enter history"
    );
    service.redo(&policy, false).unwrap();
    assert_eq!(service.project(), &project);
}
