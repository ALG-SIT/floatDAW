//! Multibus live-graph acceptance tests (0089 multibus contract).
//!
//! Acceptance tests for explicit plugin bus routing, deterministic multibus/gain
//! sandbox tenants, block-size independent rendering, PDC alignment, degrade,
//! exactly-once execution, cycle detection, and allocation gates.

#![allow(unexpected_cfgs)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState, Pan,
    PluginBackendKind, PluginBusPort, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
    SendRoute, StretchMode, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{
    DisabledPluginBackends, EngineService, GraphCompileError, GraphCompiler, PlaybackMedia,
};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;
static SANDBOX_CHILD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn sandbox_child_test_guard() -> std::sync::MutexGuard<'static, ()> {
    SANDBOX_CHILD_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Asserts that `float-plugin-host` binary exists and returns its path.
/// Tests that rely on foreign sandbox children must never succeed silently if
/// the host binary is missing.
fn assert_host_binary_exists() -> PathBuf {
    if let Ok(path) = std::env::var("FLOAT_PLUGIN_HOST") {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "FLOAT_PLUGIN_HOST is set to {}, but the file does not exist",
            path.display()
        );
        return path;
    }
    let file_name = format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX);
    let mut candidates = Vec::new();
    if let Ok(mut path) = std::env::current_exe() {
        while path
            .file_name()
            .is_some_and(|name| name != "debug" && name != "release")
        {
            path.pop();
        }
        candidates.push(path.join(&file_name));
    }
    if let Ok(cargo_target) = std::env::var("CARGO_TARGET_DIR") {
        candidates.push(PathBuf::from(&cargo_target).join("debug").join(&file_name));
        candidates.push(
            PathBuf::from(&cargo_target)
                .join("release")
                .join(&file_name),
        );
    }
    candidates.push(PathBuf::from("target/debug").join(&file_name));
    candidates.push(PathBuf::from("target/release").join(&file_name));
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.join("../..");
    candidates.push(workspace_root.join("target/debug").join(&file_name));
    candidates.push(workspace_root.join("target/release").join(&file_name));
    candidates.push(workspace_root.join("target/wt-0089/debug").join(&file_name));
    candidates.push(
        workspace_root
            .join("target/wt-0089/release")
            .join(&file_name),
    );

    for path in &candidates {
        if path.is_file() {
            return path.clone();
        }
    }
    panic!(
        "float-plugin-host binary not found in candidates: {:?}. Ensure float-plugin-host is built before running tests.",
        candidates
    );
}

fn project_id(value: u128) -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(value))
}

fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(value))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(Uuid::from_u128(value))
}

fn instance_id(value: u128) -> InstanceId {
    InstanceId::from_uuid(Uuid::from_u128(value))
}

fn media_asset(id: MediaId) -> MediaAsset {
    MediaAsset::new(
        id,
        None,
        format!("media/proxy/{}.wav", id.as_uuid()),
        format!("hash-{}", id.as_uuid()),
        MediaStorageMode::CopiedOriginal,
    )
}

fn audio_clip(id: u128, media: MediaId, timeline_start: i64, source_start: i64, len: i64) -> Clip {
    Clip::new(
        clip_id(id),
        ClipPlacement::Absolute {
            start: SampleTime::new(timeline_start).unwrap(),
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media,
                SampleTime::new(source_start).unwrap(),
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

fn build_project(tracks: Vec<Track>, media: &[MediaId]) -> Project {
    build_project_with_mixer(tracks, MixerState::default(), media)
}

fn build_project_with_mixer(tracks: Vec<Track>, mixer: MixerState, media: &[MediaId]) -> Project {
    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(1),
        SAMPLE_RATE,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        tracks,
        mixer,
        media.iter().copied().map(media_asset).collect(),
    )
    .unwrap()
}

fn media_map(entries: &[(MediaId, u16, &[f32])]) -> PlaybackMedia {
    entries
        .iter()
        .map(|(id, channels, samples)| {
            (
                *id,
                MediaBuffer::new(Arc::<[f32]>::from(*samples), *channels, SAMPLE_RATE).unwrap(),
            )
        })
        .collect::<HashMap<_, _>>()
}

fn assert_samples_bit_exact(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "sample slice lengths differ");
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "sample {index} differs: actual={actual:?}, expected={expected:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Test 1: 直列チェーン (Serial Chain)
// ---------------------------------------------------------------------------
/// 証明: 1トラック内の複数外部プラグイン（gain-test × 2）と built-in（`test.latency`）の
/// 混在直列チェーンにおいて、2個目以降の外部インスタンスも順序通りに処理され、
/// 各段のゲインの積と総レイテンシで正確に出力されることを証明する。
///
/// 期待値の導出:
/// - 入力: 128フレームの定数 0.5 (ステレオ: 各フレーム [0.5, 0.5])
/// - 外部 1: gain-test (gain=0.5, delay=0) -> レイテンシ L1 = 128
/// - 内蔵 2: test.latency (latency_samples=16, gain=1.0) -> レイテンシ L_builtin = 16
/// - 外部 3: gain-test (gain=0.25, delay=0) -> レイテンシ L2 = 128
/// - 総レイテンシ: L_total = 128 + 16 + 128 = 272 サンプル
/// - 総ゲイン: G_total = 0.5 * 1.0 * 0.25 = 0.125
/// - 出力:
///   0..272 サンプル: 0.0
///   272..400 サンプル (128フレーム): 0.5 * 0.125 = 0.0625
///   400 サンプル以降: 0.0
#[test]
fn serial_chain_processes_multiple_foreign_and_builtin_instances() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_001);
    let source = [0.5_f32; 128]; // mono 128 frames

    let inst1 = instance_id(89_002);
    let mut eff1 = EffectInstance::new(
        inst1,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "gain-1",
        0,
    );
    eff1.set_param("gain".to_owned(), 0.5);

    let inst2 = instance_id(89_003);
    let eff2 = EffectInstance::new(
        inst2,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "test.latency".to_owned(),
        },
        "latency-builtin",
        16,
    );

    let inst3 = instance_id(89_004);
    let mut eff3 = EffectInstance::new(
        inst3,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "gain-2",
        0,
    );
    eff3.set_param("gain".to_owned(), 0.25);

    let track = Track::from_parts(
        track_id(89_001),
        TrackKind::Audio,
        "Serial Chain Track",
        vec![audio_clip(89_001, media, 0, 0, 128)],
        vec![eff1, eff2, eff3],
        Vec::new(),
        TrackMixState::default(),
    );

    let project = build_project(vec![track], &[media]);
    let playback = media_map(&[(media, 1, &source)]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();

    let total_frames = 512;
    let mut rendered = vec![0.0_f32; total_frames * 2];
    graph.render_offline_block(0, &mut rendered);

    // 期待値バッファの構築
    let mut expected = vec![0.0_f32; total_frames * 2];
    let latency = 272; // 128 + 16 + 128
    let expected_gain = 0.5_f32 * 1.0_f32 * 0.25_f32; // 0.125
    let expected_sample = 0.5_f32 * expected_gain; // 0.0625

    for frame in latency..(latency + 128) {
        expected[frame * 2] = expected_sample;
        expected[frame * 2 + 1] = expected_sample;
    }

    assert_samples_bit_exact(&rendered, &expected);
}

// ---------------------------------------------------------------------------
// Test 2: ブロック長非依存 (Block Size Independence)
// ---------------------------------------------------------------------------
/// 証明: 同一プロジェクトを `render_offline_block` で異なるブロック長列
/// {128 連続}, {64 連続}, {100, 28 交互} でレンダリングした際、
/// すべての出力サンプル列が完全にビット一致することを証明する。
///
/// 期待値の導出:
/// 契約 §2 より、外部インスタンスは L フレームの事前充填 FIFO を持ち、呼び出し毎に
/// output_frames を push、frames を pop するため、任意のブロック長分割列で同一の出力列になる。
#[test]
fn block_size_independent_rendering_with_default_max_block_frames() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_010);
    // ランプ信号で各フレームをユニークにする (128フレーム)
    let source: Vec<f32> = (0..128).map(|i| (i as f32 + 1.0) / 128.0).collect();

    let inst = instance_id(89_011);
    let mut eff = EffectInstance::new(
        inst,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "gain-tenant",
        0,
    );
    eff.set_param("gain".to_owned(), 0.5);

    let track = Track::from_parts(
        track_id(89_010),
        TrackKind::Audio,
        "Variable Block Track",
        vec![audio_clip(89_010, media, 0, 0, 128)],
        vec![eff],
        Vec::new(),
        TrackMixState::default(),
    );

    let project = build_project(vec![track], &[media]);
    let playback = media_map(&[(media, 1, &source)]);

    let total_frames = 512;

    // パターン 1: 128 連続 (128 * 4)
    let graph1 = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    let mut out1 = vec![0.0_f32; total_frames * 2];
    for chunk in 0..4 {
        let frame_offset = (chunk * 128) as u64;
        let start = chunk * 128 * 2;
        let end = (chunk + 1) * 128 * 2;
        graph1.render_offline_block(frame_offset, &mut out1[start..end]);
    }

    // パターン 2: 64 連続 (64 * 8)
    let graph2 = GraphCompiler::new()
        .compile(&project, &playback, 2)
        .unwrap();
    let mut out2 = vec![0.0_f32; total_frames * 2];
    for chunk in 0..8 {
        let frame_offset = (chunk * 64) as u64;
        let start = chunk * 64 * 2;
        let end = (chunk + 1) * 64 * 2;
        graph2.render_offline_block(frame_offset, &mut out2[start..end]);
    }

    // パターン 3: 100, 28 交互 (100, 28, 100, 28, 100, 28, 100, 28 = 512)
    let graph3 = GraphCompiler::new()
        .compile(&project, &playback, 3)
        .unwrap();
    let mut out3 = vec![0.0_f32; total_frames * 2];
    let block_sizes = [100, 28, 100, 28, 100, 28, 100, 28];
    let mut current_frame = 0;
    for &block_frames in &block_sizes {
        let start = current_frame * 2;
        let end = (current_frame + block_frames) * 2;
        graph3.render_offline_block(current_frame as u64, &mut out3[start..end]);
        current_frame += block_frames;
    }

    // Equality alone would also hold for three silent renders.
    let mut expected = vec![0.0_f32; total_frames * 2];
    for (frame, value) in source.iter().enumerate() {
        expected[(128 + frame) * 2] = value * 0.5;
        expected[(128 + frame) * 2 + 1] = value * 0.5;
    }
    assert_samples_bit_exact(&out1, &expected);
    assert_samples_bit_exact(&out1, &out2);
    assert_samples_bit_exact(&out1, &out3);
}

// ---------------------------------------------------------------------------
// Test 2B: ブロック長非依存 (未実装 API `with_max_block_frames` を使用するテスト)
// ---------------------------------------------------------------------------
/// 契約未実装 API `GraphCompiler::with_max_block_frames` を呼び出すテスト。
mod contract_api_with_max_block_frames {
    use super::*;

    /// 証明: `with_max_block_frames(256)` を指定したプロジェクトで、
    /// {256 連続} と {256, 128, 64, 32, 32 混在} のレンダリング出力列が完全ビット一致し、
    /// ブロック長 256 の後半 128 フレームが無音にならないことを明示的に assert する。
    #[test]
    fn block_size_independent_rendering_with_max_block_frames_256() {
        let _guard = sandbox_child_test_guard();
        let _host = assert_host_binary_exists();

        let media = media_id(89_020);
        let source: Vec<f32> = (0..256).map(|i| (i as f32 + 1.0) / 256.0).collect();

        let inst = instance_id(89_021);
        let mut eff = EffectInstance::new(
            inst,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".to_owned(),
            },
            "gain-256",
            0,
        );
        eff.set_param("gain".to_owned(), 0.5);

        let track = Track::from_parts(
            track_id(89_020),
            TrackKind::Audio,
            "256 Block Track",
            vec![audio_clip(89_020, media, 0, 0, 256)],
            vec![eff],
            Vec::new(),
            TrackMixState::default(),
        );

        let project = build_project(vec![track], &[media]);
        let playback = media_map(&[(media, 1, &source)]);

        let total_frames = 512;

        // 256 連続 (256 * 2)
        let graph256 = GraphCompiler::new()
            .with_max_block_frames(256)
            .compile(&project, &playback, 1)
            .unwrap();
        let mut out256 = vec![0.0_f32; total_frames * 2];
        for chunk in 0..2 {
            let frame_offset = (chunk * 256) as u64;
            let start = chunk * 256 * 2;
            let end = (chunk + 1) * 256 * 2;
            graph256.render_offline_block(frame_offset, &mut out256[start..end]);
        }

        // with_max_block_frames(256) makes the transport latency 256 frames, so the
        // 256-frame source must appear whole at frames 256..512, scaled by 0.5.
        // The old engine truncated each call to 128 frames and silenced the rest.
        let mut expected = vec![0.0_f32; total_frames * 2];
        for (frame, value) in source.iter().enumerate() {
            expected[(256 + frame) * 2] = value * 0.5;
            expected[(256 + frame) * 2 + 1] = value * 0.5;
        }
        assert_samples_bit_exact(&out256, &expected);

        // 混在パターン: 256, 128, 64, 32, 32 = 512
        let graph_mixed = GraphCompiler::new()
            .with_max_block_frames(256)
            .compile(&project, &playback, 2)
            .unwrap();
        let mut out_mixed = vec![0.0_f32; total_frames * 2];
        let block_sizes = [256, 128, 64, 32, 32];
        let mut current_frame = 0;
        for &block_frames in &block_sizes {
            let start = current_frame * 2;
            let end = (current_frame + block_frames) * 2;
            graph_mixed.render_offline_block(current_frame as u64, &mut out_mixed[start..end]);
            current_frame += block_frames;
        }

        assert_samples_bit_exact(&out256, &out_mixed);
    }
}

// ---------------------------------------------------------------------------
// Test 3: PDC 整列 (PDC Alignment)
// ---------------------------------------------------------------------------
/// 証明: 外部インスタンス付きトラック（gain-test, child_delay=32 → レイテンシ 160）と
/// dry トラックに同一タイミング (t=0) でインパルスを入力した際、
/// マスター出力で両者のインパルスが完全に同じサンプル位置 (t=160) に出現することを証明する。
///
/// 期待値の導出:
/// - Dry トラック (Left, pan=-1.0): エフェクトなし
/// - Wet トラック (Right, pan=1.0): gain-test (child_delay=32, block_frames=128) -> レイテンシ 160
/// - PDC により、マスター出力で Dry 側にも 160 サンプルの遅延が挿入される。
/// - マスター出力の Left ピーク位置 == Right ピーク位置 == 160。
#[test]
fn pdc_aligns_foreign_instance_track_and_dry_track() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_030);
    let mut impulse = vec![0.0_f32; 64];
    impulse[0] = 1.0;

    let dry_track = Track::from_parts(
        track_id(89_031),
        TrackKind::Audio,
        "Dry Track",
        vec![audio_clip(89_031, media, 0, 0, 64)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(-1.0).unwrap(),
            ..TrackMixState::default()
        },
    );

    let wet_inst = instance_id(89_032);
    let mut wet_eff = EffectInstance::new(
        wet_inst,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "gain-delayed",
        32, // child delay 32 -> latency = 128 + 32 = 160
    );
    wet_eff.set_param("gain".to_owned(), 1.0);

    let wet_track = Track::from_parts(
        track_id(89_032),
        TrackKind::Audio,
        "Wet Track",
        vec![audio_clip(89_032, media, 0, 0, 64)],
        vec![wet_eff],
        Vec::new(),
        TrackMixState {
            pan: Pan::new(1.0).unwrap(),
            ..TrackMixState::default()
        },
    );

    let project = build_project(vec![dry_track, wet_track], &[media]);
    let playback = media_map(&[(media, 1, &impulse)]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();

    let total_frames = 256;
    let mut rendered = vec![0.0_f32; total_frames * 2];
    graph.render_offline_block(0, &mut rendered);

    let left_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[0] == 1.0);
    let right_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[1] == 1.0);

    assert_eq!(
        left_peak,
        Some(160),
        "dry track impulse was not aligned to latency 160 by PDC"
    );
    assert_eq!(
        right_peak,
        Some(160),
        "wet track impulse did not appear at expected latency 160"
    );
}

// ---------------------------------------------------------------------------
// Test 4: aux → sidechain
// ---------------------------------------------------------------------------
/// 証明: トラック A の multibus tenant MA の aux 出力 (Bus 1, mono) から
/// トラック B の multibus tenant MB の sidechain 入力 (Bus 1, stereo) へのルーティングにおいて:
/// 1. MB の Main 出力 = B_in + 2 * (3 * A_in.left を mono->stereo) が契約の PDC 通りに整列すること。
/// 2. A の aux は route 以外でマスターに混ざらないこと (A_main + B_main = Master)。
///
/// 期待値の導出:
/// - multibus tenant 契約 (§1):
///   - Main 出力 = main_in + 2 * side_in
///   - Aux 出力 = 3 * main_in.left (mono)
/// - トラック A: 入力 A_in (ランプ信号 [0.1, 0.2, ...]), MA 挿入 (latency L_A = 128)
///   - MA Main 出力 = A_in (sidechain 入力なし)
///   - MA Aux 出力 = 3 * A_in.left (mono)
/// - トラック B: 入力 B_in (定数 0.05), MB 挿入 (latency L_B = 128)
///   - Send A->B: source_output={MA, bus 1}, destination_input={MB, bus 1}, gain 0dB (1.0), enabled=true
///   - MB sidechain 入力: mono->stereo 展開により L=R=3*A_in.left
///   - MB Main 出力 = B_in + 2 * (3 * A_in.left) = B_in + 6 * A_in.left
/// - マスター出力: Track A Main 出力 + Track B Main 出力 = A_in + B_in + 6 * A_in.left
///   (A の Aux 出力はマスターに混ざらない)
#[test]
fn aux_output_routes_to_sidechain_input_with_pdc() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media_a = media_id(89_040);
    let media_b = media_id(89_041);
    let source_a: Vec<f32> = (0..128).map(|i| (i as f32 + 1.0) / 128.0).collect();
    let source_b = vec![0.05_f32; 128];

    let inst_ma = instance_id(89_042);
    let eff_ma = EffectInstance::new(
        inst_ma,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "multibus-ma",
        0,
    );

    let inst_mb = instance_id(89_043);
    let eff_mb = EffectInstance::new(
        inst_mb,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "multibus-mb",
        0,
    );

    let track_a_id = track_id(89_040);
    let track_b_id = track_id(89_041);

    let track_a = Track::from_parts(
        track_a_id,
        TrackKind::Audio,
        "Track A (Source)",
        vec![audio_clip(89_040, media_a, 0, 0, 128)],
        vec![eff_ma],
        Vec::new(),
        TrackMixState::default(),
    );

    let track_b = Track::from_parts(
        track_b_id,
        TrackKind::Audio,
        "Track B (Sidechain Dest)",
        vec![audio_clip(89_041, media_b, 0, 0, 128)],
        vec![eff_mb],
        Vec::new(),
        TrackMixState::default(),
    );

    let mixer = MixerState::with_sends(
        None,
        vec![SendRoute {
            source: track_a_id,
            destination: track_b_id,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: Some(PluginBusPort {
                instance: inst_ma,
                bus: 1, // Aux mono
            }),
            destination_input: Some(PluginBusPort {
                instance: inst_mb,
                bus: 1, // Sidechain stereo
            }),
        }],
    );

    let project = build_project_with_mixer(vec![track_a, track_b], mixer, &[media_a, media_b]);
    let playback = media_map(&[(media_a, 1, &source_a), (media_b, 1, &source_b)]);

    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();

    let total_frames = 512;
    let mut rendered = vec![0.0_f32; total_frames * 2];
    graph.render_offline_block(0, &mut rendered);

    // 期待値計算（契約 §2 PDC 改訂版）:
    // A は route 送り元なので入力 lag 0 のまま。aux のタップ lag = 0 + 128 = 128。
    // B の sidechain 挿入点は MB の直前（prefix 0）なので B の入力 lag = 128、出力 lag = 256。
    // 共通出力 lag M = 256。A の公開出力は 256 - 128 = 128 だけ遅延、route 遅延は 0。
    // よってマスターは M = 256 サンプル遅れで整列する。
    // 各フレーム n (0 <= n < 128):
    //   A_main[n] = source_a[n]
    //   B_main[n] = source_b[n] + 2.0 * (3.0 * source_a[n]) = 0.05 + 6.0 * source_a[n]
    //   master[n] = A_main[n] + B_main[n] = source_a[n] + 0.05 + 6.0 * source_a[n] = 0.05 + 7.0 * source_a[n]
    // A の Aux 出力 (3 * source_a) はマスターに余計に混ざらない。
    let mut expected = vec![0.0_f32; total_frames * 2];
    let latency = 256;
    for (frame, &a_val) in source_a.iter().enumerate().take(128) {
        let out_frame = latency + frame;
        let b_val = source_b[frame];
        let master_val = a_val + (b_val + 2.0 * (3.0 * a_val));
        expected[out_frame * 2] = master_val;
        expected[out_frame * 2 + 1] = master_val;
    }

    assert_samples_bit_exact(&rendered, &expected);
}

// ---------------------------------------------------------------------------
// Test 5A: source_output のみ (MA aux → Bus トラックの通常入力)
// ---------------------------------------------------------------------------
/// 証明: `source_output = Some(port)` かつ `destination_input = None` のルーティングにおいて、
/// MA の aux 出力（Bus 1, mono）が宛先 Bus トラックの通常入力へ加算されることを証明する。
///
/// 期待値の導出:
/// - Track A (with MA): 入力 A_in。
/// - Bus Track: エフェクトなし。
/// - Send: source=Track A, dest=Bus Track, source_output=Some(MA, 1), destination_input=None.
/// - Bus Track の出力に MA Aux 出力 (3 * A_in.left を mono->stereo 展開) と通常Sendが現れる。
/// - Master 出力 = Track A Main 出力 (A_in) + Bus Track 出力 (4 * A_in) = 5 * A_in.
#[test]
fn port_route_and_ordinary_send_keep_legacy_alignment_together() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_050);
    let source: Vec<f32> = (0..128).map(|i| (i as f32 + 1.0) / 128.0).collect();

    let inst_ma = instance_id(89_051);
    let eff_ma = EffectInstance::new(
        inst_ma,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "multibus-ma",
        0,
    );

    let track_a_id = track_id(89_050);
    let bus_track_id = track_id(89_051);
    let latency_reference_id = track_id(89_052);
    let mut latency_reference_fx = EffectInstance::new(
        instance_id(89_052),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".to_owned(),
        },
        "latency-reference",
        0,
    );
    latency_reference_fx.set_param("lookahead_ms".to_owned(), 10.0);
    latency_reference_fx.set_param("ceiling_db".to_owned(), 0.0);

    let track_a = Track::from_parts(
        track_a_id,
        TrackKind::Audio,
        "Track A",
        vec![audio_clip(89_050, media, 0, 0, 128)],
        vec![eff_ma],
        Vec::new(),
        TrackMixState::default(),
    );

    let bus_track = Track::new(bus_track_id, TrackKind::Bus, "Bus Track");
    let latency_reference = Track::from_parts(
        latency_reference_id,
        TrackKind::Audio,
        "Muted latency reference",
        Vec::new(),
        vec![latency_reference_fx],
        Vec::new(),
        TrackMixState {
            mute: true,
            ..TrackMixState::default()
        },
    );

    let mixer = MixerState::with_sends(
        None,
        vec![
            SendRoute {
                source: track_a_id,
                destination: bus_track_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort {
                    instance: inst_ma,
                    bus: 1, // Aux mono
                }),
                destination_input: None, // Bus track standard input
            },
            SendRoute {
                source: track_a_id,
                destination: bus_track_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            },
        ],
    );

    let project =
        build_project_with_mixer(vec![track_a, bus_track, latency_reference], mixer, &[media]);
    let playback = media_map(&[(media, 1, &source)]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();

    let total_frames = 1_024;
    let mut rendered = vec![0.0_f32; total_frames * 2];
    graph.render_offline_block(0, &mut rendered);

    // 期待値:
    // A_main = source (遅延 480。muted latency referenceで整列)
    // Bus_track = MA aux 3 * source + ordinary Send = 4 * source (遅延 480)
    // Master = A_main + Bus_track = 5 * source
    let mut expected = vec![0.0_f32; total_frames * 2];
    let latency = 480;
    for (frame, &s_val) in source.iter().enumerate().take(128) {
        let out_frame = latency + frame;
        let val = 5.0 * s_val;
        expected[out_frame * 2] = val;
        expected[out_frame * 2 + 1] = val;
    }

    assert_samples_bit_exact(&rendered, &expected);
}

// ---------------------------------------------------------------------------
// Test 5B: destination_input のみ (Track 出力 → MB sidechain、pre_fader true/false)
// ---------------------------------------------------------------------------
/// 証明: `source_output = None` かつ `destination_input = Some(port)` のルーティングにおいて:
/// - `pre_fader = true` は送り元トラックの fader / mute の影響を受けず sidechain に届く。
/// - `pre_fader = false` は送り元トラックの fader / mute の影響を受ける (mute 時は届かない)。
///
/// 期待値の導出:
/// - Track A: 入力 A_in, mute = true.
/// - Track B: 入力 B_in (0.0), MB 挿入.
/// - Case 1 (pre_fader = true): Track A が mute でも sidechain に A_in が届き、MB 出力は 2 * A_in.
/// - Case 2 (pre_fader = false): Track A が mute なので sidechain には何も届かず、MB 出力は 0.0.
#[test]
fn destination_input_only_respects_pre_and_post_fader() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_060);
    let source: Vec<f32> = (0..128).map(|i| (i as f32 + 1.0) / 128.0).collect();

    let inst_mb = instance_id(89_061);
    let eff_mb = EffectInstance::new(
        inst_mb,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "multibus-mb",
        0,
    );

    let track_a_id = track_id(89_060);
    let track_b_id = track_id(89_061);

    // Case 1: pre_fader = true (mute されていても届く)
    {
        let track_a = Track::from_parts(
            track_a_id,
            TrackKind::Audio,
            "Track A Muted",
            vec![audio_clip(89_060, media, 0, 0, 128)],
            Vec::new(),
            Vec::new(),
            TrackMixState {
                mute: true,
                ..TrackMixState::default()
            },
        );

        let track_b = Track::from_parts(
            track_b_id,
            TrackKind::Audio,
            "Track B MB",
            Vec::new(),
            vec![eff_mb.clone()],
            Vec::new(),
            TrackMixState::default(),
        );

        let mixer = MixerState::with_sends(
            None,
            vec![SendRoute {
                source: track_a_id,
                destination: track_b_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: true, // pre_fader bypasses mute
                source_output: None,
                destination_input: Some(PluginBusPort {
                    instance: inst_mb,
                    bus: 1, // Sidechain stereo
                }),
            }],
        );

        let project = build_project_with_mixer(vec![track_a, track_b], mixer, &[media]);
        let playback = media_map(&[(media, 1, &source)]);
        let graph = GraphCompiler::new()
            .compile(&project, &playback, 1)
            .unwrap();

        let mut rendered = vec![0.0_f32; 512 * 2];
        graph.render_offline_block(0, &mut rendered);

        // pre_fader=true: sidechain に A_in が届くため、MB main_out = 0 + 2 * A_in = 2 * A_in
        let mut expected = vec![0.0_f32; 512 * 2];
        let latency = 128;
        for (frame, &s_val) in source.iter().enumerate().take(128) {
            let out_frame = latency + frame;
            let val = 2.0 * s_val;
            expected[out_frame * 2] = val;
            expected[out_frame * 2 + 1] = val;
        }
        assert_samples_bit_exact(&rendered, &expected);
    }

    // Case 2: pre_fader = false (mute されているため届かない)
    {
        let track_a = Track::from_parts(
            track_a_id,
            TrackKind::Audio,
            "Track A Muted",
            vec![audio_clip(89_060, media, 0, 0, 128)],
            Vec::new(),
            Vec::new(),
            TrackMixState {
                mute: true,
                ..TrackMixState::default()
            },
        );

        let track_b = Track::from_parts(
            track_b_id,
            TrackKind::Audio,
            "Track B MB",
            Vec::new(),
            vec![eff_mb],
            Vec::new(),
            TrackMixState::default(),
        );

        let mixer = MixerState::with_sends(
            None,
            vec![SendRoute {
                source: track_a_id,
                destination: track_b_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false, // post_fader is silenced by mute
                source_output: None,
                destination_input: Some(PluginBusPort {
                    instance: inst_mb,
                    bus: 1, // Sidechain stereo
                }),
            }],
        );

        let project = build_project_with_mixer(vec![track_a, track_b], mixer, &[media]);
        let playback = media_map(&[(media, 1, &source)]);
        let graph = GraphCompiler::new()
            .compile(&project, &playback, 2)
            .unwrap();

        let mut rendered = vec![0.0_f32; 512 * 2];
        graph.render_offline_block(0, &mut rendered);

        // post_fader=false かつ mute=true: sidechain は 0、Track A 出力も 0 なので全無音
        let expected = vec![0.0_f32; 512 * 2];
        assert_samples_bit_exact(&rendered, &expected);
    }
}

// ---------------------------------------------------------------------------
// Test 6: direct and return alignment with a stateful processor
// ---------------------------------------------------------------------------
/// Two direct impulses and their Bus return are aligned at t=160. This checks
/// the full output waveform; separate call-count coverage proves exactly-once.
#[test]
fn stateful_bus_return_aligns_with_direct_master_contributions() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_070);
    let mut impulse = vec![0.0_f32; 64];
    impulse[0] = 0.5;

    let track_1_id = track_id(89_071);
    let track_2_id = track_id(89_072);
    let bus_id = track_id(89_073);

    let track_1 = Track::from_parts(
        track_1_id,
        TrackKind::Audio,
        "Track 1",
        vec![audio_clip(89_071, media, 0, 0, 64)],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );

    let track_2 = Track::from_parts(
        track_2_id,
        TrackKind::Audio,
        "Track 2",
        vec![audio_clip(89_072, media, 0, 0, 64)],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );

    let bus_inst = instance_id(89_074);
    let mut bus_eff = EffectInstance::new(
        bus_inst,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "gain-delayed",
        32, // child delay 32 -> latency 128 + 32 = 160
    );
    bus_eff.set_param("gain".to_owned(), 1.0);

    let bus_track = Track::from_parts(
        bus_id,
        TrackKind::Bus,
        "Bus Track",
        Vec::new(),
        vec![bus_eff],
        Vec::new(),
        TrackMixState::default(),
    );

    let mixer = MixerState::with_sends(
        None,
        vec![
            SendRoute {
                source: track_1_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            },
            SendRoute {
                source: track_2_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            },
        ],
    );

    let project = build_project_with_mixer(vec![track_1, track_2, bus_track], mixer, &[media]);
    let playback = media_map(&[(media, 1, &impulse)]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();

    let total_frames = 256;
    let mut rendered = vec![0.0_f32; total_frames * 2];
    graph.render_offline_block(0, &mut rendered);

    let mut expected = vec![0.0_f32; total_frames * 2];
    expected[160 * 2] = 2.0;
    expected[160 * 2 + 1] = 2.0;
    assert_samples_bit_exact(&rendered, &expected);
}

// ---------------------------------------------------------------------------
// Test 7: degrade (プラグイン無効化時のグレースフル・デグレード)
// ---------------------------------------------------------------------------
/// 証明: `with_disabled_backends(DisabledPluginBackends { vst3: true, .. })` で
/// ポート route を含むプロジェクトをコンパイルした際、グラフ全体がコンパイルエラーにならず、
/// 警告 `plugin_bus_route_unavailable` と `plugin_unavailable` が発行され、
/// 他の健全なトラック（Dry トラック等）は正常に音声を出力することを証明する。
#[test]
fn missing_backend_degrades_gracefully_without_compile_error() {
    let media = media_id(89_080);
    let mut impulse = vec![0.0_f32; 64];
    impulse[0] = 1.0;

    let inst = instance_id(89_081);
    let eff = EffectInstance::new(
        inst,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "multibus-to-degrade",
        0,
    );

    let track_a_id = track_id(89_080);
    let track_b_id = track_id(89_081);
    let dry_track_id = track_id(89_082);

    let track_a = Track::from_parts(
        track_a_id,
        TrackKind::Audio,
        "Track A (Disabled VST3)",
        Vec::new(),
        vec![eff],
        Vec::new(),
        TrackMixState::default(),
    );

    let track_b = Track::new(track_b_id, TrackKind::Bus, "Track B");

    let dry_track = Track::from_parts(
        dry_track_id,
        TrackKind::Audio,
        "Dry Track (Healthy)",
        vec![audio_clip(89_082, media, 0, 0, 64)],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );

    let mixer = MixerState::with_sends(
        None,
        vec![SendRoute {
            source: track_a_id,
            destination: track_b_id,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: Some(PluginBusPort {
                instance: inst,
                bus: 1,
            }),
            destination_input: None,
        }],
    );

    let project = build_project_with_mixer(vec![track_a, track_b, dry_track], mixer, &[media]);
    let playback = media_map(&[(media, 1, &impulse)]);

    let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends {
        vst3: true,
        ..DisabledPluginBackends::NONE
    });

    let graph = compiler.compile(&project, &playback, 1).unwrap();

    // 警告の検査: plugin_unavailable と plugin_bus_route_unavailable が出ていること
    let has_plugin_unavailable = graph
        .warnings()
        .iter()
        .any(|w| w.code == "plugin_unavailable" && w.instance_id == inst);
    let has_route_unavailable = graph
        .warnings()
        .iter()
        .any(|w| w.code == "plugin_bus_route_unavailable" && w.instance_id == inst);

    assert!(
        has_plugin_unavailable,
        "expected warning 'plugin_unavailable', found: {:?}",
        graph.warnings()
    );
    assert!(
        has_route_unavailable,
        "expected warning 'plugin_bus_route_unavailable', found: {:?}",
        graph.warnings()
    );

    // Dry トラックの音声が正しくレンダリングされること
    let mut rendered = vec![0.0_f32; 128 * 2];
    graph.render_offline_block(0, &mut rendered);
    assert_eq!(
        rendered[0], 1.0,
        "healthy dry track audio was lost during degrade"
    );
}

// ---------------------------------------------------------------------------
// Test 8: サイクル検出 (Routing Cycle Detection)
// ---------------------------------------------------------------------------
/// 証明: CommandBus 検証を経ずに Project を直接組み立てた場合、
/// ポート route を含むサイクルが存在すると `GraphCompiler::compile` が
/// `GraphCompileError::RoutingCycle` を返すことを証明する。
///
/// 構成:
/// Track A の MA aux -> Track B の MB sidechain、かつ
/// Track B の MB aux -> Track A の通常入力 (または sidechain)
/// により循環依存 (A -> B -> A) を形成。
#[test]
fn routing_cycle_detected_when_constructing_project_directly() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();
    let inst_a = instance_id(89_090);
    let eff_a = EffectInstance::new(
        inst_a,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "ma",
        0,
    );

    let inst_b = instance_id(89_091);
    let eff_b = EffectInstance::new(
        inst_b,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "mb",
        0,
    );

    let track_a_id = track_id(89_090);
    let track_b_id = track_id(89_091);

    let track_a = Track::from_parts(
        track_a_id,
        TrackKind::Audio,
        "Track A",
        Vec::new(),
        vec![eff_a],
        Vec::new(),
        TrackMixState::default(),
    );

    let track_b = Track::from_parts(
        track_b_id,
        TrackKind::Audio,
        "Track B",
        Vec::new(),
        vec![eff_b],
        Vec::new(),
        TrackMixState::default(),
    );

    let mixer = MixerState::with_sends(
        None,
        vec![
            // A -> B (port to port)
            SendRoute {
                source: track_a_id,
                destination: track_b_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort {
                    instance: inst_a,
                    bus: 1,
                }),
                destination_input: Some(PluginBusPort {
                    instance: inst_b,
                    bus: 1,
                }),
            },
            // B -> A (creates cycle). `destination_input: None` would target an
            // audio track's own input, which the core rejects and the compiler
            // drops, so the cycle goes into A's sidechain instead.
            SendRoute {
                source: track_b_id,
                destination: track_a_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort {
                    instance: inst_b,
                    bus: 1,
                }),
                destination_input: Some(PluginBusPort {
                    instance: inst_a,
                    bus: 1,
                }),
            },
        ],
    );

    let project = build_project_with_mixer(vec![track_a, track_b], mixer, &[]);
    let result = GraphCompiler::new().compile(&project, &HashMap::new(), 1);
    let error = match result {
        Ok(_) => panic!("cycle was not detected by GraphCompiler"),
        Err(e) => e,
    };

    assert_eq!(
        error,
        GraphCompileError::RoutingCycle,
        "expected GraphCompileError::RoutingCycle, got {error:?}"
    );
}

// ---------------------------------------------------------------------------
// Test 9: offline service と一致 (render_current vs render_offline_block)
// ---------------------------------------------------------------------------
/// 証明: `EngineService::render_current` と `CompiledGraph::render_offline_block` の
/// レンダリング結果がビット一致することを証明する。
#[test]
fn offline_service_render_current_matches_render_offline_block() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_100);
    let source: Vec<f32> = (0..128).map(|i| (i as f32 + 1.0) / 128.0).collect();

    let inst = instance_id(89_101);
    let mut eff = EffectInstance::new(
        inst,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "gain",
        0,
    );
    eff.set_param("gain".to_owned(), 0.5);

    let track = Track::from_parts(
        track_id(89_100),
        TrackKind::Audio,
        "Service Match Track",
        vec![audio_clip(89_100, media, 0, 0, 128)],
        vec![eff],
        Vec::new(),
        TrackMixState::default(),
    );

    let project = build_project(vec![track], &[media]);
    let playback = media_map(&[(media, 1, &source)]);

    // 1. GraphCompiler による直接 render_offline_block
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    let mut offline_block_out = vec![0.0_f32; 256 * 2];
    graph.render_offline_block(0, &mut offline_block_out);

    // 2. EngineService による render_current
    let service = EngineService::new(float_core::CommandBus::new(project), playback, 64).unwrap();

    let service_out = service.render_current(0, 256).unwrap();
    assert_eq!(
        service_out.warnings,
        vec![float_engine::GraphCompileWarning {
            code: "plugin_load_readiness_unverified",
            instance_id: inst,
        }]
    );

    assert!(
        offline_block_out.iter().any(|sample| *sample != 0.0),
        "both renders must carry the gain tenant's audio, not match as silence"
    );
    assert_samples_bit_exact(&offline_block_out, &service_out.samples);
    service.shutdown().unwrap();
}

// ---------------------------------------------------------------------------
// Test 10: 無確保 (Allocation Gate)
// ---------------------------------------------------------------------------
/// 証明: ポート route 付きグラフの `render_offline_block`（2ブロック目以降）において、
/// ヒープメモリ確保が一切行われないこと (`assert_no_alloc` で violation_count == 0) を証明する。
#[test]
fn render_offline_block_does_not_allocate_on_subsequent_blocks() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let media = media_id(89_110);
    let source = [0.1_f32; 128];

    let inst_ma = instance_id(89_111);
    let eff_ma = EffectInstance::new(
        inst_ma,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "ma",
        0,
    );

    let inst_mb = instance_id(89_112);
    let eff_mb = EffectInstance::new(
        inst_mb,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "mb",
        0,
    );

    let track_a_id = track_id(89_110);
    let track_b_id = track_id(89_111);

    let track_a = Track::from_parts(
        track_a_id,
        TrackKind::Audio,
        "Track A",
        vec![audio_clip(89_110, media, 0, 0, 128)],
        vec![eff_ma],
        Vec::new(),
        TrackMixState::default(),
    );

    let track_b = Track::from_parts(
        track_b_id,
        TrackKind::Audio,
        "Track B",
        vec![audio_clip(89_111, media, 0, 0, 128)],
        vec![eff_mb],
        Vec::new(),
        TrackMixState::default(),
    );

    let mixer = MixerState::with_sends(
        None,
        vec![SendRoute {
            source: track_a_id,
            destination: track_b_id,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: Some(PluginBusPort {
                instance: inst_ma,
                bus: 1,
            }),
            destination_input: Some(PluginBusPort {
                instance: inst_mb,
                bus: 1,
            }),
        }],
    );

    let project = build_project_with_mixer(vec![track_a, track_b], mixer, &[media]);
    let playback = media_map(&[(media, 1, &source)]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();

    let mut output = [0.0_f32; 256];

    // 初回ブロック処理 (ウォームアップ)
    graph.render_offline_block(0, &mut output);

    // 2ブロック目以降の無確保ゲート
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        graph.render_offline_block(128, &mut output);
    });
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "memory allocation detected during render_offline_block"
    );
}

// ---------------------------------------------------------------------------
// Test 11: device buffer changes re-publish the graph with the new transport latency
// ---------------------------------------------------------------------------
/// Proves that `set_plugin_block_frames` republishes only on a real change and
/// that the published sandbox latency follows the device buffer (128 → 256).
#[test]
fn plugin_block_frames_follow_device_buffer_changes() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();

    let instance = instance_id(89_120);
    let effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".to_owned(),
        },
        "multibus",
        0,
    );
    let track = Track::from_parts(
        track_id(89_120),
        TrackKind::Audio,
        "Buffer Track",
        Vec::new(),
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[]);
    let mut service =
        EngineService::new(float_core::CommandBus::new(project), HashMap::new(), 64).unwrap();
    let latency = |service: &EngineService| {
        service
            .plugin_bus_layout_snapshot()
            .descriptors()
            .get(&instance)
            .map(|descriptor| descriptor.latency_samples)
    };
    assert_eq!(latency(&service), Some(128));
    assert!(service.set_plugin_block_frames(256).unwrap());
    assert_eq!(latency(&service), Some(256));
    assert!(!service.set_plugin_block_frames(256).unwrap());
    service.shutdown().unwrap();
}

// RFC-002 §7.3: all branches remain explicit inputs to Master. The C direct
// contribution is retained as required by the legacy ordinary-Send semantics.
#[test]
fn audio_v2_reference_branch_and_interior_sidechain_impulses() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();
    for prefix in [0_u32, 16, 80] {
        let a = track_id(0xa310);
        let b = track_id(0xa311);
        let c = track_id(0xa312);
        let bus = track_id(0xa313);
        let master = track_id(0xa314);
        let sc = instance_id(0xa320);
        let latency = |id, frames| {
            EffectInstance::new(
                instance_id(id),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "test.latency".into(),
                },
                "exact delay",
                frames,
            )
        };
        let source_track = |track, clip, media, chain| {
            Track::from_parts(
                track,
                TrackKind::Audio,
                "impulse source",
                vec![audio_clip(clip, media, 0, 0, 32)],
                chain,
                Vec::new(),
                TrackMixState::default(),
            )
        };
        let ma = media_id(0xa330);
        let mb = media_id(0xa331);
        let mc = media_id(0xa332);
        let mut bus_chain = Vec::new();
        if prefix != 0 {
            bus_chain.push(latency(0xa321, prefix));
        }
        bus_chain.push(EffectInstance::new(
            sc,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-multibus-test".into(),
            },
            "main plus twice sidechain",
            0,
        ));
        bus_chain.push(latency(0xa322, 32));
        let tracks = vec![
            source_track(a, 0xa340, ma, vec![latency(0xa323, 128)]),
            source_track(b, 0xa341, mb, Vec::new()),
            source_track(c, 0xa342, mc, vec![latency(0xa324, 32)]),
            Track::from_parts(
                bus,
                TrackKind::Bus,
                "return",
                Vec::new(),
                bus_chain,
                Vec::new(),
                TrackMixState::default(),
            ),
            Track::from_parts(
                master,
                TrackKind::Master,
                "master",
                Vec::new(),
                vec![latency(0xa325, 256)],
                Vec::new(),
                TrackMixState::default(),
            ),
        ];
        let sends = vec![
            SendRoute {
                source: a,
                destination: bus,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            },
            SendRoute {
                source: c,
                destination: bus,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: Some(PluginBusPort {
                    instance: sc,
                    bus: 1,
                }),
            },
        ];
        let project = build_project_with_mixer(
            tracks,
            MixerState::with_sends(Some(master), sends),
            &[ma, mb, mc],
        );
        let mut sa = [0.0_f32; 32];
        sa[0] = 0.125;
        let mut sb = [0.0_f32; 32];
        sb[0] = 0.25;
        let mut sc_input = [0.0_f32; 32];
        sc_input[0] = 0.0625;
        let media = media_map(&[(ma, 1, &sa), (mb, 1, &sb), (mc, 1, &sc_input)]);
        let graph = GraphCompiler::new()
            .with_max_block_frames(32)
            .compile(&project, &media, 1)
            .unwrap();
        let mut output = vec![0.0_f32; 768 * 2];
        graph.render_offline_block_checked(0, &mut output).unwrap();
        // A arrives at Bus head 128; the interior sidechain join is 128+prefix.
        // Foreign pipeline32 + suffix32 makes Bus output192+prefix.
        // Master adds256 exactly once, so output is448+prefix.
        let mut expected = vec![0.0_f32; output.len()];
        let arrival = 448 + prefix as usize;
        expected[arrival * 2] = 0.6875;
        expected[arrival * 2 + 1] = 0.6875;
        assert_samples_bit_exact(&output, &expected);
    }
}

// Source/media values and loop reference are independent of planner output.
#[test]
fn audio_v2_loop_processor_automation_uses_prior_iteration_content() {
    let _guard = sandbox_child_test_guard();
    let _host = assert_host_binary_exists();
    let a = track_id(0xa510);
    let b = track_id(0xa511);
    let ma = media_id(0xa520);
    let mb = media_id(0xa521);
    let sc = instance_id(0xa530);
    let comp = instance_id(0xa531);
    let delay = EffectInstance::new(
        instance_id(0xa532),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "test.latency".into(),
        },
        "exact delay",
        128,
    );
    let foreign = EffectInstance::new(
        sc,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".into(),
        },
        "main plus twice sidechain",
        0,
    );
    let mut compressor = EffectInstance::new(
        comp,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "loop.comp",
        0,
    );
    compressor.set_param("threshold_db".into(), 0.0);
    compressor.set_param("ratio".into(), 1.0);
    compressor.set_param("makeup_gain_db".into(), 0.0);
    let lane: float_core::AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(0xa540),
        "target": {
            "kind": "plugin", "instance_id": comp, "stable_slot_id": "loop.comp",
            "plugin_id": {"backend": "built_in", "id": "float.comp"},
            "param_id": "makeup_gain_db"
        },
        "timebase": "absolute_sample", "state": {"state": "active"},
        "points": [
            {"at": {"type": "absolute", "start": 0}, "value": 0.0, "curve": {"curve": "hold"}},
            {"at": {"type": "absolute", "start": 16}, "value": 6.0, "curve": {"curve": "hold"}}
        ]
    }))
    .unwrap();
    let tracks = vec![
        Track::from_parts(
            a,
            TrackKind::Audio,
            "A",
            vec![audio_clip(0xa550, ma, 0, 0, 64)],
            vec![delay],
            Vec::new(),
            TrackMixState::default(),
        ),
        Track::from_parts(
            b,
            TrackKind::Audio,
            "B",
            vec![audio_clip(0xa551, mb, 0, 0, 64)],
            vec![foreign, compressor],
            vec![lane],
            TrackMixState::default(),
        ),
    ];
    let mixer = MixerState::with_sends(
        None,
        vec![SendRoute {
            source: a,
            destination: b,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: Some(PluginBusPort {
                instance: sc,
                bus: 1,
            }),
        }],
    );
    let base = build_project_with_mixer(tracks, mixer, &[ma, mb]);
    let project = Project::with_project_state(
        base.meta().clone(),
        base.tracks().to_vec(),
        base.mixer().clone(),
        vec![media_asset(ma), media_asset(mb)],
        Vec::new(),
        Vec::new(),
        float_core::LoopRegion::new(true, 0, 64).unwrap(),
    )
    .unwrap();
    let sa = [0.125_f32; 64];
    let sb = [0.25_f32; 64];
    let media = media_map(&[(ma, 1, &sa), (mb, 1, &sb)]);
    let graph = GraphCompiler::new()
        .with_max_block_frames(32)
        .compile(&project, &media, 1)
        .unwrap();
    let mut output = vec![0.0_f32; 512 * 2];
    for block in output.chunks_exact_mut(64 * 2) {
        graph.render_offline_block_checked(0, block).unwrap();
    }
    // A latency128; B head128 + pipeline32; both reach Master at160.
    // After that delay, B's compressor acts on the original 0..63 content
    // from prior iterations, not the current globally wrapped timeline.
    let six_db_gain = 10.0_f32.powf(6.0 / 20.0);
    for (frame, stereo) in output.as_chunks::<2>().0.iter().enumerate() {
        let expected = if frame < 160 {
            0.0
        } else {
            let content = (frame - 160) % 64;
            0.125 + 0.5 * if content < 16 { 1.0 } else { six_db_gain }
        };
        for (channel, actual) in stereo.iter().enumerate() {
            assert!(
                (actual - expected).abs() < 2.0e-5,
                "render frame {frame} ch {channel}: actual={actual}, reference={expected}"
            );
        }
    }
}
