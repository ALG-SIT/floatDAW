use super::*;
use crate::{AudioClipContent, ClipFades, Command, Edge, StretchMode, TrimClip};

fn repeat_tail(reversed: bool, skip_pass: bool) -> Project {
    let project_id = ProjectId::from_uuid(Uuid::from_u128(801));
    let track_id = TrackId::from_uuid(Uuid::from_u128(802));
    let clip_id = ClipId::from_uuid(Uuid::from_u128(803));
    let media_id = MediaId::from_uuid(Uuid::from_u128(804));
    let source_len = 48_008;
    let audio = AudioClipContent::new(
        media_id,
        SampleTime::new(48_000).unwrap(),
        source_len,
        StretchMode::None,
    )
    .unwrap();
    let mut clip = Clip::new(
        clip_id,
        ClipPlacement::Absolute {
            start: SampleTime::new(24_000).unwrap(),
        },
        ClipExtent::Samples { len: source_len },
        ClipContent::Audio(audio),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    clip.reversed = reversed;
    let mut project = Project::new(
        ProjectMeta::new(
            1,
            project_id,
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![Track::with_clips(
            track_id,
            TrackKind::Audio,
            "Audio",
            vec![clip],
            TrackMixState::default(),
        )],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/source.wav",
            "c".repeat(64),
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let mut trim = |edge, len| {
        crate::command::apply_command(
            &Command::TrimClip(TrimClip {
                clip: clip_id,
                edge,
                new_length: DurationValue::Samples(len),
            }),
            &mut project,
        )
        .unwrap();
    };
    trim(Edge::Start, 24_004);
    trim(Edge::LoopEnd, 48_008);
    if skip_pass {
        trim(Edge::Start, 24_004);
    }
    project.validate().unwrap();
    project.resample(44_100).unwrap()
}

#[test]
fn resample_tail_repeat_uses_shared_source_endpoint() {
    let project = repeat_tail(false, false);
    let clip = &project.tracks()[0].clips()[0];
    let ClipContent::Audio(audio) = &clip.content else {
        unreachable!()
    };
    assert_eq!(audio.source_start.get(), 44_100 + 22_054);
    assert_eq!(audio.source_len, 22_053);
    assert_eq!(clip.region_window().unwrap().period, Some(22_053));
}

#[test]
fn resample_reverse_repeat_keeps_low_edge_and_pass_phase() {
    let project = repeat_tail(true, true);
    let clip = &project.tracks()[0].clips()[0];
    let ClipContent::Audio(audio) = &clip.content else {
        unreachable!()
    };
    assert_eq!(audio.source_start.get(), 44_100);
    assert_eq!(audio.source_len, 22_053);
    let window = clip.region_window().unwrap();
    assert_eq!(window.offset, 22_053);
    assert_eq!(window.max_length, Some(22_054));
    assert_eq!(clip.extent, ClipExtent::Samples { len: 22_054 });
}
