//! 0.2.0 default-engine compatibility: projects that Legacy opens must open and
//! render identically under the Music profile, without any Legacy fallback.
//!
//! Each case builds the same project twice, once per engine, drives the real
//! transport through `NullBackend` callbacks (including loop wraps inside a
//! callback), and compares PCM bit-for-bit.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{
    Actor, ApplyContext, AudioClipContent, AutomationLane, AutomationLaneId, AutomationPoint,
    AutomationTarget, AutomationTimebase, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, CurveShape, Db, EffectInstance, InstanceId,
    LoopRegion, MediaAsset, MediaId, MediaStorageMode, MixerState, PluginBackendKind,
    PluginBusPort, PluginId, Project, ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode,
    TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{
    AudioBackendAdapter, EngineService, GraphCompiler, NullBackend, PlaybackMedia, StreamRequest,
};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;
const BLOCK: u32 = 128;
const MASTER: u128 = 0x0200_0099;
const MEDIA: u128 = 0x0200_0001;
const MEDIA_B: u128 = 0x0200_0002;

static SANDBOX_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn uid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn track_id(n: u128) -> TrackId {
    TrackId::from_uuid(uid(n))
}

fn instance(n: u128) -> InstanceId {
    InstanceId::from_uuid(uid(n))
}

fn context(n: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(n),
        CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
    )
}

fn audio_clip(id: u128, media: u128, start: i64, len: i64, source_len: i64, looped: bool) -> Clip {
    let mut audio = AudioClipContent::new(
        MediaId::from_uuid(uid(media)),
        SampleTime::new(0).unwrap(),
        source_len,
        StretchMode::None,
    )
    .unwrap();
    audio.looped = looped;
    Clip::new(
        ClipId::from_uuid(uid(id)),
        ClipPlacement::Absolute {
            start: SampleTime::new(start).unwrap(),
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(audio),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn audio_track(id: u128, clips: Vec<Clip>, chain: Vec<EffectInstance>) -> Track {
    Track::from_parts(
        track_id(id),
        TrackKind::Audio,
        format!("track-{id:x}"),
        clips,
        chain,
        Vec::new(),
        TrackMixState::default(),
    )
}

fn effect(id: u128, backend: PluginBackendKind, plugin: &str) -> EffectInstance {
    EffectInstance::new(
        instance(id),
        PluginId {
            backend,
            id: plugin.to_owned(),
        },
        format!("slot-{id:x}"),
        0,
    )
}

fn project(tracks: Vec<Track>, sends: Vec<SendRoute>, loop_region: LoopRegion) -> Project {
    project_with_master_chain(tracks, sends, loop_region, Vec::new())
}

fn project_with_master_chain(
    mut tracks: Vec<Track>,
    sends: Vec<SendRoute>,
    loop_region: LoopRegion,
    master_chain: Vec<EffectInstance>,
) -> Project {
    tracks.push(Track::from_parts(
        track_id(MASTER),
        TrackKind::Master,
        "Master",
        Vec::new(),
        master_chain,
        Vec::new(),
        TrackMixState::default(),
    ));
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uid(0x0200_00ff)),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let pool = [MEDIA, MEDIA_B]
        .into_iter()
        .map(|id| {
            MediaAsset::new(
                MediaId::from_uuid(uid(id)),
                None,
                format!("media/proxy/{id:x}.wav"),
                format!("hash-{id:x}"),
                MediaStorageMode::CopiedOriginal,
            )
        })
        .collect();
    Project::with_project_state(
        meta,
        tracks,
        MixerState::with_sends(Some(track_id(MASTER)), sends),
        pool,
        Vec::new(),
        Vec::new(),
        loop_region,
    )
    .unwrap()
}

fn ramp(len: usize, scale: f32) -> Vec<f32> {
    (0..len)
        .map(|n| scale * ((n % 97) as f32 + 1.0) / 97.0 * if n % 2 == 0 { 1.0 } else { -0.5 })
        .collect()
}

fn media() -> PlaybackMedia {
    PlaybackMedia::from([
        (
            MediaId::from_uuid(uid(MEDIA)),
            MediaBuffer::new(Arc::<[f32]>::from(ramp(301, 0.5)), 1, SAMPLE_RATE).unwrap(),
        ),
        (
            MediaId::from_uuid(uid(MEDIA_B)),
            MediaBuffer::new(Arc::<[f32]>::from(ramp(4_096, 0.25)), 1, SAMPLE_RATE).unwrap(),
        ),
    ])
}

#[derive(Clone, Copy, Debug)]
enum Engine {
    Legacy,
    Music,
}

fn service(project: Project, engine: Engine, dir: &Path) -> EngineService {
    let bus = CommandBus::new(project);
    match engine {
        Engine::Legacy => EngineService::new_with_plugin_exclusions(bus, media(), 16, dir, vec![]),
        Engine::Music => {
            EngineService::new_music_making_with_plugin_exclusions(bus, media(), 16, dir, vec![])
        }
    }
    .unwrap_or_else(|error| panic!("{engine:?} must open the project: {error:?}"))
}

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
    }
    output
}

fn assert_bit_exact(music: &[f32], legacy: &[f32]) {
    assert_eq!(music.len(), legacy.len());
    assert!(
        legacy.iter().any(|sample| *sample != 0.0),
        "the Legacy reference must be audible"
    );
    for (index, (music, legacy)) in music.iter().zip(legacy).enumerate() {
        assert_eq!(
            music.to_bits(),
            legacy.to_bits(),
            "frame {} channel {} differs: music={music:?} legacy={legacy:?}",
            index / 2,
            index % 2
        );
    }
}

fn temp_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// Opens the project under both engines, optionally applies the same batch,
/// and compares the rendered PCM.
fn assert_music_matches_legacy(project: Project, edit: Option<Vec<Command>>, blocks: usize) {
    let dir = temp_dir();
    let mut renders = Vec::new();
    for engine in [Engine::Legacy, Engine::Music] {
        let mut service = service(project.clone(), engine, dir.path());
        if let Some(commands) = &edit {
            service
                .apply_batch(Batch::new("compat edit", commands.clone()), context(1))
                .unwrap_or_else(|error| panic!("{engine:?} must admit the edit: {error:?}"));
        }
        renders.push(render(&mut service, blocks));
    }
    assert_bit_exact(&renders[1], &renders[0]);
}

// ---------------------------------------------------------------------------
// Class 1: looped Audio clips with the transport loop region.
// ---------------------------------------------------------------------------

/// A 301-sample source repeats across a 4000-sample clip; the cycle wraps at an
/// odd, non-block-aligned boundary, so wraps land inside callbacks and inside
/// clip repetitions.
#[test]
fn looped_audio_clip_inside_cycle_matches_legacy() {
    let project = project(
        vec![
            audio_track(
                0x10,
                vec![audio_clip(0x110, MEDIA, 37, 4_000, 301, true)],
                Vec::new(),
            ),
            audio_track(
                0x11,
                vec![audio_clip(0x111, MEDIA_B, 0, 4_096, 4_096, false)],
                Vec::new(),
            ),
        ],
        Vec::new(),
        LoopRegion::new(true, 211, 1_419).unwrap(),
    );
    assert_music_matches_legacy(project, None, 48);
}

/// A looped clip under a PDC-latent built-in effect keeps Legacy alignment
/// across wraps.
#[test]
fn looped_audio_clip_with_latent_builtin_in_cycle_matches_legacy() {
    let mut limiter = effect(0x120, PluginBackendKind::BuiltIn, "float.limiter");
    limiter.set_param("lookahead_ms".to_owned(), 2.0);
    limiter.set_param("ceiling_db".to_owned(), 0.0);
    let project = project(
        vec![
            audio_track(
                0x12,
                vec![audio_clip(0x112, MEDIA, 0, 4_000, 301, true)],
                vec![limiter],
            ),
            audio_track(
                0x13,
                vec![audio_clip(0x113, MEDIA_B, 0, 4_096, 4_096, false)],
                Vec::new(),
            ),
        ],
        Vec::new(),
        LoopRegion::new(true, 300, 1_501).unwrap(),
    );
    assert_music_matches_legacy(project, None, 48);
}

/// Nine tracks select Music's parallel track renderer; looped clips under a
/// cycle must still match the serial Legacy mix.
#[test]
fn looped_audio_clips_in_cycle_on_parallel_music_path_match_legacy() {
    let tracks = (0..9)
        .map(|index| {
            audio_track(
                0x40 + index,
                vec![audio_clip(
                    0x140 + index,
                    if index % 2 == 0 { MEDIA } else { MEDIA_B },
                    (index * 13) as i64,
                    3_500,
                    if index % 2 == 0 { 301 } else { 997 },
                    true,
                )],
                Vec::new(),
            )
        })
        .collect();
    let project = project(
        tracks,
        Vec::new(),
        LoopRegion::new(true, 97, 1_201).unwrap(),
    );
    assert_music_matches_legacy(project, None, 48);
}

/// Editing must be admitted in both directions: enabling the cycle while a
/// clip is looped, and setting a clip looped while the cycle is on.
#[test]
fn enabling_cycle_and_setting_clip_looped_are_admitted_by_music() {
    let looped_first = project(
        vec![audio_track(
            0x14,
            vec![audio_clip(0x114, MEDIA, 0, 3_000, 301, true)],
            Vec::new(),
        )],
        Vec::new(),
        LoopRegion::default(),
    );
    assert_music_matches_legacy(
        looped_first,
        Some(vec![Command::SetLoopRegion(float_core::SetLoopRegion {
            enabled: true,
            start_sample: 123,
            end_sample: 1_000,
        })]),
        40,
    );

    let cycle_first = project(
        vec![audio_track(
            0x15,
            vec![audio_clip(0x115, MEDIA, 0, 3_000, 301, false)],
            Vec::new(),
        )],
        Vec::new(),
        LoopRegion::new(true, 123, 1_000).unwrap(),
    );
    assert_music_matches_legacy(
        cycle_first,
        Some(vec![Command::SetClipLoop(float_core::SetClipLoop {
            clip: ClipId::from_uuid(uid(0x115)),
            looped: true,
        })]),
        40,
    );
}

// ---------------------------------------------------------------------------
// Class 2: CLAP processors outside the retained self-CLAP chain.
// ---------------------------------------------------------------------------

/// An external CLAP effect that Legacy cannot host degrades to a warned
/// passthrough. Music must open the song (also with a cycle, automation and
/// a bypassed descriptor) and render the same audio.
#[test]
fn external_clap_descriptors_open_and_match_legacy() {
    let external = effect(0x130, PluginBackendKind::Clap, "com.example.vendor-reverb");
    let bypassed = effect(0x131, PluginBackendKind::Clap, "com.example.vendor-delay");
    let mut gain = effect(0x132, PluginBackendKind::BuiltIn, "float.eq");
    gain.set_param("low_gain_db".to_owned(), -6.0);
    let lane = plugin_lane(
        0x133,
        0x130,
        "com.example.vendor-reverb",
        &[(0, 0.0), (2_000, 1.0)],
    );
    let track = Track::from_parts(
        track_id(0x16),
        TrackKind::Audio,
        "external clap",
        vec![audio_clip(0x116, MEDIA, 0, 4_000, 301, true)],
        vec![external, bypassed, gain],
        vec![lane],
        TrackMixState::default(),
    );
    for loop_region in [
        LoopRegion::default(),
        LoopRegion::new(true, 211, 1_419).unwrap(),
    ] {
        let project = project(vec![track.clone()], Vec::new(), loop_region);
        assert_music_matches_legacy(
            project,
            Some(vec![Command::SetEffectEnabled(
                float_core::SetEffectEnabled {
                    instance: instance(0x131),
                    enabled: false,
                },
            )]),
            48,
        );
    }
}

/// Builds a persisted plugin automation lane the way a saved song stores it.
fn plugin_lane(id: u128, target: u128, plugin: &str, points: &[(i64, f64)]) -> AutomationLane {
    let lane = AutomationLane::new(
        AutomationLaneId::from_uuid(uid(id)),
        AutomationTarget::Plugin {
            instance_id: instance(target),
            stable_slot_id: format!("slot-{target:x}"),
            plugin_id: PluginId {
                backend: PluginBackendKind::Clap,
                id: plugin.to_owned(),
            },
            param_id: "mix".to_owned(),
        },
        AutomationTimebase::AbsoluteSample,
    );
    let mut value = serde_json::to_value(&lane).unwrap();
    value["points"] = serde_json::Value::Array(
        points
            .iter()
            .map(|(at, point)| {
                serde_json::to_value(AutomationPoint {
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(*at).unwrap(),
                    },
                    value: *point,
                    curve: CurveShape::Linear,
                })
                .unwrap()
            })
            .collect(),
    );
    serde_json::from_value(value).unwrap()
}

/// The compiled Music graph reports the same degrade warning as Legacy rather
/// than silently dropping the processor.
#[test]
fn external_clap_reports_legacy_degrade_warning_under_music() {
    let project = project(
        vec![audio_track(
            0x17,
            vec![audio_clip(0x117, MEDIA, 0, 1_000, 301, false)],
            vec![effect(
                0x140,
                PluginBackendKind::Clap,
                "com.example.vendor-eq",
            )],
        )],
        Vec::new(),
        LoopRegion::default(),
    );
    let legacy = GraphCompiler::new().compile(&project, &media(), 1).unwrap();
    let music = GraphCompiler::new()
        .with_semantic_music_making_profile()
        .compile(&project, &media(), 1)
        .expect("Music must open a song with an external CLAP effect");
    assert!(!legacy.warnings().is_empty());
    assert_eq!(music.warnings(), legacy.warnings());
}

// ---------------------------------------------------------------------------
// Class 3: plugin port routes (sidechain / auxiliary sends).
// ---------------------------------------------------------------------------

/// A sidechain send to a processor that cannot load is dropped with Legacy's
/// `plugin_bus_route_unavailable` warning; the song must still open.
#[test]
fn unavailable_port_route_opens_and_matches_legacy() {
    let project = project(
        vec![
            audio_track(
                0x18,
                vec![audio_clip(0x118, MEDIA_B, 0, 4_096, 4_096, false)],
                Vec::new(),
            ),
            audio_track(
                0x19,
                vec![audio_clip(0x119, MEDIA, 0, 3_000, 301, true)],
                vec![effect(0x150, PluginBackendKind::Clap, "com.example.ducker")],
            ),
        ],
        vec![SendRoute {
            source: track_id(0x18),
            destination: track_id(0x19),
            gain: Db::UNITY,
            enabled: true,
            pre_fader: true,
            source_output: None,
            destination_input: Some(PluginBusPort {
                instance: instance(0x150),
                bus: 1,
            }),
        }],
        LoopRegion::default(),
    );
    assert_music_matches_legacy(project, None, 40);
}

fn plugin_host() -> Option<PathBuf> {
    let file_name = format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX);
    let mut path = std::env::current_exe().ok()?;
    while path
        .file_name()
        .is_some_and(|name| name != "debug" && name != "release")
    {
        path.pop();
    }
    let path = path.join(file_name);
    path.is_file().then_some(path)
}

/// Real sidechain and auxiliary-output port routes through sandboxed
/// multibus processors: Music must reproduce Legacy's PCM and PDC exactly.
#[test]
fn sandboxed_sidechain_and_aux_routes_match_legacy() {
    let _guard = SANDBOX_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(
        plugin_host().is_some(),
        "float-plugin-host must be built next to the test binary"
    );
    let multibus = "dev.floatdaw.sandbox-multibus-test";
    let mut limiter = effect(0x163, PluginBackendKind::BuiltIn, "float.limiter");
    limiter.set_param("lookahead_ms".to_owned(), 1.0);
    limiter.set_param("ceiling_db".to_owned(), 0.0);
    let project = project(
        vec![
            audio_track(
                0x1a,
                vec![audio_clip(0x11a, MEDIA_B, 0, 4_096, 4_096, false)],
                vec![effect(0x160, PluginBackendKind::Vst3, multibus)],
            ),
            audio_track(
                0x1b,
                vec![audio_clip(0x11b, MEDIA, 0, 3_000, 301, false)],
                vec![limiter, effect(0x161, PluginBackendKind::Vst3, multibus)],
            ),
            Track::new(track_id(0x1c), TrackKind::Bus, "aux return"),
        ],
        vec![
            // Aux output of A into B's sidechain input, after B's latent limiter.
            SendRoute {
                source: track_id(0x1a),
                destination: track_id(0x1b),
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort {
                    instance: instance(0x160),
                    bus: 1,
                }),
                destination_input: Some(PluginBusPort {
                    instance: instance(0x161),
                    bus: 1,
                }),
            },
            // Aux output of A into a bus track's ordinary input.
            SendRoute {
                source: track_id(0x1a),
                destination: track_id(0x1c),
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort {
                    instance: instance(0x160),
                    bus: 1,
                }),
                destination_input: None,
            },
        ],
        LoopRegion::default(),
    );
    let mut renders = Vec::new();
    for music in [false, true] {
        let compiler = GraphCompiler::new();
        let compiler = if music {
            compiler.with_semantic_music_making_profile()
        } else {
            compiler
        };
        let graph = compiler
            .compile(&project, &media(), 1)
            .unwrap_or_else(|error| panic!("music={music} must compile: {error:?}"));
        let mut pcm = vec![0.0_f32; 2_048 * 2];
        for (block, chunk) in pcm.chunks_mut(BLOCK as usize * 2).enumerate() {
            graph.render_offline_block(block as u64 * u64::from(BLOCK), chunk);
        }
        renders.push(pcm);
    }
    assert_bit_exact(&renders[1], &renders[0]);
}

/// Sandboxed VST3 effects on an Audio track and on the Master chain: Music
/// must plan PDC and render the master stage exactly as Legacy does.
#[test]
fn sandboxed_track_and_master_chain_match_legacy() {
    let _guard = SANDBOX_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(plugin_host().is_some());
    let multibus = "dev.floatdaw.sandbox-multibus-test";
    let project = project_with_master_chain(
        vec![
            audio_track(
                0x1e,
                vec![audio_clip(0x11e, MEDIA_B, 0, 4_096, 4_096, false)],
                vec![effect(0x171, PluginBackendKind::Vst3, multibus)],
            ),
            audio_track(
                0x1f,
                vec![audio_clip(0x11f, MEDIA, 0, 3_000, 301, false)],
                vec![],
            ),
        ],
        vec![],
        LoopRegion::default(),
        vec![effect(0x172, PluginBackendKind::Vst3, multibus)],
    );
    let dir = temp_dir();
    let mut realtime = Vec::new();
    for engine in [Engine::Legacy, Engine::Music] {
        let mut service = service(project.clone(), engine, dir.path());
        realtime.push(render(&mut service, 64));
    }
    let onset = |pcm: &[f32]| pcm.iter().position(|v| *v != 0.0).map(|i| i / 2);
    eprintln!(
        "realtime onset legacy={:?} music={:?}",
        onset(&realtime[0]),
        onset(&realtime[1])
    );
    assert_bit_exact(&realtime[1], &realtime[0]);
}
