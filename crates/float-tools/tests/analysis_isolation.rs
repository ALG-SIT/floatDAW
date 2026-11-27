//! Real-project integration checks for the scope of rendered audio analysis.

use std::collections::HashMap;
use std::sync::Arc;

use float_core::{
    AddTrack, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipPlacement,
    Command, Db, MediaAsset, MediaId, MediaStorageMode, MixerState, Pan, Project, ProjectId,
    ProjectMeta, SampleTime, SendRoute, SetTrackParam, StretchMode, TempoMap, TimeSignature, Track,
    TrackId, TrackKind, TrackMixState, TrackParam,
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
fn render_range_limit_returns_actionable_bounds() {
    use float_tools::{SampleRange, ToolErrorCode};

    let api = api(project(vec![], vec![]), HashMap::new());
    let error = api
        .analyze_audio(
            AnalysisTarget::Range {
                range: SampleRange {
                    start_sample: 0,
                    end_sample: 12_000_001,
                },
            },
            AnalysisKind::Full,
        )
        .unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::Validation);
    assert_eq!(error.details()["field"], "range");
    assert_eq!(error.details()["actual"], 12_000_001_u64);
    assert_eq!(error.details()["maximum"], 12_000_000_u64);
    assert!(error.hint().unwrap().contains("12000000"));
    // Slash-bearing preview/analysis was redacted as a local path in traces.
    assert!(!error.message().contains('/'));
}

#[test]
fn explicit_analysis_range_accepts_long_tracks_and_clips() {
    use float_core::{BeatTick, MidiClipContent, TICKS_PER_QUARTER};
    use float_tools::{SampleRange, ToolErrorCode};

    let track_id = TrackId::from_uuid(uid(901));
    let clip_id = float_core::ClipId::from_uuid(uid(902));
    // 600 seconds at 48 kHz: the whole target exceeds the 12M-frame cap,
    // but the requested excerpt is only 128 frames. No large PCM fixture.
    let len = BeatTick::new(1200 * TICKS_PER_QUARTER).unwrap();
    let long_clip = Clip::new(
        clip_id,
        ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        ClipExtent::Musical { len },
        ClipContent::Midi(MidiClipContent {
            notes: vec![],
            events: vec![],
            local_start: BeatTick::ZERO,
            local_len: len,
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::with_clips(
        track_id,
        TrackKind::Midi,
        "Long song",
        vec![long_clip],
        TrackMixState::default(),
    );
    let api = api(project(vec![track], vec![]), HashMap::new());
    let before = api.current_project().unwrap();
    let range = SampleRange {
        start_sample: 1000,
        end_sample: 1128,
    };
    for target in [
        AnalysisTarget::Track { track_id },
        AnalysisTarget::Clip { clip_id },
    ] {
        let result = api
            .analyze_audio_in_range(target, AnalysisKind::Full, Some(range))
            .unwrap();
        assert_eq!(result.range, range);
        assert_eq!(result.analysis.frames, 128);
        assert_eq!(result.revision, before.1);
        assert_eq!(
            api.analyze_audio(target, AnalysisKind::Full)
                .unwrap_err()
                .code(),
            ToolErrorCode::Validation
        );
    }
    let bulk = api
        .analyze_audio_bulk(
            vec![AnalysisTarget::Track { track_id }],
            AnalysisKind::Full,
            Some(range),
        )
        .unwrap();
    assert_eq!(bulk.results.len(), 1);
    assert_eq!(bulk.results[0].analysis.frames, 128);
    let unknown = api
        .analyze_audio_in_range(
            AnalysisTarget::Track {
                track_id: TrackId::from_uuid(uid(999)),
            },
            AnalysisKind::Full,
            Some(range),
        )
        .unwrap_err();
    assert_eq!(unknown.code(), ToolErrorCode::NotFound);
    assert_eq!(api.current_project().unwrap(), before);
}

#[test]
fn readonly_bulk_audio_track_analysis_preserves_live_state() {
    assert_readonly_source_track_analysis(TrackKind::Audio);
}

#[test]
fn readonly_bulk_midi_track_analysis_preserves_live_state() {
    assert_readonly_source_track_analysis(TrackKind::Midi);
}

fn assert_readonly_source_track_analysis(kind: TrackKind) {
    use float_core::{
        BeatTick, EffectInstance, InstanceId, MidiClipContent, Note, PluginBackendKind, PluginId,
    };
    use serde_json::json;

    let target = TrackId::from_uuid(uid(80));
    let other = TrackId::from_uuid(uid(81));
    let media_id = media_id(82);
    let (clips, effects, assets, media) = if kind == TrackKind::Audio {
        (
            vec![clip(83, media_id, FRAMES)],
            vec![],
            vec![asset(media_id, "readonly")],
            HashMap::from([(media_id, sine(220.0, 0.2, FRAMES))]),
        )
    } else {
        let len = BeatTick::new(2 * float_core::TICKS_PER_QUARTER).unwrap();
        let clip = Clip::new(
            float_core::ClipId::from_uuid(uid(83)),
            ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            ClipExtent::Musical { len },
            ClipContent::Midi(MidiClipContent {
                notes: vec![Note::new(BeatTick::ZERO, len, 60, 100)],
                events: vec![],
                local_start: BeatTick::ZERO,
                local_len: len,
            }),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        (
            vec![clip],
            vec![EffectInstance::new(
                InstanceId::from_uuid(uid(84)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.synth".into(),
                },
                "Synth",
                0,
            )],
            vec![],
            HashMap::new(),
        )
    };
    let source = project(
        vec![
            Track::from_parts(
                target,
                kind,
                "Source",
                clips,
                effects,
                vec![],
                TrackMixState::default(),
            ),
            Track::with_clips(
                other,
                TrackKind::Audio,
                "Already soloed",
                vec![],
                TrackMixState {
                    solo: true,
                    ..TrackMixState::default()
                },
            ),
        ],
        assets,
    );
    let engine = EngineService::new(float_core::CommandBus::new(source), media, 32).unwrap();
    let (service, runtime) = EngineServiceThread::spawn(engine).unwrap();
    drop(runtime);
    let service = Arc::new(service);
    let api = ToolApi::new(
        Arc::clone(&service),
        "readonly-source-analysis",
        float_core::PermissionLevel::ReadOnly,
        None,
    );
    let before = service.snapshot().unwrap();
    let wire_target = json!({"type":"track", "track_id":target});
    let bulk = api
        .agent_call(
            "analyze_audio_bulk",
            json!({"targets":[wire_target], "kind":"full"}),
        )
        .unwrap();
    assert_eq!(bulk["revision"], before.revision().get());
    let measured: float_tools::AnalyzeAudioResult =
        serde_json::from_value(bulk["results"][0].clone()).unwrap();
    assert_full_result(&measured, before.revision().get());
    assert_eq!(measured.render_scope, AnalysisRenderScope::IsolatedTrack);
    assert_eq!(measured.isolated_track, Some(target));
    assert!(
        measured.analysis.loudness.as_ref().unwrap().true_peak_dbtp > -60.0,
        "must measure actual source sound: {measured:?}"
    );
    // The single-target public caller shares the same detached isolation helper.
    let single = api
        .agent_call(
            "analyze_audio",
            json!({"target":wire_target, "kind":"full"}),
        )
        .unwrap();
    assert_eq!(bulk["results"][0], single);
    let denied = api
        .execute_commands_at_revision(
            Batch::new(
                "Live edit must remain denied",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: target,
                    value: TrackParam::Solo(true),
                })],
            ),
            before.revision().get(),
        )
        .unwrap_err();
    assert_eq!(denied.code(), float_tools::ToolErrorCode::PermissionDenied);
    let after = service.snapshot().unwrap();
    assert_eq!(
        after.project(),
        before.project(),
        "including all solo flags"
    );
    assert_eq!(after.revision(), before.revision());
    assert_eq!(after.history(), before.history());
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
fn bus_analysis_measures_its_routed_return_instead_of_the_full_mix() {
    let source_id = TrackId::from_uuid(uid(70));
    let unrelated_id = TrackId::from_uuid(uid(71));
    let bus_id = TrackId::from_uuid(uid(72));
    let source_media = media_id(73);
    let unrelated_media = media_id(74);
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uid(1)),
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::with_clips(
                source_id,
                TrackKind::Audio,
                "Bus source",
                vec![clip(75, source_media, FRAMES)],
                TrackMixState::default(),
            ),
            Track::with_clips(
                unrelated_id,
                TrackKind::Audio,
                "Unrelated track",
                vec![clip(76, unrelated_media, FRAMES)],
                TrackMixState::default(),
            ),
            Track::new(bus_id, TrackKind::Bus, "Submix"),
        ],
        MixerState::with_sends(
            None,
            vec![SendRoute {
                source: source_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![
            asset(source_media, "bus-source"),
            asset(unrelated_media, "other"),
        ],
    )
    .unwrap();
    let mut media = HashMap::new();
    media.insert(source_media, sine(110.0, 0.05, FRAMES));
    media.insert(unrelated_media, sine(1_600.0, 0.30, FRAMES));
    let api = api(project, media);
    let revision = api.get_project_overview().unwrap().revision;
    let bus = api
        .analyze_audio_in_range(
            AnalysisTarget::Track { track_id: bus_id },
            AnalysisKind::Full,
            Some(float_tools::SampleRange {
                start_sample: 0,
                end_sample: FRAMES as u64,
            }),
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
    assert_full_result(&bus, revision);
    assert_full_result(&mix, revision);
    assert_eq!(bus.isolated_track, Some(bus_id));
    let bus_peak = bus.analysis.loudness.unwrap().true_peak_dbtp;
    let mix_peak = mix.analysis.loudness.unwrap().true_peak_dbtp;
    assert!(
        mix_peak > bus_peak + 5.0,
        "bus measurement included unrelated mix audio: bus={bus_peak:.2} dBTP, mix={mix_peak:.2} dBTP"
    );
    let proposal = api
        .propose_commands_at_revision(
            Batch::new(
                "Adjust unrelated track",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: unrelated_id,
                    value: TrackParam::Volume(Db::new(-6.0).unwrap()),
                })],
            ),
            None,
            revision,
        )
        .unwrap();
    let range = float_tools::SampleRange {
        start_sample: 0,
        end_sample: FRAMES as u64,
    };
    let compared = api
        .compare_preview_with_target(
            proposal.draft_id,
            range,
            AnalysisTarget::Track { track_id: bus_id },
            Some(revision),
        )
        .unwrap();
    let rendered = api
        .render_draft_preview(
            proposal.draft_id,
            range,
            Some(AnalysisTarget::Track { track_id: bus_id }),
            revision,
        )
        .unwrap();
    assert_eq!(rendered.analysis, compared.proposed.analysis);
    assert_eq!(rendered.audio, compared.proposed.audio);
    assert_eq!(rendered.source_revision, Some(revision));
}

#[test]
fn compare_preview_track_target_isolates_audio_for_both_revisions() {
    let target_id = TrackId::from_uuid(uid(80));
    let other_id = TrackId::from_uuid(uid(81));
    let target_media = media_id(82);
    let other_media = media_id(83);
    let mut media = HashMap::new();
    media.insert(target_media, sine(110.0, 0.08, FRAMES));
    media.insert(other_media, sine(1_600.0, 0.30, FRAMES));
    let api = api(
        project(
            vec![
                Track::with_clips(
                    target_id,
                    TrackKind::Audio,
                    "Target",
                    vec![clip(84, target_media, FRAMES)],
                    TrackMixState::default(),
                ),
                Track::with_clips(
                    other_id,
                    TrackKind::Audio,
                    "Other",
                    vec![clip(85, other_media, FRAMES)],
                    TrackMixState::default(),
                ),
            ],
            vec![
                asset(target_media, "compare-target"),
                asset(other_media, "compare-other"),
            ],
        ),
        media,
    );
    let revision = api.get_project_overview().unwrap().revision;
    let proposal = api
        .propose_commands(
            Batch::new(
                "Change unrelated track",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: other_id,
                    value: TrackParam::Volume(Db::new(-12.0).unwrap()),
                })],
            ),
            None,
        )
        .unwrap();
    let range = float_tools::SampleRange {
        start_sample: 0,
        end_sample: FRAMES as u64,
    };
    let mix_comparison = api.compare_preview(proposal.draft_id, range).unwrap();
    let mix_before = mix_comparison.base.analysis;
    let mix_after = mix_comparison.proposed.analysis;
    let compared = api
        .compare_preview_with_target(
            proposal.draft_id,
            range,
            AnalysisTarget::Track {
                track_id: target_id,
            },
            Some(revision),
        )
        .unwrap();
    let rendered = api
        .render_draft_preview(
            proposal.draft_id,
            range,
            Some(AnalysisTarget::Track {
                track_id: target_id,
            }),
            revision,
        )
        .unwrap();
    assert_eq!(rendered.analysis, compared.proposed.analysis);
    assert_eq!(rendered.audio.len(), compared.proposed.audio.len());
    assert_eq!(rendered.source_revision, compared.proposed.source_revision);
    assert_eq!(compared.base.source_revision, Some(revision));
    assert_eq!(compared.proposed.source_revision, Some(revision));
    assert!(
        (compared.base.analysis.loudness.unwrap().true_peak_dbtp
            - compared.proposed.analysis.loudness.unwrap().true_peak_dbtp)
            .abs()
            < 0.05,
        "unrelated-track changes must not contaminate targeted Audio comparison"
    );
    let draft = api
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|draft| draft.draft_id == proposal.draft_id)
        .unwrap();
    assert_eq!(draft.analysis_before, Some(mix_before));
    assert_eq!(draft.analysis_after, Some(mix_after));
}

#[test]
fn compare_preview_track_target_handles_a_track_added_by_the_draft() {
    let added_id = TrackId::from_uuid(uid(90));
    let api = api(project(vec![], vec![]), HashMap::new());
    let revision = api.get_project_overview().unwrap().revision;
    let proposal = api
        .propose_commands(
            Batch::new(
                "Add analysis target",
                vec![Command::AddTrack(AddTrack {
                    id: added_id,
                    kind: TrackKind::Audio,
                    name: "New target".into(),
                })],
            ),
            None,
        )
        .unwrap();
    let compared = api
        .compare_preview_with_target(
            proposal.draft_id,
            float_tools::SampleRange {
                start_sample: 0,
                end_sample: 512,
            },
            AnalysisTarget::Track { track_id: added_id },
            Some(revision),
        )
        .unwrap();
    let rendered = api
        .render_draft_preview(
            proposal.draft_id,
            float_tools::SampleRange {
                start_sample: 0,
                end_sample: 512,
            },
            Some(AnalysisTarget::Track { track_id: added_id }),
            revision,
        )
        .unwrap();
    assert_eq!(rendered.analysis, compared.proposed.analysis);
    assert_eq!(rendered.audio, compared.proposed.audio);
    assert_eq!(compared.base.source_revision, Some(revision));
    assert_eq!(compared.proposed.source_revision, Some(revision));
    assert_eq!(
        compared.base.analysis.loudness.unwrap().true_peak_dbtp,
        -120.0
    );
    assert_eq!(
        compared.proposed.analysis.loudness.unwrap().true_peak_dbtp,
        -120.0
    );
    let draft = api
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|draft| draft.draft_id == proposal.draft_id)
        .unwrap();
    assert!(draft.analysis_before.is_none());
    assert!(draft.analysis_after.is_none());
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

fn late_visual_api(start: i64) -> ToolApi {
    let media = media_id(960);
    let mut region = clip(961, media, FRAMES);
    region.placement = ClipPlacement::Absolute {
        start: SampleTime::new(start).unwrap(),
    };
    let track = Track::with_clips(
        TrackId::from_uuid(uid(962)),
        TrackKind::Audio,
        "Late tone",
        vec![region],
        TrackMixState::default(),
    );
    api(
        project(vec![track], vec![asset(media, "late")]),
        HashMap::from([(media, sine(1000.0, 0.5, FRAMES))]),
    )
}

#[test]
fn render_visual_default_stems_include_audio_past_thirty_seconds() {
    let start = 31 * i64::from(SAMPLE_RATE);
    let result = late_visual_api(start)
        .agent_call("render_visual", serde_json::json!({"kind":"stems"}))
        .unwrap();
    let summary = &result["summary"];
    assert_eq!(summary["range"]["end_sample"], start + FRAMES);
    assert_eq!(summary["limits"]["range_truncated"], false);
    assert!(summary["lanes"][0]["peak_linear"].as_f64().unwrap() > 0.2);
}

#[test]
fn render_visual_selected_track_defaults_to_whole_song() {
    let media = media_id(963);
    let selected = TrackId::from_uuid(uid(964));
    let first = Track::with_clips(
        selected,
        TrackKind::Audio,
        "Selected",
        vec![clip(965, media, FRAMES)],
        TrackMixState::default(),
    );
    let mut late_clip = clip(966, media, FRAMES);
    late_clip.placement = ClipPlacement::Absolute {
        start: SampleTime::new(FRAMES * 2).unwrap(),
    };
    let later = Track::with_clips(
        TrackId::from_uuid(uid(967)),
        TrackKind::Audio,
        "Late",
        vec![late_clip],
        TrackMixState::default(),
    );
    let result = api(
        project(vec![first, later], vec![asset(media, "scope")]),
        HashMap::from([(media, sine(1000.0, 0.5, FRAMES))]),
    )
    .agent_call(
        "render_visual",
        serde_json::json!({"kind":"stems", "track_id":selected}),
    )
    .unwrap();
    assert_eq!(result["summary"]["range"]["end_sample"], FRAMES * 3);
    assert_eq!(result["summary"]["lanes"].as_array().unwrap().len(), 1);
}

#[test]
fn render_visual_late_excerpt_reports_bounded_preroll() {
    let start = 50 * i64::from(SAMPLE_RATE);
    let result = late_visual_api(start)
        .agent_call(
            "render_visual",
            serde_json::json!({"kind":"stems", "range": {
                "start_sample":start, "end_sample":start+FRAMES
            }}),
        )
        .unwrap();
    let summary = &result["summary"];
    assert_eq!(
        summary["processing_start_sample"],
        start - 2 * i64::from(SAMPLE_RATE)
    );
    assert_eq!(summary["range"]["start_sample"], start);
    assert!(summary["lanes"][0]["peak_linear"].as_f64().unwrap() > 0.2);
}

fn visual_fixture(kind: &str) -> serde_json::Value {
    late_visual_api(FRAMES / 2)
        .agent_call("render_visual", serde_json::json!({"kind":kind}))
        .unwrap()
}

fn visual_png(result: &serde_json::Value) -> image::RgbImage {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(result["image"]["data"].as_str().unwrap())
        .unwrap();
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .unwrap()
        .to_rgb8()
}

#[test]
fn render_visual_json_uses_base64_data() {
    let result = visual_fixture("stems");
    assert!(
        result["image"]["data"]
            .as_str()
            .is_some_and(|data| data.starts_with("iVBORw0KGgo"))
    );
    assert!(result["image"].get("bytes").is_none());
    assert_eq!(visual_png(&result).width(), 960);
}

#[test]
fn render_visual_stems_label_lanes_and_bars() {
    let result = visual_fixture("stems");
    let summary = &result["summary"];
    assert_eq!(summary["lanes"][0]["number"], 1);
    assert_eq!(summary["lanes"][0]["name"], "Late tone");
    assert_eq!(
        summary["bars"][0],
        serde_json::json!({"number":1,"x_pixel":0,"sample":0})
    );
    let top = summary["lanes"][0]["top_pixel"].as_u64().unwrap() as u32;
    let img = visual_png(&result);
    let has_label = |start, end| {
        (start..end).any(|y| (0..16).any(|x| img.get_pixel(x, y).0.iter().all(|&c| c > 180)))
    };
    assert!(has_label(0, top));
    assert!(has_label(top, top + 14));
}

#[test]
fn render_visual_bars_keep_project_numbers_across_meter_change_and_overlap() {
    use float_core::{BeatTick, Marker, MarkerId, MeterMap, MeterSegment, TICKS_PER_QUARTER};
    let media = media_id(968);
    let change = 3 * FRAMES;
    let position = ClipPlacement::Absolute {
        start: SampleTime::new(change).unwrap(),
    };
    let meter = MeterMap::new(vec![
        MeterSegment::new(BeatTick::ZERO, TimeSignature::new(4, 4).unwrap()).unwrap(),
        MeterSegment::new(
            BeatTick::new(6 * TICKS_PER_QUARTER).unwrap(),
            TimeSignature::new(3, 4).unwrap(),
        )
        .unwrap(),
    ])
    .unwrap();
    let meta = ProjectMeta::with_meter_map(
        1,
        ProjectId::from_uuid(uid(1)),
        SAMPLE_RATE,
        TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        meter,
    )
    .unwrap();
    let mut region = clip(969, media, 2 * FRAMES);
    region.placement = position;
    let track = Track::with_clips(
        TrackId::from_uuid(uid(970)),
        TrackKind::Audio,
        "Meter",
        vec![region],
        TrackMixState::default(),
    );
    let project = Project::with_markers_and_creative_intents(
        meta,
        vec![track],
        MixerState::default(),
        vec![asset(media, "meter")],
        vec![Marker {
            id: MarkerId::from_uuid(uid(971)),
            name: "Change".into(),
            position,
        }],
        vec![],
    )
    .unwrap();
    let result = api(
        project,
        HashMap::from([(media, sine(1000.0, 0.5, 2 * FRAMES))]),
    )
    .agent_call(
        "render_visual",
        serde_json::json!({"kind":"stems","range":{"start_sample":120000,"end_sample":240000}}),
    )
    .unwrap();
    let summary = &result["summary"];
    assert_eq!(summary["start_bar"], 2);
    assert_eq!(
        summary["bars"],
        serde_json::json!([
            {"number":3,"sample":change,"x_pixel":192},
            {"number":4,"sample":216000,"x_pixel":768}
        ])
    );
    assert_eq!(
        summary["markers"][0],
        serde_json::json!({"name":"Change","sample":change,"x_pixel":192})
    );
    let png = visual_png(&result);
    assert_ne!(png.get_pixel(192, 22), png.get_pixel(192, 36));
}

#[test]
fn render_visual_regions_have_a_short_bold_edge_and_tinted_background() {
    let result = visual_fixture("stems");
    let top = result["summary"]["lanes"][0]["top_pixel"].as_u64().unwrap() as u32;
    let img = visual_png(&result);
    let boundary = img.width() / 3;
    assert_ne!(
        img.get_pixel(boundary - 10, top + 20),
        img.get_pixel(boundary + 10, top + 20)
    );
    let ink = img.get_pixel(boundary, top + 6);
    assert_eq!(ink, img.get_pixel(boundary + 1, top + 6));
    assert_ne!(ink, img.get_pixel(boundary, top + 20));
}

#[test]
fn render_visual_spectrogram_has_larger_axes_and_frequency_ticks() {
    let result = visual_fixture("spectrogram");
    let img = visual_png(&result);
    assert_eq!(img.dimensions(), (960, 480));
    assert_eq!(result["summary"]["scale"]["color_map"], "magma");
    assert_eq!(
        result["summary"]["scale"]["frequency_ticks_hz"],
        serde_json::json!([100, 1000, 10000])
    );
    for hz in [100.0_f64, 1000.0, 10000.0] {
        let y = 16 + (463.0 * (1.0 - (hz / 20.0).log10() / 3.0)).round() as u32;
        assert_ne!(
            img.get_pixel(100, y),
            img.get_pixel(100, y - 1),
            "missing {hz} Hz grid"
        );
    }
}

#[test]
fn render_visual_reports_peak_workers_with_ordered_lanes() {
    let media = media_id(975);
    let tracks = ["First", "Second", "Third"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let id = 976 + index as u128;
            Track::with_clips(
                TrackId::from_uuid(uid(id)),
                TrackKind::Audio,
                name,
                vec![clip(id + 10, media, FRAMES)],
                TrackMixState::default(),
            )
        })
        .collect();
    let result = api(
        project(tracks, vec![asset(media, "workers")]),
        HashMap::from([(media, sine(1000.0, 0.5, FRAMES))]),
    )
    .agent_call("render_visual", serde_json::json!({"kind":"stems"}))
    .unwrap();
    let summary = &result["summary"];
    let lanes = summary["lanes"].as_array().unwrap();
    assert_eq!(
        lanes
            .iter()
            .map(|lane| lane["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["First", "Second", "Third"]
    );
    let peak = summary["limits"]["peak_concurrent_lanes"]
        .as_u64()
        .expect("measure admitted workers");
    assert!((1..=2).contains(&peak));
}

#[test]
fn render_visual_shared_operation_returns_png_and_revision() {
    let media = media_id(950);
    let tone = Track::with_clips(
        TrackId::from_uuid(uid(951)),
        TrackKind::Audio,
        "1 kHz Tone",
        vec![clip(953, media, FRAMES)],
        TrackMixState::default(),
    );
    let silent = Track::with_clips(
        TrackId::from_uuid(uid(952)),
        TrackKind::Audio,
        "Silent Track",
        vec![],
        TrackMixState::default(),
    );
    let api = api(
        project(vec![tone, silent], vec![asset(media, "tone")]),
        HashMap::from([(media, sine(1000.0, 0.5, FRAMES))]),
    );
    for kind in ["stems", "spectrogram"] {
        let result = api
            .agent_call("render_visual", serde_json::json!({"kind":kind}))
            .unwrap();
        assert_eq!(result["summary"]["revision"], 0);
        assert_eq!(result["summary"]["range"]["end_sample"], FRAMES);
        assert!(result["summary"]["target"].is_object());
        assert_eq!(result["image"]["mime_type"], "image/png");
        let img = visual_png(&result);
        assert!(img.width() <= 1600 && img.height() <= 1200);
        if kind == "stems" {
            let summary = &result["summary"];
            let lanes = summary["lanes"].as_array().unwrap();
            assert_eq!(lanes.len(), 2);
            let h = summary["scale"]["lane_height_pixels"].as_u64().unwrap() as u32;
            let top = lanes[0]["top_pixel"].as_u64().unwrap() as u32;
            assert_eq!(img.height(), top + 2 * h);
            assert!(lanes[0]["peak_linear"].as_f64().unwrap() > 0.2);
            assert_eq!(lanes[1]["rms_linear"].as_f64(), Some(0.0));
            let ink: Vec<_> = img
                .enumerate_pixels()
                .filter(|(_, _, p)| p.0 == [88, 220, 204])
                .collect();
            assert!(
                ink.iter()
                    .any(|(_, y, _)| *y < top + h && *y != top + h / 2)
            );
            assert_eq!(
                ink.iter().filter(|(_, y, _)| *y == top + h + h / 2).count(),
                img.width() as usize
            );
            assert!(
                !ink.iter()
                    .any(|(_, y, _)| *y >= top + h && *y != top + h + h / 2)
            );
        } else {
            let top = result["summary"]["lanes"][0]["top_pixel"].as_u64().unwrap() as u32;
            let y = (top..img.height())
                .max_by_key(|&y| img.get_pixel(img.width() / 2, y).0[1])
                .unwrap();
            let frequency = 20.0
                * 1000.0_f64.powf(1.0 - f64::from(y - top) / f64::from(img.height() - top - 1));
            assert!(
                (frequency - 1000.0).abs() < 40.0,
                "brightest row at {frequency} Hz"
            );
        }
        if let Some(dir) = std::env::var_os("FLOAT_VISUAL_TEST_SAMPLES") {
            std::fs::write(
                std::path::PathBuf::from(dir).join(format!("{kind}.png")),
                base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    result["image"]["data"].as_str().unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
        }
    }
}
