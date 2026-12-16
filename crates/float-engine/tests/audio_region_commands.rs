//! CommandBus edits must preserve the actual rendered source frames, including on Undo.
use float_core::*;
use float_engine::{GraphCompiler, PlaybackMedia};
use float_media::MediaBuffer;
use std::sync::Arc;
use uuid::Uuid;

fn id() -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(3))
}

fn fixture(
    len: i64,
    mode: StretchMode,
    setup: impl FnOnce(&mut Clip),
) -> (CommandBus, PlaybackMedia) {
    let media = MediaId::from_uuid(Uuid::from_u128(4));
    let mut clip = Clip::new(
        id(),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(AudioClipContent::new(media, SampleTime::ZERO, len, mode).unwrap()),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    setup(&mut clip);
    let track = Track::with_clips(
        TrackId::from_uuid(Uuid::from_u128(2)),
        TrackKind::Audio,
        "Audio",
        vec![clip],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(1)),
        48000,
        TempoMap::constant(48000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let asset = MediaAsset::new(
        media,
        None,
        "media/source.wav",
        "hash",
        MediaStorageMode::CopiedOriginal,
    );
    let project = Project::new(meta, vec![track], MixerState::default(), vec![asset]).unwrap();
    let samples: Arc<[f32]> = (1..=len).map(|n| n as f32 / len.max(16) as f32).collect();
    let buffer = MediaBuffer::new(samples, 1, 48000).unwrap();
    (
        CommandBus::new(project),
        PlaybackMedia::from([(media, buffer)]),
    )
}

fn sound(bus: &CommandBus, media: &PlaybackMedia) -> String {
    let graph = GraphCompiler::new()
        .compile(bus.project(), media, 1)
        .unwrap();
    let mut out = [0.0; 32];
    graph.render_offline_block(0, &mut out);
    out.chunks_exact(2)
        .map(|pair| {
            assert_eq!(pair[0], pair[1]);
            let n = (pair[0] * 16.0).round();
            assert!((pair[0] - n / 16.0).abs() < 1e-6);
            if n == 0.0 {
                '.'
            } else {
                (b'@' + n as u8) as char
            }
        })
        .collect()
}

fn trim(edge: Edge, len: i64) -> Command {
    Command::TrimClip(TrimClip {
        clip: id(),
        edge,
        new_length: DurationValue::Samples(len),
    })
}

fn split(at: i64) -> Command {
    Command::SplitClip(SplitClip {
        clip: id(),
        right_clip: ClipId::from_uuid(Uuid::from_u128(5)),
        at: DurationValue::Samples(at),
    })
}

fn check(len: i64, mode: StretchMode, steps: Vec<(Command, &str)>) {
    let (mut bus, media) = fixture(len, mode, |_| {});
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
    let mut history = Vec::new();
    for (command, expected) in steps {
        history.push((bus.project().tracks().to_vec(), sound(&bus, &media)));
        bus.apply_batch(
            Batch::new("edit", vec![command]),
            ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone()),
        )
        .unwrap();
        assert_eq!(sound(&bus, &media), format!("{expected:.<16}"));
    }
    for (tracks, prior) in history.into_iter().rev() {
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks(), tracks);
        assert_eq!(sound(&bus, &media), prior);
    }
}

fn check_legacy_musical_loop(mode: StretchMode, period: i64) {
    let beat = |ticks| BeatTick::new(ticks).unwrap();
    let q = TICKS_PER_QUARTER;
    let (mut bus, media) = fixture(24_000, mode, |clip| {
        clip.placement = ClipPlacement::Musical {
            start: BeatTick::ZERO,
        };
        clip.extent = ClipExtent::Musical { len: beat(3 * q) };
        let ClipContent::Audio(audio) = &mut clip.content else {
            unreachable!()
        };
        audio.looped = true;
    });
    let render = |bus: &CommandBus| {
        let graph = GraphCompiler::new()
            .compile(bus.project(), &media, 1)
            .unwrap();
        let mut out = vec![0.0; 72_000 * 2];
        graph.render_offline_block(0, &mut out);
        out
    };
    let before = render(&bus);
    assert!(before[48_000 * 2..].iter().any(|&x| x != 0.0));
    // Cut inside a repeated pass, not at the beginning of the source.
    let cut = q + q / 4;
    let right = ClipId::from_uuid(Uuid::from_u128(5));
    let trim = Command::TrimClip(TrimClip {
        clip: id(),
        edge: Edge::Start,
        new_length: DurationValue::Musical(beat(3 * q - cut)),
    });
    let split = Command::SplitClip(SplitClip {
        clip: id(),
        right_clip: right,
        at: DurationValue::Musical(beat(cut)),
    });
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
    for (command, edited, silence) in [(trim, id(), 30_000), (split, right, 0)] {
        bus.apply_batch(
            Batch::new("edit", vec![command]),
            ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone()),
        )
        .unwrap();
        let window = bus
            .project()
            .clip(edited)
            .unwrap()
            .1
            .region_window()
            .unwrap();
        assert_eq!((window.period, window.offset), (Some(period), cut));
        let after = render(&bus);
        for (i, (&actual, &original)) in after.iter().zip(&before).enumerate() {
            let frame = i / 2;
            let expected = if frame < silence { 0.0 } else { original };
            assert_eq!(actual, expected, "{mode:?} clip={edited:?} frame={frame}");
        }
        bus.undo(&policy, false).unwrap();
        assert!(render(&bus) == before);
    }
}

#[test]
fn legacy_musical_loop_native_keeps_source_phase() {
    check_legacy_musical_loop(StretchMode::None, TICKS_PER_QUARTER);
}

#[test]
fn legacy_musical_loop_rate_keeps_rendered_phase() {
    check_legacy_musical_loop(StretchMode::Rate(0.75), 3 * TICKS_PER_QUARTER / 4);
}

#[test]
fn paste_trimmed_repeat_preserves_copy_time_phase_after_cut() {
    let (mut bus, media) = fixture(4, StretchMode::None, |_| {});
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
    let context = || ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone());
    bus.apply_batch(
        Batch::new("repeat", vec![trim(Edge::LoopEnd, 7), trim(Edge::Start, 4)]),
        context(),
    )
    .unwrap();
    let (track, source) = bus.project().clip(id()).unwrap();
    let revision = bus.revision().get();
    assert_eq!(source.region_window().unwrap().offset, 3);
    assert_eq!(sound(&bus, &media), "...DABC.........");
    bus.apply_batch(
        Batch::new("cut", vec![Command::DeleteClip(DeleteClip { clip: id() })]),
        context(),
    )
    .unwrap();
    let paste: Command = serde_json::from_value(serde_json::json!({
        "kind": "duplicate_clip", "payload": {
            "source_clip_id": id(), "new_clip_id": ClipId::from_uuid(Uuid::from_u128(5)),
            "target_track_id": track, "at": {"type": "absolute", "start": 0},
            "clipboard": {"revision": revision}
        }
    }))
    .unwrap();
    bus.apply_batch(Batch::new("paste", vec![paste]), context())
        .unwrap();
    assert_eq!(sound(&bus, &media), "DABC............");
    bus.undo(&policy, false).unwrap();
    assert_eq!(sound(&bus, &media), "................");
}

#[test]
fn split_inside_repeat_preserves_both_passes() {
    check(
        4,
        StretchMode::None,
        vec![
            (trim(Edge::LoopEnd, 12), "ABCDABCDABCD"),
            (split(5), "ABCDABCDABCD"),
        ],
    );
}

#[test]
fn reverse_trimmed_window_then_shorten_left() {
    check(
        8,
        StretchMode::None,
        vec![
            (trim(Edge::End, 7), "ABCDEFG"),
            (
                Command::SetClipReversed(SetClipReversed {
                    clip_id: id(),
                    reversed: true,
                }),
                "GFEDCBA",
            ),
            (trim(Edge::Start, 6), ".FEDCBA"),
        ],
    );
}

#[test]
fn split_forward_trimmed_window_preserves_playback_order() {
    check(
        8,
        StretchMode::None,
        vec![(trim(Edge::End, 7), "ABCDEFG"), (split(3), "ABCDEFG")],
    );
}

#[test]
fn split_reversed_trimmed_window_preserves_playback_order() {
    check(
        8,
        StretchMode::None,
        vec![
            (trim(Edge::End, 7), "ABCDEFG"),
            (
                Command::SetClipReversed(SetClipReversed {
                    clip_id: id(),
                    reversed: true,
                }),
                "GFEDCBA",
            ),
            (split(3), "GFEDCBA"),
        ],
    );
}

#[test]
fn reverse_keeps_the_trimmed_pass_across_further_loop_edits() {
    check(
        8,
        StretchMode::None,
        vec![
            (trim(Edge::End, 4), "ABCD"),
            (trim(Edge::LoopEnd, 12), "ABCDABCDABCD"),
            (
                Command::SetClipReversed(SetClipReversed {
                    clip_id: id(),
                    reversed: true,
                }),
                "DCBADCBADCBA",
            ),
            (trim(Edge::Start, 11), ".CBADCBADCBA"),
            (split(5), ".CBADCBADCBA"),
        ],
    );
}

#[test]
fn reapplying_fit_keeps_hidden_source() {
    check(
        8,
        StretchMode::FitMusicalLength,
        vec![
            (trim(Edge::End, 7), "ABCDEFG"),
            (
                Command::SetClipStretch(SetClipStretch {
                    clip_id: id(),
                    mode: StretchMode::FitMusicalLength,
                    factor: 1.0,
                }),
                "ABCDEFG",
            ),
            (trim(Edge::End, 8), "ABCDEFGH"),
        ],
    );
}
