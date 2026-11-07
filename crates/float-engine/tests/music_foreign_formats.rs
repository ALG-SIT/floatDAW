//! Music AU main-stereo IPC protocol qualification, not native AU qualification.
//!
//! The owned `vst3_latency_fixture_child` example also accepts the production
//! AU tenant startup grammar. It reports a raw READY latency and physically
//! delays stereo audio by that amount; no native AU code is loaded. Build
//! it first and select it explicitly:
//!
//! ```sh
//! cargo build -p float-plugin-sandbox --features vst3-latency-fixture \
//!   --example vst3_latency_fixture_child
//! FLOAT_PLUGIN_HOST=<target>/debug/examples/vst3_latency_fixture_child \
//!   cargo test -p float-engine --test music_foreign_formats -- --ignored
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use float_core::{
    Actor, AddTrack, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent,
    ClipFades, ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, Db, InsertEffect,
    InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState, Pan, Project, ProjectId,
    ProjectMeta, SampleTime, StretchMode, TimeSignature, Timestamp, Track, TrackId, TrackKind,
    TrackMixState,
};
use float_engine::{
    AudioBackendAdapter, EngineService, EngineServiceError, GraphCompileError, NullBackend,
    PlaybackMedia, StreamRequest,
};
use float_media::MediaBuffer;
use uuid::Uuid;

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
        format!("au:{}", self.0.display())
    }

    fn path(&self) -> &Path {
        &self.0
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

fn service(source: Vec<f32>, project_dir: &Path) -> EngineService {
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
            panned_track(DRY, "dry", -1.0, len),
            panned_track(WET, "wet", 1.0, len),
            Track::new(
                TrackId::from_uuid(uid(0x4113_0099)),
                TrackKind::Master,
                "Master",
            ),
        ],
        MixerState::with_sends(Some(TrackId::from_uuid(uid(0x4113_0099))), vec![]),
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
        CommandBus::new(project),
        media,
        16,
        project_dir,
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
        assert_no_alloc::assert_no_alloc(|| stream.process_block(block).unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(stream);
    output
}

#[test]
#[ignore = "requires FLOAT_PLUGIN_HOST=<vst3_latency_fixture_child>; see module docs"]
fn music_foreign_cycle_public_loop_wet_matches_dry_pdc() {
    let _host = use_fixture_host();
    // An unaligned raw latency makes wet distinguishable from the dry fallback
    // pushed when a receipt is missing: the fallback is aligned by the 128-frame
    // transport block only, the correct wet by 37 + 128 frames.
    let bundle = FixtureBundle::new("37");
    let source = (0..4096).map(|n| (n + 1) as f32 / 4096.0).collect();
    let mut service = service(source, bundle.path());
    service
        .apply_batch(
            Batch::new(
                "native cycle",
                vec![
                    insert_fixture(&bundle),
                    Command::SetLoopRegion(float_core::SetLoopRegion {
                        enabled: true,
                        start_sample: 460,
                        end_sample: 537,
                    }),
                ],
            ),
            context(1),
        )
        .expect("a supported native cycle must be admitted with its insert");
    assert!(service.project().loop_region().enabled());
    let pcm = render(&mut service, 24);
    let frames = pcm.as_chunks::<2>().0;
    assert!(
        frames
            .iter()
            .all(|frame| frame.iter().all(|v| v.is_finite()))
    );
    // Both tracks pass the same master de-click gain, so dry PDC (left) and the
    // owned cross-process protocol output (right) must be bit-identical at every
    // physical frame, through every 77-frame wrap and 128-frame callback.
    let first = frames.iter().position(|frame| frame[0] != 0.0);
    assert!(first.is_some(), "dry PDC must become audible");
    for (physical, frame) in frames.iter().enumerate() {
        assert_eq!(
            frame[0], frame[1],
            "wet/dry PDC mismatch at physical frame {physical}"
        );
    }
    // Negative control: the comparison discriminates a 37-frame misalignment
    // (dry fallback) because the looped signal changes within 37 frames.
    let start = first.unwrap();
    assert!(
        (start + 37..frames.len()).any(|p| frames[p][0] != frames[p - 37][0]),
        "the oracle must distinguish raw-latency alignment"
    );
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires FLOAT_PLUGIN_HOST=<vst3_latency_fixture_child>; see module docs"]
fn music_au_protocol_aligns_raw_4113_latency_exactly() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("4113");
    let mut service = service(vec![1.0, 0.0, 0.0, 0.0], bundle.path());
    service
        .apply_batch(
            Batch::new("insert 4113 fixture", vec![insert_fixture(&bundle)]),
            context(1),
        )
        .unwrap();
    let health = service.snapshot().plugin_health().to_vec();
    assert_eq!(
        health.len(),
        1,
        "fixture must be live, not bypassed: {health:?}"
    );
    assert_eq!(
        health[0].instance_id,
        InstanceId::from_uuid(uid(FIXTURE_INSTANCE))
    );
    assert_eq!(health[0].raw_latency, 4113);

    let rendered = render(&mut service, 4113 / BLOCK as usize + 8);
    let frames = rendered.as_chunks::<2>().0;
    let dry = frames.iter().position(|frame| frame[0] != 0.0);
    let wet = frames.iter().position(|frame| frame[1] != 0.0);
    // Physical: 4113 plug-in samples plus one transport block.
    assert_eq!(wet, Some(4113 + BLOCK as usize), "wet impulse position");
    assert_eq!(
        dry, wet,
        "PDC must delay the dry track by the full raw latency"
    );
    // Full oracle: both impulses land on one frame and every other frame of
    // both channels is exactly silent.
    let aligned = 4113 + BLOCK as usize;
    assert!(frames.len() > aligned);
    for (index, frame) in frames.iter().enumerate() {
        let want = if index == aligned {
            [1.0, 1.0]
        } else {
            [0.0, 0.0]
        };
        assert_eq!(*frame, want, "frame {index}");
    }
    assert!(
        !health[0].latency_clamped,
        "a representable 4113-sample latency must not be reported as clamped"
    );
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires FLOAT_PLUGIN_HOST=<vst3_latency_fixture_child>; see module docs"]
fn music_au_protocol_rejects_unrepresentable_latency_atomically() {
    let _host = use_fixture_host();
    // 70000 samples exceed the 65536-frame PDC delay capacity.
    let bundle = FixtureBundle::new("70000");
    let mut service = service(vec![0.25; 200_000], bundle.path());
    // One committed edit so the history the rejection must preserve is non-empty.
    service
        .apply_batch(
            Batch::new(
                "rename",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track: TrackId::from_uuid(uid(DRY)),
                    name: "dry source".into(),
                })],
            ),
            context(1),
        )
        .unwrap();
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 256), rt.into_callback())
        .unwrap();
    let mut reference = [0.0_f32; 512];
    for _ in 0..8 {
        stream.process_block(&mut reference).unwrap();
    }
    assert!(reference.iter().all(|sample| sample.abs() > 0.01));
    let before = service.snapshot();
    let revision = service.revision();
    let generation = before.graph_generation();
    let history = before.history().len();
    let project = service.project().clone();

    let added = TrackId::from_uuid(uid(0x4113_0010));
    let error = service
        .apply_batch(
            Batch::new(
                "insert unrepresentable fixture",
                vec![
                    Command::AddTrack(AddTrack {
                        id: added,
                        kind: TrackKind::Audio,
                        name: "added".into(),
                    }),
                    insert_fixture(&bundle),
                ],
            ),
            context(2),
        )
        .expect_err("an unrepresentable raw latency must reject the whole batch");
    match error {
        EngineServiceError::Graph(GraphCompileError::PdcCapacityExceeded {
            required_frames,
            capacity_frames,
        }) => {
            assert_eq!(capacity_frames, 65_536);
            assert!(required_frames >= 70_000, "required={required_frames}");
        }
        EngineServiceError::Graph(GraphCompileError::UnsupportedProfile {
            feature: "semantic latency",
            ..
        }) => {}
        other => panic!("expected explicit semantic latency capacity rejection, got {other:?}"),
    }
    assert_eq!(service.revision(), revision);
    assert_eq!(service.project(), &project);
    let after = service.snapshot();
    assert_eq!(after.graph_generation(), generation);
    assert_eq!(after.history().len(), history);
    assert!(after.plugin_health().is_empty());

    let mut output = [0.0_f32; 512];
    stream.process_block(&mut output).unwrap();
    assert_eq!(
        output, reference,
        "the published graph keeps playing unchanged"
    );
    drop(stream);
    assert!(bundle.path().is_dir());
    service.shutdown().unwrap();
}
