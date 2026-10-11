//! Derives audio ranges for verification from project state changes.

use float_core::{Clip, ClipExtent, ClipPlacement, Project, TrackId};
use std::collections::HashSet;

/// A changed track and the sample ranges that cover its before/after clips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangedTrack {
    pub track_id: TrackId,
    pub name: String,
    /// Empty when the track has no clips; callers then measure the full render range.
    pub ranges: Vec<SampleRange>,
}

/// Half-open project sample interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SampleRange {
    pub start: u64,
    pub end: u64,
}

/// Find changed tracks and collect affected clip bounds from both snapshots.
///
/// Project-wide timing changes affect every track. Track changes (including
/// effects, mix, automation and routing-relevant state) are detected through
/// the model's structural equality, so raw Commands need no special casing.
pub(crate) fn changed_tracks(before: &Project, after: &Project) -> Vec<ChangedTrack> {
    let timing_changed = before.meta() != after.meta();
    let mut ids = HashSet::new();
    for track in before.tracks().iter().chain(after.tracks()) {
        let old = before.track(track.id());
        let new = after.track(track.id());
        if timing_changed || old != new {
            ids.insert(track.id());
        }
    }
    for route in before
        .mixer()
        .sends()
        .iter()
        .filter(|route| !after.mixer().sends().contains(route))
        .chain(
            after
                .mixer()
                .sends()
                .iter()
                .filter(|route| !before.mixer().sends().contains(route)),
        )
    {
        ids.insert(route.source);
        ids.insert(route.destination);
    }
    let mut ids = ids.into_iter().collect::<Vec<_>>();
    ids.sort_by_key(|id| id.as_uuid());
    ids.into_iter()
        // Deleted tracks have no post-edit signal to analyze; callers retain
        // them separately for structural verification.
        .filter(|id| after.track(*id).is_some())
        .map(|id| {
            let old = before.track(id);
            let new = after.track(id);
            let name = new.map_or_else(|| "track".into(), |track| track.name().to_owned());
            let mut ranges = old
                .into_iter()
                .flat_map(|track| {
                    track
                        .clips()
                        .iter()
                        .filter_map(|clip| clip_range(clip, before))
                })
                .chain(new.into_iter().flat_map(|track| {
                    track
                        .clips()
                        .iter()
                        .filter_map(|clip| clip_range(clip, after))
                }))
                .collect::<Vec<_>>();
            ranges.sort_unstable();
            ranges.dedup();
            ChangedTrack {
                track_id: id,
                name,
                ranges,
            }
        })
        .collect()
}

/// Track identifiers removed by the edit, retained for structural verification.
pub(crate) fn deleted_tracks(before: &Project, after: &Project) -> Vec<TrackId> {
    before
        .tracks()
        .iter()
        .filter(|track| after.track(track.id()).is_none())
        .map(|track| track.id())
        .collect()
}

/// Split a measured interval into contiguous chunks no longer than `max_len`.
pub(crate) fn split_range(range: SampleRange, max_len: u64) -> Vec<SampleRange> {
    if max_len == 0 || range.end <= range.start {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut start = range.start;
    while start < range.end {
        let end = start.saturating_add(max_len).min(range.end);
        chunks.push(SampleRange { start, end });
        start = end;
    }
    chunks
}

/// Covers baseline audio and all affected ranges, including edits beyond the old end.
pub(crate) fn covering_range(ranges: impl IntoIterator<Item = SampleRange>) -> Option<SampleRange> {
    let mut ranges = ranges.into_iter();
    let first = ranges.next()?;
    Some(ranges.fold(first, |covered, next| SampleRange {
        start: covered.start.min(next.start),
        end: covered.end.max(next.end),
    }))
}

fn clip_range(clip: &Clip, project: &Project) -> Option<SampleRange> {
    let start = clip
        .placement
        .resolve_to_sample(project.meta().tempo_map())
        .get();
    let end = match clip.extent {
        ClipExtent::Samples { len } => start.checked_add(len)?,
        ClipExtent::Musical { len } => {
            let ClipPlacement::Musical { start: beat } = clip.placement else {
                return None;
            };
            let end = beat.checked_add(len.get()).ok()?;
            project.meta().tempo_map().beat_to_sample(end).get()
        }
    };
    Some(SampleRange {
        start: u64::try_from(start).ok()?,
        end: u64::try_from(end).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use float_core::{
        BeatTick, ClipContent, ClipFades, ClipId, Db, EffectInstance, MidiClipContent, MixerState,
        Note, PluginBackendKind, PluginId, ProjectId, ProjectMeta, TempoMap, TimeSignature, Track,
        TrackKind, TrackMixState,
    };
    use std::collections::BTreeSet;
    use uuid::Uuid;

    fn fixture_project(
        tempo: f64,
        lead_notes: Vec<Note>,
        bass_volume: f64,
    ) -> (Project, TrackId, TrackId, TrackId) {
        let sample_rate = 48_000;
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(0x1100)),
            sample_rate,
            TempoMap::constant(sample_rate, tempo).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let lead = TrackId::from_uuid(Uuid::from_u128(0x1101));
        let bass = TrackId::from_uuid(Uuid::from_u128(0x1102));
        let bus = TrackId::from_uuid(Uuid::from_u128(0x1103));
        let clip = float_core::Clip::new(
            ClipId::from_uuid(Uuid::from_u128(0x1104)),
            ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            ClipExtent::Musical {
                len: BeatTick::new(1_920_000).unwrap(),
            },
            ClipContent::Midi(MidiClipContent {
                notes: lead_notes,
                events: Vec::new(),
                local_start: BeatTick::ZERO,
                local_len: BeatTick::new(1_920_000).unwrap(),
            }),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let lead_track = Track::with_clips(
            lead,
            TrackKind::Midi,
            "Lead",
            vec![clip],
            TrackMixState::default(),
        );
        let bass_track = Track::from_parts(
            bass,
            TrackKind::Midi,
            "Bass",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            TrackMixState {
                volume: Db::new(bass_volume).unwrap(),
                ..TrackMixState::default()
            },
        );
        let bus_track = Track::new(bus, TrackKind::Bus, "Hall");
        let project = Project::new(
            meta,
            vec![lead_track, bass_track, bus_track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        (project, lead, bass, bus)
    }

    #[test]
    fn splits_long_measurement_ranges_without_gaps_or_overlaps() {
        let chunks = split_range(SampleRange { start: 17, end: 92 }, 30);
        assert_eq!(
            chunks,
            vec![
                SampleRange { start: 17, end: 47 },
                SampleRange { start: 47, end: 77 },
                SampleRange { start: 77, end: 92 },
            ]
        );
    }

    #[test]
    fn invalid_or_empty_limits_do_not_produce_ranges() {
        assert!(split_range(SampleRange { start: 0, end: 10 }, 0).is_empty());
        assert!(split_range(SampleRange { start: 10, end: 10 }, 4).is_empty());
        assert!(split_range(SampleRange { start: 11, end: 10 }, 4).is_empty());
    }

    #[test]
    fn raw_lead_note_removal_is_found_while_unchanged_bass_is_not_selected() {
        let note = Note::new(BeatTick::ZERO, BeatTick::new(480_000).unwrap(), 72, 96);
        let (before, lead, bass, _) = fixture_project(120.0, vec![note], 0.0);
        let (after, _, _, _) = fixture_project(120.0, Vec::new(), 0.0);
        let changed = changed_tracks(&before, &after);
        assert_eq!(
            changed
                .iter()
                .map(|track| track.track_id.as_uuid())
                .collect::<BTreeSet<_>>(),
            [lead].into_iter().map(|id| id.as_uuid()).collect()
        );
        assert!(
            after.track(bass).is_some(),
            "the Bass remains in the project"
        );
        assert!(
            changed
                .iter()
                .find(|track| track.track_id == lead)
                .unwrap()
                .ranges
                .iter()
                .any(|range| range.end > range.start)
        );
    }

    #[test]
    fn mix_and_effect_changes_are_detected() {
        let (before, lead, bass, _) = fixture_project(120.0, Vec::new(), 0.0);
        let (mix_changed, _, _, _) = fixture_project(120.0, Vec::new(), -3.0);
        assert_eq!(changed_tracks(&before, &mix_changed)[0].track_id, bass);

        let effect = EffectInstance::new(
            float_core::InstanceId::from_uuid(Uuid::from_u128(0x1110)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "test.effect".into(),
            },
            "Test effect",
            0,
        );
        let lead_with_effect = Track::from_parts(
            lead,
            TrackKind::Midi,
            "Lead",
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        let with_effect = Project::new(
            before.meta().clone(),
            vec![
                lead_with_effect,
                before.track(bass).unwrap().clone(),
                before.tracks()[2].clone(),
            ],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(changed_tracks(&before, &with_effect)[0].track_id, lead);
    }

    #[test]
    fn timing_change_marks_every_track_and_uses_each_snapshot_tempo_for_ranges() {
        let note = Note::new(BeatTick::ZERO, BeatTick::new(480_000).unwrap(), 72, 96);
        let (before, lead, bass, bus) = fixture_project(120.0, vec![note], 0.0);
        let (after, _, _, _) = fixture_project(60.0, vec![note], 0.0);
        let changed = changed_tracks(&before, &after);
        assert_eq!(
            changed
                .iter()
                .map(|track| track.track_id.as_uuid())
                .collect::<BTreeSet<_>>(),
            [lead, bass, bus]
                .into_iter()
                .map(|id| id.as_uuid())
                .collect()
        );
        let lead_ranges = &changed
            .iter()
            .find(|track| track.track_id == lead)
            .unwrap()
            .ranges;
        let lead_range = *lead_ranges.iter().max_by_key(|range| range.end).unwrap();
        assert_eq!(lead_range.end, 96_000);
        let old_end = clip_range(&before.track(lead).unwrap().clips()[0], &before)
            .unwrap()
            .end;
        assert!(lead_ranges.iter().any(|range| range.end > old_end));
    }

    #[test]
    fn selected_track_deletion_allows_only_its_automatic_incoming_send_removal() {
        use float_core::{SendRoute, Track};
        let (base, lead, bass, bus) = fixture_project(120.0, Vec::new(), 0.0);
        let incoming = SendRoute {
            source: bass,
            destination: lead,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        };
        let altered_send = SendRoute {
            destination: bus,
            ..incoming.clone()
        };
        let with_send = Project::new(
            base.meta().clone(),
            base.tracks().to_vec(),
            MixerState::with_sends(None, vec![incoming.clone()]),
            Vec::new(),
        )
        .unwrap();
        let remaining_tracks = with_send
            .tracks()
            .iter()
            .filter(|track| track.id() != lead)
            .cloned()
            .collect::<Vec<_>>();
        let deleted = Project::new(
            with_send.meta().clone(),
            remaining_tracks.clone(),
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        assert!(super::super::scope_violation(&with_send, &deleted, lead).is_none());

        let changed_route = Project::new(
            with_send.meta().clone(),
            remaining_tracks.clone(),
            MixerState::with_sends(None, vec![altered_send]),
            Vec::new(),
        )
        .unwrap();
        assert!(super::super::scope_violation(&with_send, &changed_route, lead).is_some());

        let master_track = Track::new(lead, TrackKind::Master, "Master");
        let master = Project::new(
            with_send.meta().clone(),
            vec![
                master_track,
                Track::new(bass, TrackKind::Midi, "Bass"),
                Track::new(bus, TrackKind::Bus, "Hall"),
            ],
            MixerState::with_sends(Some(lead), Vec::new()),
            Vec::new(),
        )
        .unwrap();
        let master_deleted = Project::new(
            master.meta().clone(),
            remaining_tracks,
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        assert!(super::super::scope_violation(&master, &master_deleted, lead).is_some());

        let other_changed = Project::new(
            with_send.meta().clone(),
            vec![
                Track::new(bass, TrackKind::Midi, "Bass changed"),
                Track::new(bus, TrackKind::Bus, "Hall"),
            ],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        assert!(super::super::scope_violation(&with_send, &other_changed, lead).is_some());
    }

    #[test]
    fn draft_mix_range_includes_a_new_tail_beyond_the_baseline() {
        let range = covering_range([
            SampleRange { start: 0, end: 400 },
            SampleRange {
                start: 900,
                end: 1200,
            },
        ]);
        assert_eq!(
            range,
            Some(SampleRange {
                start: 0,
                end: 1200
            })
        );
    }
}
