//! v3 §5 Phase 0 Track(ClipPlayer→Gain/Pan→Mute/Solo)→Master graph compiler.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use float_core::{
    BeatTick, ClipExtent, ClipPlacement, DurationValue, Fade, FadeCurve, MediaId, Project,
    StretchMode, TrackId, TrackKind,
};
use float_media::MediaBuffer;
use thiserror::Error;

use crate::{BlockEvent, RtEvent, RtTrackParameter};

/// Service-owned project media buffers available to `GraphCompiler`.
pub type PlaybackMedia = HashMap<MediaId, MediaBuffer>;

/// v3 §5 graph compilation failure.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum GraphCompileError {
    /// An audio clip referenced a buffer not loaded by the media Service.
    #[error("media {0:?} is not loaded for playback")]
    MissingMedia(MediaId),
    /// A proxy did not match the project timeline sample rate.
    #[error("media {media:?} has sample rate {actual}, expected {expected}")]
    SampleRateMismatch {
        /// Media with the mismatched proxy.
        media: MediaId,
        /// Project timeline rate.
        expected: u32,
        /// Loaded proxy rate.
        actual: u32,
    },
    /// Phase 0 playback encountered a later-phase stretch mode.
    #[error("clip time stretching is not implemented in Phase 0")]
    UnsupportedStretch,
    /// A timeline value overflowed or could not be represented.
    #[error("invalid compiled timeline range")]
    InvalidTimelineRange,
}

/// v3 §5 Service-side compiler from immutable Project snapshot to direct RT references.
#[derive(Default)]
pub struct GraphCompiler;

impl GraphCompiler {
    /// Creates a stateless Phase 0 compiler.
    pub const fn new() -> Self {
        Self
    }

    /// Resolves every clip placement and embeds media `Arc` references into the graph.
    pub fn compile(
        &self,
        project: &Project,
        media: &PlaybackMedia,
        generation: u64,
    ) -> Result<CompiledGraph, GraphCompileError> {
        let any_solo = project
            .tracks()
            .iter()
            .any(|track| track.kind() == TrackKind::Audio && track.solo());
        let mut tracks = Vec::new();
        for track in project
            .tracks()
            .iter()
            .filter(|track| track.kind() == TrackKind::Audio)
        {
            let mut clips = Vec::new();
            for clip in track.clips() {
                let float_core::ClipContent::Audio(audio) = &clip.content else {
                    continue;
                };
                if audio.stretch != StretchMode::None {
                    return Err(GraphCompileError::UnsupportedStretch);
                }
                let buffer = media
                    .get(&audio.media_id)
                    .ok_or(GraphCompileError::MissingMedia(audio.media_id))?;
                if buffer.sample_rate() != project.meta().sample_rate() {
                    return Err(GraphCompileError::SampleRateMismatch {
                        media: audio.media_id,
                        expected: project.meta().sample_rate(),
                        actual: buffer.sample_rate(),
                    });
                }
                let timeline_start = clip
                    .placement
                    .resolve_to_sample(project.meta().tempo_map())
                    .get();
                let timeline_len = resolve_extent_samples(
                    clip.placement,
                    clip.extent,
                    project.meta().tempo_map(),
                )?;
                let source_start = usize::try_from(audio.source_start.get())
                    .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                let source_len = usize::try_from(audio.source_len)
                    .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                let fade_in = resolve_fade_samples(
                    clip.fades.fade_in,
                    clip.placement,
                    project.meta().tempo_map(),
                )?;
                let fade_out = resolve_fade_samples(
                    clip.fades.fade_out,
                    clip.placement,
                    project.meta().tempo_map(),
                )?;
                clips.push(CompiledClip {
                    timeline_start,
                    timeline_len,
                    source_start,
                    source_len,
                    samples: buffer.shared_samples(),
                    channels: buffer.channels(),
                    gain: db_to_gain(clip.gain.get()),
                    fade_in,
                    fade_out,
                });
            }
            tracks.push(CompiledTrack {
                id: track.id(),
                clips,
                gain_db_bits: AtomicU64::new(track.volume().get().to_bits()),
                pan_bits: AtomicU64::new(track.pan().get().to_bits()),
                mute: track.mute(),
                audible_by_solo: !any_solo || track.solo(),
            });
        }
        Ok(CompiledGraph {
            generation,
            tracks,
            drop_audit: Arc::new(AtomicBool::new(false)),
        })
    }
}

/// Prebuilt Phase 0 RT graph. It performs no allocation, locking, lookup, or I/O.
pub struct CompiledGraph {
    generation: u64,
    tracks: Vec<CompiledTrack>,
    drop_audit: Arc<AtomicBool>,
}

impl CompiledGraph {
    /// Returns the monotonically increasing Service compilation generation.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn drop_audit(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.drop_audit)
    }

    pub(crate) fn render_block(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        events: &mut crate::event::RtEventReceiver,
    ) {
        output.fill(0.0);
        let frames = output.len() / 2;
        for frame_offset in 0..frames {
            while events
                .peek()
                .is_some_and(|event| event.sample_offset as usize <= frame_offset)
            {
                if let Some(event) = events.pop() {
                    self.apply_event(event);
                }
            }
            let Some(timeline_sample) = timeline_start.checked_add(frame_offset as u64) else {
                break;
            };
            let Ok(timeline_sample) = i64::try_from(timeline_sample) else {
                break;
            };
            let mut left = 0.0;
            let mut right = 0.0;
            for track in &self.tracks {
                track.render_sample(timeline_sample, &mut left, &mut right);
            }
            output[frame_offset * 2] = left;
            output[frame_offset * 2 + 1] = right;
        }
    }

    fn apply_event(&self, event: BlockEvent) {
        match event.event {
            RtEvent::SetParam {
                track,
                parameter,
                value,
            } => {
                if let Some(track) = self.tracks.iter().find(|candidate| candidate.id == track) {
                    match parameter {
                        RtTrackParameter::GainDb => {
                            track.gain_db_bits.store(value.to_bits(), Ordering::Release);
                        }
                        RtTrackParameter::Pan => {
                            track.pan_bits.store(value.to_bits(), Ordering::Release);
                        }
                    }
                }
            }
        }
    }
}

impl Drop for CompiledGraph {
    fn drop(&mut self) {
        assert!(
            !self.drop_audit.swap(true, Ordering::AcqRel),
            "compiled graph dropped more than once"
        );
    }
}

struct CompiledTrack {
    id: TrackId,
    clips: Vec<CompiledClip>,
    gain_db_bits: AtomicU64,
    pan_bits: AtomicU64,
    mute: bool,
    audible_by_solo: bool,
}

impl CompiledTrack {
    fn render_sample(&self, timeline_sample: i64, left: &mut f32, right: &mut f32) {
        if self.mute || !self.audible_by_solo {
            return;
        }
        let mut track_left = 0.0;
        let mut track_right = 0.0;
        for clip in &self.clips {
            clip.render_sample(timeline_sample, &mut track_left, &mut track_right);
        }
        let gain_db = f64::from_bits(self.gain_db_bits.load(Ordering::Acquire));
        let gain = db_to_gain(gain_db);
        let pan = f64::from_bits(self.pan_bits.load(Ordering::Acquire)) as f32;
        let left_pan = if pan > 0.0 { 1.0 - pan } else { 1.0 };
        let right_pan = if pan < 0.0 { 1.0 + pan } else { 1.0 };
        *left += apply_gain(track_left, gain * left_pan);
        *right += apply_gain(track_right, gain * right_pan);
    }
}

struct CompiledClip {
    timeline_start: i64,
    timeline_len: usize,
    source_start: usize,
    source_len: usize,
    samples: Arc<[f32]>,
    channels: u16,
    gain: f32,
    fade_in: Option<CompiledFade>,
    fade_out: Option<CompiledFade>,
}

impl CompiledClip {
    fn render_sample(&self, timeline_sample: i64, left: &mut f32, right: &mut f32) {
        let relative = timeline_sample.saturating_sub(self.timeline_start);
        let Ok(relative) = usize::try_from(relative) else {
            return;
        };
        if relative >= self.timeline_len || relative >= self.source_len {
            return;
        }
        let Some(source_frame) = self.source_start.checked_add(relative) else {
            return;
        };
        let channels = usize::from(self.channels);
        let Some(index) = source_frame.checked_mul(channels) else {
            return;
        };
        if index >= self.samples.len() {
            return;
        }
        let source_left = self.samples[index];
        let source_right = if channels == 1 {
            source_left
        } else {
            *self.samples.get(index + 1).unwrap_or(&0.0)
        };
        let fade = self.fade_gain(relative);
        let gain = self.gain * fade;
        *left += apply_gain(source_left, gain);
        *right += apply_gain(source_right, gain);
    }

    fn fade_gain(&self, relative: usize) -> f32 {
        let mut gain = 1.0;
        if let Some(fade) = self.fade_in
            && fade.samples > 0
            && relative < fade.samples
        {
            gain *= fade.value((relative + 1) as f32 / fade.samples as f32);
        }
        if let Some(fade) = self.fade_out
            && fade.samples > 0
        {
            let remaining = self.timeline_len.saturating_sub(relative);
            if remaining <= fade.samples {
                gain *= fade.value(remaining as f32 / fade.samples as f32);
            }
        }
        gain
    }
}

#[derive(Clone, Copy)]
struct CompiledFade {
    samples: usize,
    curve: FadeCurve,
}

impl CompiledFade {
    fn value(self, progress: f32) -> f32 {
        match self.curve {
            FadeCurve::Linear => progress,
            FadeCurve::EqualPower => (progress * std::f32::consts::FRAC_PI_2).sin(),
        }
    }
}

fn resolve_extent_samples(
    placement: ClipPlacement,
    extent: ClipExtent,
    tempo_map: &float_core::TempoMap,
) -> Result<usize, GraphCompileError> {
    match extent {
        ClipExtent::Samples { len } => {
            usize::try_from(len).map_err(|_| GraphCompileError::InvalidTimelineRange)
        }
        ClipExtent::Musical { len } => {
            let start_beat = match placement {
                ClipPlacement::Musical { start } => start,
                ClipPlacement::Absolute { start } => tempo_map.sample_to_beat(start),
            };
            let end_tick = start_beat
                .get()
                .checked_add(len.get())
                .and_then(|value| BeatTick::new(value).ok())
                .ok_or(GraphCompileError::InvalidTimelineRange)?;
            let start_sample = placement.resolve_to_sample(tempo_map).get();
            let end_sample = tempo_map.beat_to_sample(end_tick).get();
            usize::try_from(end_sample.saturating_sub(start_sample))
                .map_err(|_| GraphCompileError::InvalidTimelineRange)
        }
    }
}

fn resolve_fade_samples(
    fade: Option<Fade>,
    placement: ClipPlacement,
    tempo_map: &float_core::TempoMap,
) -> Result<Option<CompiledFade>, GraphCompileError> {
    fade.map(|fade| {
        let samples = match fade.len {
            DurationValue::Samples(samples) => {
                usize::try_from(samples).map_err(|_| GraphCompileError::InvalidTimelineRange)?
            }
            DurationValue::Musical(len) => {
                resolve_extent_samples(placement, ClipExtent::Musical { len }, tempo_map)?
            }
        };
        Ok(CompiledFade {
            samples,
            curve: fade.curve,
        })
    })
    .transpose()
}

fn db_to_gain(db: f64) -> f32 {
    if db == 0.0 {
        1.0
    } else {
        10.0_f64.powf(db / 20.0) as f32
    }
}

fn apply_gain(sample: f32, gain: f32) -> f32 {
    if gain == 1.0 { sample } else { sample * gain }
}
