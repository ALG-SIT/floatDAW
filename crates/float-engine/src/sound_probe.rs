//! Isolated, non-RT audition of one captured foreign instrument state.

use float_core::{PluginBackendKind, PluginId, SampleTime, TICKS_PER_QUARTER, TempoMap};
use float_plugin_sandbox::{
    PluginStateRestoreOutcome, SandboxBusBuffer, SandboxBusRole, SandboxGainChain,
    SandboxNoteEvent, SandboxOfflineBlockOutcome, SandboxPrepareOptions, SandboxTransportInfo,
    TRANSPORT_FLAG_PLAYING, TRANSPORT_FLAG_VALID,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Identity of the reproducible dry audition phrase.
pub const PLUGIN_SOUND_PROBE_VERSION: &str = "dry-multiregister-v1";
/// Audition sample rate; unrelated to the open project's device rate.
pub const PLUGIN_SOUND_PROBE_RATE: u32 = 48_000;
const BLOCK: usize = 256;
const SECONDS: usize = 12;

/// One note in the versioned audition phrase, in sample frames.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginSoundProbeNote {
    /// MIDI key.
    pub key: u8,
    /// MIDI velocity.
    pub velocity: u8,
    /// First sample frame of the note.
    pub start_frame: usize,
    /// First sample frame after the held note.
    pub end_frame: usize,
}

/// Samples and conditions produced by a fresh, independent sandbox instance.
pub struct PluginSoundProbeAudio {
    /// Dry stereo samples, without loudness normalization or project effects.
    pub samples: Vec<f32>,
    /// Versioned MIDI phrase.
    pub notes: Vec<PluginSoundProbeNote>,
    /// Whether the isolated child completed graceful teardown.
    pub graceful_shutdown: bool,
}

/// A bounded audition failure; no live project state is changed.
#[derive(Debug, thiserror::Error)]
pub enum PluginSoundProbeError {
    /// The selected backend or installed bundle cannot be resolved.
    #[error("instrument backend is unavailable")]
    Unavailable,
    /// The child failed its loading or processing contract.
    #[error("instrument audition failed")]
    Processing,
    /// Captured opaque state could not be fully restored.
    #[error("instrument state was not completely restored")]
    StateRestore,
    /// The selected plug-in is not a MIDI instrument.
    #[error("plug-in is not a MIDI instrument")]
    NotInstrument,
    /// The runtime closed while the audition was queued or rendering.
    #[error("instrument audition was cancelled")]
    Cancelled,
}

/// Returns the multi-register, two-velocity phrase plus a sustained chord.
pub fn plugin_sound_probe_notes() -> Vec<PluginSoundProbeNote> {
    let rate = PLUGIN_SOUND_PROBE_RATE as usize;
    let mut notes = (0..6)
        .map(|index| PluginSoundProbeNote {
            key: [48, 60, 72][index % 3],
            velocity: if index < 3 { 64 } else { 112 },
            start_frame: index * rate,
            end_frame: index * rate + rate * 7 / 10,
        })
        .collect::<Vec<_>>();
    notes.extend([60, 64, 67].map(|key| PluginSoundProbeNote {
        key,
        velocity: 80,
        start_frame: 6 * rate,
        end_frame: rate * 15 / 2,
    }));
    notes
}

/// Restores and renders a captured state in another child, never in the live graph.
///
/// Call only on a non-RT worker. Warmup is paced in real time for five seconds;
/// all subsequent audio transfers have the sandbox's bounded offline deadline.
/// The main output is preserved; auxiliary buses are processed but not summed.
pub fn render_plugin_sound_probe(
    plugin: &PluginId,
    state: &[u8],
    cancelled: &AtomicBool,
) -> Result<PluginSoundProbeAudio, PluginSoundProbeError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(PluginSoundProbeError::Cancelled);
    }
    if state.is_empty() {
        return Err(PluginSoundProbeError::StateRestore);
    }
    let options = SandboxPrepareOptions {
        sample_rate: f64::from(PLUGIN_SOUND_PROBE_RATE),
        max_block_frames: BLOCK,
        ..Default::default()
    };
    let chain = match plugin.backend {
        PluginBackendKind::Vst3 => {
            let target = float_plugin::resolve_vst3_target(&plugin.id)
                .ok_or(PluginSoundProbeError::Unavailable)?;
            SandboxGainChain::new_vst3_with_options(
                target.bundle,
                target.class_id.as_deref(),
                options,
            )
        }
        PluginBackendKind::Au => SandboxGainChain::new_au_with_options(&plugin.id, options),
        _ => return Err(PluginSoundProbeError::Unavailable),
    }
    .map_err(|_| PluginSoundProbeError::Unavailable)?;
    // Drop always owns/reaps this child, including every early-return path.
    if !chain.is_instrument() {
        return Err(PluginSoundProbeError::NotInstrument);
    }
    if chain
        .load_state_detailed(state)
        .map_err(|_| PluginSoundProbeError::StateRestore)?
        != PluginStateRestoreOutcome::Complete
    {
        return Err(PluginSoundProbeError::StateRestore);
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(PluginSoundProbeError::Cancelled);
    }
    let inputs = chain
        .input_bus_descriptors()
        .iter()
        .filter(|bus| bus.active)
        .map(|bus| SandboxBusBuffer::new(bus.index, bus.channels, BLOCK))
        .collect::<Vec<_>>();
    let outputs = chain
        .output_bus_descriptors()
        .iter()
        .filter(|bus| bus.active)
        .map(|bus| SandboxBusBuffer::new(bus.index, bus.channels, BLOCK))
        .collect::<Vec<_>>();
    let main = chain
        .output_bus_descriptors()
        .iter()
        .filter(|bus| bus.active)
        .position(|bus| bus.role == SandboxBusRole::Main)
        .ok_or(PluginSoundProbeError::Processing)?;
    let started = Instant::now();
    let warmup_blocks = (PLUGIN_SOUND_PROBE_RATE as usize * 5).div_ceil(BLOCK);
    for index in 0..warmup_blocks {
        if cancelled.load(Ordering::Acquire) {
            return Err(PluginSoundProbeError::Cancelled);
        }
        chain
            .process_bus_buffers_offline_block_checked(BLOCK, &inputs, &outputs)
            .map_err(|_| PluginSoundProbeError::Processing)?;
        let deadline = started
            + Duration::from_secs_f64(
                ((index + 1) * BLOCK) as f64 / f64::from(PLUGIN_SOUND_PROBE_RATE),
            );
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    }
    chain
        .rebase_offline_render_after_warmup()
        .map_err(|_| PluginSoundProbeError::Processing)?;
    let notes = plugin_sound_probe_notes();
    let total = PLUGIN_SOUND_PROBE_RATE as usize * SECONDS;
    let tempo = TempoMap::constant(PLUGIN_SOUND_PROBE_RATE, 120.0)
        .map_err(|_| PluginSoundProbeError::Processing)?;
    let mut samples = Vec::with_capacity(total * 2);
    // One extra publication drains the sandbox's one-block output latency.
    for start in (0..total + BLOCK).step_by(BLOCK) {
        if cancelled.load(Ordering::Acquire) {
            return Err(PluginSoundProbeError::Cancelled);
        }
        for note in &notes {
            for (frame, note_on) in [(note.end_frame, false), (note.start_frame, true)] {
                if (start..start + BLOCK).contains(&frame)
                    && !chain.push_note_event(SandboxNoteEvent {
                        channel: 0,
                        sample_offset: (frame - start) as u32,
                        key: note.key,
                        velocity: note.velocity,
                        note_on,
                    })
                {
                    return Err(PluginSoundProbeError::Processing);
                }
            }
        }
        let beat = tempo.sample_to_beat(
            SampleTime::new(start as i64).map_err(|_| PluginSoundProbeError::Processing)?,
        );
        chain.push_transport_info(SandboxTransportInfo {
            sample_rate: f64::from(PLUGIN_SOUND_PROBE_RATE),
            tempo: 120.0,
            project_time_samples: start as i64,
            project_time_music: beat.get() as f64 / TICKS_PER_QUARTER as f64,
            flags: TRANSPORT_FLAG_PLAYING | TRANSPORT_FLAG_VALID,
            ..Default::default()
        });
        match chain
            .process_bus_buffers_offline_block_checked(BLOCK, &inputs, &outputs)
            .map_err(|_| PluginSoundProbeError::Processing)?
        {
            SandboxOfflineBlockOutcome::Priming(_) => {}
            SandboxOfflineBlockOutcome::Ready(block) => {
                let bus = &outputs[main];
                for frame in 0..block.output_frames.min(BLOCK) {
                    let left = f32::from_bits(bus.left()[frame].load(Ordering::Relaxed));
                    let right = if bus.channels() == 2 {
                        f32::from_bits(bus.right()[frame].load(Ordering::Relaxed))
                    } else {
                        left
                    };
                    if !left.is_finite() || !right.is_finite() {
                        return Err(PluginSoundProbeError::Processing);
                    }
                    samples.extend([left, right]);
                }
            }
        }
    }
    if samples.len() < total * 2 {
        return Err(PluginSoundProbeError::Processing);
    }
    samples.truncate(total * 2);
    let graceful_shutdown = chain.shutdown_child_with_status();
    Ok(PluginSoundProbeAudio {
        samples,
        notes,
        graceful_shutdown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_covers_registers_velocities_and_a_release_tail() {
        let notes = plugin_sound_probe_notes();
        assert_eq!(notes.len(), 9);
        for key in [48, 60, 72] {
            for velocity in [64, 112] {
                assert!(
                    notes
                        .iter()
                        .any(|note| note.key == key && note.velocity == velocity)
                );
            }
        }
        assert!(notes.iter().all(|note| note.start_frame < note.end_frame));
        assert_eq!(
            notes
                .iter()
                .filter(|note| note.start_frame == 288_000)
                .count(),
            3
        );
        assert_eq!(notes.iter().map(|note| note.end_frame).max(), Some(360_000));
    }
}
