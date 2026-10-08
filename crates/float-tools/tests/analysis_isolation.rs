//! Real-project integration checks for the scope of rendered audio analysis.

use std::collections::HashMap;
use std::sync::Arc;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipPlacement, Db, MediaAsset,
    MediaId, MediaStorageMode, MixerState, Pan, Project, ProjectId, ProjectMeta, SampleTime,
    StretchMode, TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_dsp::AnalysisKind;
use float_engine::{EngineService, EngineServiceThread};
use float_media::MediaBuffer;
use float_tools::{AnalysisRenderScope, AnalysisTarget, PreviewFidelity, ToolApi};
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
const FRAMES: i64 = 48_000;

fn uid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(uid(value))
}

fn clip(id: u128, media: MediaId, frames: i64) -> Clip {
    Clip::new(
        float_core::ClipId::from_uuid(uid(id)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(frames).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media, SampleTime::ZERO, frames, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn sine(frequency_hz: f64, amplitude: f32, frames: i64) -> MediaBuffer {
    let samples: Vec<f32> = (0..frames)
        .map(|frame| {
            let phase =
                std::f64::consts::TAU * frequency_hz * frame as f64 / f64::from(SAMPLE_RATE);
            phase.sin() as f32 * amplitude
        })
        .collect();
    MediaBuffer::new(Arc::<[f32]>::from(samples), 1, SAMPLE_RATE).unwrap()
}

fn api(project: Project, media: HashMap<MediaId, MediaBuffer>) -> ToolApi {
    let service = EngineService::new(float_core::CommandBus::new(project), media, 32).unwrap();
    let (service, realtime_thread) = EngineServiceThread::spawn(service).unwrap();
    drop(realtime_thread);
    ToolApi::new(
        Arc::new(service),
        "analysis-isolation-test",
        float_core::PermissionLevel::ProposeOnly,
        None,
    )
}

fn project(tracks: Vec<Track>, assets: Vec<MediaAsset>) -> Project {
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uid(1)),
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::default(),
        assets,
    )
    .unwrap()
}

fn asset(id: MediaId, name: &str) -> MediaAsset {
    MediaAsset::new(
        id,
        None,
        format!("media/proxy/{name}.wav"),
        format!("hash-{name}"),
        MediaStorageMode::CopiedOriginal,
    )
}

fn assert_full_result(result: &float_tools::AnalyzeAudioResult, revision: u64) {
    assert_eq!(
        result.revision, revision,
        "analysis must use committed state"
    );
    assert_eq!(result.fidelity, PreviewFidelity::Full);
    assert_eq!(result.analysis.kind, AnalysisKind::Full);
    assert!(result.analysis.loudness.is_some());
    assert!(result.analysis.spectrum.is_some());
}

#[test]
fn track_analysis_isolated_from_other_tracks_while_mix_contains_both() {
    let low_track_id = TrackId::from_uuid(uid(10));
    let high_track_id = TrackId::from_uuid(uid(11));
    let low_media = media_id(20);
    let high_media = media_id(21);
    let low_clip = clip(30, low_media, FRAMES);
    let high_clip = clip(31, high_media, FRAMES);
    let tracks = vec![
        Track::with_clips(
            low_track_id,
            TrackKind::Audio,
            "Low sine",
            vec![low_clip],
            TrackMixState {
                volume: Db::new(-6.0).unwrap(),
                pan: Pan::CENTER,
                mute: false,
                solo: false,
            },
        ),
        Track::with_clips(
            high_track_id,
            TrackKind::Audio,
            "High sine",
            vec![high_clip],
            TrackMixState::default(),
        ),
    ];
    let mut media = HashMap::new();
    media.insert(low_media, sine(110.0, 0.18, FRAMES));
    media.insert(high_media, sine(880.0, 0.12, FRAMES));
    let api = api(
        project(
            tracks,
            vec![asset(low_media, "low"), asset(high_media, "high")],
        ),
        media,
    );
    let revision = api.get_project_overview().unwrap().revision;

    let isolated = api
        .analyze_audio(
            AnalysisTarget::Track {
                track_id: low_track_id,
            },
            AnalysisKind::Full,
        )
        .unwrap();
    let mix = api
        .analyze_audio(
            AnalysisTarget::Range {
                range: float_tools::SampleRange {
                    start_sample: 0,
                    end_sample: FRAMES as u64,
                },
            },
            AnalysisKind::Full,
        )
        .unwrap();

    assert_full_result(&isolated, revision);
    assert_full_result(&mix, revision);
    assert_eq!(isolated.render_scope, AnalysisRenderScope::IsolatedTrack);
    assert_eq!(mix.render_scope, AnalysisRenderScope::ProjectMix);
    assert_eq!(isolated.isolated_track, Some(low_track_id));
    assert_eq!(mix.isolated_track, None);
    let track_peak = isolated.analysis.loudness.unwrap().true_peak_dbtp;
    let mix_peak = mix.analysis.loudness.unwrap().true_peak_dbtp;
    let track_low_band = isolated.analysis.spectrum.unwrap().bands.low_db;
    let mix_low_band = mix.analysis.spectrum.unwrap().bands.low_db;
    assert!(
        mix_peak > track_peak + 0.5,
        "the full mix should include the second track: isolated={track_peak:.2} dBTP, mix={mix_peak:.2} dBTP"
    );
    assert!(
        (mix_low_band - track_low_band).abs() < 0.5,
        "the low band is dominated by the same low sine: isolated={track_low_band:.2} dBFS, mix={mix_low_band:.2} dBFS"
    );
    assert_eq!(api.get_project_overview().unwrap().revision, revision);
}

#[test]
fn clip_analysis_excludes_an_overlapping_clip_on_the_same_track() {
    let track_id = TrackId::from_uuid(uid(40));
    let target_media = media_id(41);
    let other_media = media_id(42);
    let target_clip = clip(43, target_media, FRAMES);
    let other_clip = clip(44, other_media, FRAMES);
    let project = project(
        vec![Track::with_clips(
            track_id,
            TrackKind::Audio,
            "Overlapping clips",
            vec![target_clip.clone(), other_clip],
            TrackMixState::default(),
        )],
        vec![asset(target_media, "target"), asset(other_media, "other")],
    );
    let mut media = HashMap::new();
    media.insert(target_media, sine(440.0, 0.08, FRAMES));
    media.insert(other_media, sine(1_600.0, 0.30, FRAMES));
    let api = api(project, media);
    let revision = api.get_project_overview().unwrap().revision;

    let isolated_clip = api
        .analyze_audio(
            AnalysisTarget::Clip {
                clip_id: target_clip.id,
            },
            AnalysisKind::Full,
        )
        .unwrap();
    let whole_track = api
        .analyze_audio(AnalysisTarget::Track { track_id }, AnalysisKind::Full)
        .unwrap();

    assert_full_result(&isolated_clip, revision);
    assert_full_result(&whole_track, revision);
    assert_eq!(
        isolated_clip.render_scope,
        AnalysisRenderScope::IsolatedClip
    );
    assert_eq!(whole_track.render_scope, AnalysisRenderScope::IsolatedTrack);
    assert_eq!(isolated_clip.isolated_track, Some(track_id));
    let clip_peak = isolated_clip.analysis.loudness.unwrap().true_peak_dbtp;
    let track_peak = whole_track.analysis.loudness.unwrap().true_peak_dbtp;
    let clip_high_band = isolated_clip.analysis.spectrum.unwrap().bands.high_mid_db;
    let track_high_band = whole_track.analysis.spectrum.unwrap().bands.high_mid_db;
    assert!(
        track_peak > clip_peak + 2.0,
        "the track should contain the louder overlapping clip: clip={clip_peak:.2} dBTP, track={track_peak:.2} dBTP"
    );
    assert!(
        track_high_band > clip_high_band + 6.0,
        "the high-mid RMS band should contain the other clip: clip={clip_high_band:.2} dBFS, track={track_high_band:.2} dBFS"
    );
    assert_eq!(api.get_project_overview().unwrap().revision, revision);
}
