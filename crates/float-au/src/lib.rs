//! Audio Unit v2 discovery and block-render hosting for macOS.
//!
//! This crate is the only Rust boundary that talks directly to AudioToolbox and
//! AudioUnit C APIs. Callers should keep third-party AU code in a sandbox child.

#![deny(missing_docs)]

use std::cell::UnsafeCell;
use std::sync::Arc;
#[cfg(any(target_os = "macos", test))]
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use thiserror::Error;

/// Four-character AudioUnit type/subtype/manufacturer code.
pub type FourCc = u32;

/// Callback used by the child-owned AU editor to report bounded GUI events.
pub type EditorEventCallback = extern "C" fn(*mut std::ffi::c_void, u32, u32, f64, u64);

/// Maximum number of AU audio elements accepted by this adapter.
pub const MAX_AUDIO_BUSES: usize = 16;

/// AU automation interpolation. Values use the AU's display domain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AuAutomationCurve {
    /// Linear interpolation.
    Linear,
    /// Power interpolation with a finite positive exponent.
    Power(f64),
    /// Hold the old value through `start - 1`, then change at `start`.
    Step,
}

/// A block-local AU parameter automation segment over `[start, end)`.
/// Linear and Power segments with one sample emit `to` at `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AuAutomationSegment {
    /// AU parameter identifier.
    pub parameter_id: u32,
    /// First affected sample.
    pub start: u32,
    /// End sample offset, exclusive.
    pub end: u32,
    /// Start display-domain value.
    pub from: f64,
    /// End display-domain value.
    pub to: f64,
    /// Minimum value reported by the AU parameter metadata.
    pub min_value: f64,
    /// Maximum value reported by the AU parameter metadata.
    pub max_value: f64,
    /// Curve.
    pub curve: AuAutomationCurve,
}

/// Immutable automation points prepared off the audio thread.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedAuAutomation {
    points: Vec<(u32, u32, f64)>,
    extra: Vec<u8>,
    capacity: AuAutomationCapacity,
    frame_count: u32,
    subspan_boundaries: Vec<u32>,
}

impl PreparedAuAutomation {
    /// Returns the immutable points prepared for the original quantum.
    pub fn points(&self) -> &[(u32, u32, f64)] {
        &self.points
    }

    /// Returns the original quantum frame count.
    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    /// Returns the immutable internal boundaries used to validate prepared subspans.
    pub fn subspan_boundaries(&self) -> &[u32] {
        &self.subspan_boundaries
    }

    /// Returns the checked capacity measured from the exact points applied by this object.
    pub fn capacity(&self) -> AuAutomationCapacity {
        self.capacity
    }

    /// Returns the immutable auxiliary bytes retained with this prepared payload.
    pub fn extra_bytes(&self) -> &[u8] {
        &self.extra
    }
}

/// Independent limits for an AU automation payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuAutomationCapacityLimits {
    /// Maximum generated points.
    pub max_records: usize,
    /// Maximum generated record bytes.
    pub max_record_bytes: usize,
    /// Maximum auxiliary bytes.
    pub max_extra_bytes: usize,
    /// Maximum generated subspans.
    pub max_subspans: usize,
    /// Maximum bytes occupied by subspan descriptors.
    pub max_subspan_bytes: usize,
    /// Maximum aligned total bytes.
    pub max_total_bytes: usize,
    /// Power-of-two payload alignment.
    pub alignment: usize,
}

/// Exact AU automation payload capacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuAutomationCapacity {
    /// Generated point count.
    pub record_count: usize,
    /// Generated record bytes.
    pub record_bytes: usize,
    /// Auxiliary bytes.
    pub extra_bytes: usize,
    /// Number of generated subspans.
    pub subspan_count: usize,
    /// Bytes occupied by subspan descriptors.
    pub subspan_bytes: usize,
    /// Final aligned payload bytes.
    pub total_bytes: usize,
}

/// Default AU automation capacity.
pub const DEFAULT_AU_AUTOMATION_CAPACITY: AuAutomationCapacityLimits = AuAutomationCapacityLimits {
    max_records: MAX_AU_AUTOMATION_POINTS,
    max_record_bytes: MAX_AU_AUTOMATION_POINTS * 40,
    max_extra_bytes: 64 * 1024,
    max_subspans: 4097,
    max_subspan_bytes: 4097 * 64,
    max_total_bytes: 256 * 1024,
    alignment: 64,
};

/// Maximum expanded AU automation points.
pub const MAX_AU_AUTOMATION_POINTS: usize = 4096;

/// Expands bounded AU automation without imposing normalized-domain limits.
pub fn prepare_au_automation(
    segments: &[AuAutomationSegment],
) -> Result<PreparedAuAutomation, AuError> {
    let frames = segments.iter().map(|s| s.end).max().unwrap_or(0);
    prepare_au_automation_bounded(segments, &[], frames, &[], DEFAULT_AU_AUTOMATION_CAPACITY)
}

/// Expands AU segments and boundaries against parameter metadata bounds.
/// `frame_count` defines the block span, including when `segments` is empty. Boundaries must
/// be strictly increasing offsets inside `(0, frame_count)`; parameter records use 40 bytes.
pub fn prepare_au_automation_bounded(
    segments: &[AuAutomationSegment],
    subspan_boundaries: &[u32],
    frame_count: u32,
    extra: &[u8],
    limits: AuAutomationCapacityLimits,
) -> Result<PreparedAuAutomation, AuError> {
    if limits.alignment < 8 || !limits.alignment.is_power_of_two() {
        return Err(AuError::InvalidBuffer);
    }
    let subspan_count = subspan_boundaries
        .len()
        .checked_add(1)
        .ok_or(AuError::InvalidBuffer)?;
    let subspan_bytes = subspan_count
        .checked_mul(64)
        .ok_or(AuError::InvalidBuffer)?;
    if subspan_count > limits.max_subspans
        || subspan_bytes > limits.max_subspan_bytes
        || extra.len() > limits.max_extra_bytes
        || subspan_boundaries
            .iter()
            .any(|&b| b == 0 || b >= frame_count)
        || subspan_boundaries.windows(2).any(|w| w[0] >= w[1])
    {
        return Err(AuError::InvalidBuffer);
    }
    let mut points = Vec::new();
    for s in segments {
        let lane_start = points.len();
        if s.start >= s.end
            || s.end > frame_count
            || !s.from.is_finite()
            || !s.to.is_finite()
            || !(s.from as f32).is_finite()
            || !(s.to as f32).is_finite()
            || !s.min_value.is_finite()
            || !s.max_value.is_finite()
            || s.min_value > s.max_value
            || s.from < s.min_value
            || s.from > s.max_value
            || s.to < s.min_value
            || s.to > s.max_value
            || matches!(s.curve, AuAutomationCurve::Power(p) if !p.is_finite() || p <= 0.0)
        {
            return Err(AuError::InvalidBuffer);
        }
        let n = (s.end - s.start) as usize;
        let add = if matches!(s.curve, AuAutomationCurve::Linear) {
            n
        } else if matches!(s.curve, AuAutomationCurve::Step) {
            if s.start > 0 { 2 } else { 1 }
        } else {
            n
        };
        let boundary_points = subspan_boundaries
            .iter()
            .filter(|&&b| b > s.start && b < s.end && matches!(s.curve, AuAutomationCurve::Step))
            .count();
        let add = add
            .checked_add(boundary_points)
            .ok_or(AuError::InvalidBuffer)?;
        if points
            .len()
            .checked_add(add)
            .ok_or(AuError::InvalidBuffer)?
            > limits.max_records
            || points
                .len()
                .checked_add(add)
                .ok_or(AuError::InvalidBuffer)?
                > MAX_AU_AUTOMATION_POINTS
        {
            return Err(AuError::InvalidBuffer);
        }
        let next = points
            .len()
            .checked_add(add)
            .ok_or(AuError::InvalidBuffer)?;
        let preflight_record_bytes = next.checked_mul(40).ok_or(AuError::InvalidBuffer)?;
        let preflight_total =
            checked_automation_footprint(next, extra.len(), subspan_count, limits.alignment)
                .map(|(_, _, total)| total)
                .ok_or(AuError::InvalidBuffer)?;
        if preflight_record_bytes > limits.max_record_bytes
            || preflight_total > limits.max_total_bytes
        {
            return Err(AuError::InvalidBuffer);
        }
        match s.curve {
            AuAutomationCurve::Linear => {
                for i in 0..n {
                    let t = if n == 1 {
                        1.0
                    } else {
                        i as f64 / (n - 1) as f64
                    };
                    points.push((
                        s.parameter_id,
                        s.start + i as u32,
                        s.from + (s.to - s.from) * t,
                    ));
                }
            }
            AuAutomationCurve::Step => {
                if s.start > 0 {
                    points.push((s.parameter_id, s.start - 1, s.from));
                }
                points.push((s.parameter_id, s.start, s.to));
            }
            AuAutomationCurve::Power(p) => {
                for i in 0..n {
                    let t = if n == 1 {
                        1.0
                    } else {
                        i as f64 / (n - 1) as f64
                    };
                    points.push((
                        s.parameter_id,
                        s.start + i as u32,
                        s.from + (s.to - s.from) * t.powf(p),
                    ));
                }
            }
        }
        for &boundary in subspan_boundaries
            .iter()
            .filter(|&&b| b > s.start && b < s.end && matches!(s.curve, AuAutomationCurve::Step))
        {
            let t = f64::from(boundary - s.start) / f64::from(s.end - s.start - 1);
            let value = match s.curve {
                AuAutomationCurve::Step => s.to,
                AuAutomationCurve::Linear => s.from + (s.to - s.from) * t,
                AuAutomationCurve::Power(p) => s.from + (s.to - s.from) * t.powf(p),
            };
            points.push((s.parameter_id, boundary, value));
        }
        points[lane_start..].sort_by_key(|point| point.1);
    }
    let record_count = points.len();
    if record_count > limits.max_records {
        return Err(AuError::InvalidBuffer);
    }
    let record_bytes = record_count.checked_mul(40).ok_or(AuError::InvalidBuffer)?;
    if record_bytes > limits.max_record_bytes {
        return Err(AuError::InvalidBuffer);
    }
    let (_, _, total_bytes) =
        checked_automation_footprint(record_count, extra.len(), subspan_count, limits.alignment)
            .ok_or(AuError::InvalidBuffer)?;
    if total_bytes > limits.max_total_bytes {
        return Err(AuError::InvalidBuffer);
    }
    Ok(PreparedAuAutomation {
        points,
        extra: extra.to_vec(),
        frame_count,
        subspan_boundaries: subspan_boundaries.to_vec(),
        capacity: AuAutomationCapacity {
            record_count,
            record_bytes,
            extra_bytes: extra.len(),
            subspan_count,
            subspan_bytes,
            total_bytes,
        },
    })
}

#[cfg(test)]
mod automation_prepare_tests {
    use super::*;

    fn fixture() -> Vec<AuAutomationSegment> {
        vec![
            AuAutomationSegment {
                parameter_id: 2,
                start: 0,
                end: 3,
                from: -10.0,
                to: 10.0,
                min_value: -20.0,
                max_value: 20.0,
                curve: AuAutomationCurve::Power(2.0),
            },
            AuAutomationSegment {
                parameter_id: 1,
                start: 3,
                end: 5,
                from: 0.25,
                to: 0.75,
                min_value: 0.0,
                max_value: 1.0,
                curve: AuAutomationCurve::Step,
            },
        ]
    }

    #[test]
    fn capacity_counts_generated_lane_points_step_predecessor_and_loop_boundaries() {
        let prepared = prepare_au_automation_bounded(
            &fixture(),
            &[2, 4],
            5,
            &[0; 5],
            DEFAULT_AU_AUTOMATION_CAPACITY,
        )
        .unwrap();
        assert_eq!(
            prepared.capacity(),
            AuAutomationCapacity {
                record_count: 6,
                record_bytes: 240,
                extra_bytes: 5,
                subspan_count: 3,
                subspan_bytes: 192,
                total_bytes: 448
            }
        );
        assert!(prepared.points.contains(&(1, 2, 0.25)));
        assert!(prepared.points.contains(&(1, 3, 0.75)));
    }

    #[test]
    fn each_capacity_resource_rejects_one_over_and_arithmetic_overflow() {
        let make = |limits: AuAutomationCapacityLimits, extra| {
            prepare_au_automation_bounded(&fixture(), &[2, 4], 5, &vec![0; extra], limits)
        };
        let mut l = DEFAULT_AU_AUTOMATION_CAPACITY;
        l.max_records = 5;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AU_AUTOMATION_CAPACITY;
        l.max_record_bytes = 239;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AU_AUTOMATION_CAPACITY;
        l.max_extra_bytes = 4;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AU_AUTOMATION_CAPACITY;
        l.max_subspans = 2;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AU_AUTOMATION_CAPACITY;
        l.max_subspan_bytes = 191;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AU_AUTOMATION_CAPACITY;
        l.max_total_bytes = 447;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AU_AUTOMATION_CAPACITY;
        l.alignment = 3;
        assert!(make(l, 5).is_err());
    }

    #[test]
    fn exact_independent_limits_accept_and_boundaries_must_be_strictly_sorted() {
        let mut limits = DEFAULT_AU_AUTOMATION_CAPACITY;
        limits.max_records = 6;
        limits.max_record_bytes = 240;
        limits.max_extra_bytes = 5;
        limits.max_subspans = 3;
        limits.max_subspan_bytes = 192;
        limits.max_total_bytes = 448;
        let ok = prepare_au_automation_bounded(&fixture(), &[2, 4], 5, &[0; 5], limits).unwrap();
        assert_eq!(ok.capacity().total_bytes, 448);
        assert!(prepare_au_automation_bounded(&fixture(), &[4, 2], 5, &[], limits).is_err());
        assert!(prepare_au_automation_bounded(&fixture(), &[2, 2], 5, &[], limits).is_err());
        assert!(prepare_au_automation_bounded(&fixture(), &[5], 5, &[], limits).is_err());
    }

    #[test]
    fn display_values_must_fit_explicit_parameter_domain() {
        let mut segment = fixture()[0];
        segment.from = -21.0;
        assert!(prepare_au_automation(&[segment]).is_err());
        segment.from = f64::NAN;
        assert!(prepare_au_automation(&[segment]).is_err());
    }
    #[test]
    fn step_and_display_domain_are_preserved() {
        let e = prepare_au_automation(&[AuAutomationSegment {
            parameter_id: 2,
            start: 3,
            end: 4,
            from: -20.0,
            to: 140.0,
            min_value: -100.0,
            max_value: 200.0,
            curve: AuAutomationCurve::Step,
        }])
        .unwrap();
        assert_eq!(e.points, vec![(2, 2, -20.0), (2, 3, 140.0)]);
    }

    #[test]
    fn zero_parameter_id_and_empty_resolved_source_are_valid() {
        let segment = AuAutomationSegment {
            parameter_id: 0,
            start: 0,
            end: 2,
            from: -2.0,
            to: 2.0,
            min_value: -4.0,
            max_value: 4.0,
            curve: AuAutomationCurve::Linear,
        };
        let prepared =
            prepare_au_automation_bounded(&[segment], &[], 2, &[], DEFAULT_AU_AUTOMATION_CAPACITY)
                .unwrap();
        assert_eq!(prepared.points, vec![(0, 0, -2.0), (0, 1, 2.0)]);
        let empty = prepare_au_automation_bounded(&[], &[], 2, &[], DEFAULT_AU_AUTOMATION_CAPACITY)
            .unwrap();
        assert!(empty.points.is_empty());
        assert_eq!(empty.capacity().subspan_count, 1);
    }

    #[test]
    fn au_linear_expands_every_integer_sample_without_host_ramp_semantics() {
        let s = AuAutomationSegment {
            parameter_id: 1,
            start: 2,
            end: 5,
            from: 0.0,
            to: 1.0,
            min_value: 0.0,
            max_value: 1.0,
            curve: AuAutomationCurve::Linear,
        };
        assert_eq!(
            prepare_au_automation(&[s]).unwrap().points,
            vec![(1, 2, 0.0), (1, 3, 0.5), (1, 4, 1.0)]
        );
    }

    #[test]
    fn original_quantum_curves_keep_split_24_points() {
        let segment = |parameter_id, start, end, from, to, curve| AuAutomationSegment {
            parameter_id,
            start,
            end,
            from,
            to,
            min_value: 0.0,
            max_value: 1.0,
            curve,
        };
        for (id, curve) in [
            (1, AuAutomationCurve::Linear),
            (2, AuAutomationCurve::Power(2.0)),
            (3, AuAutomationCurve::Step),
        ] {
            let prepared = prepare_au_automation_bounded(
                &[segment(
                    id,
                    if id == 3 { 16 } else { 0 },
                    64,
                    0.0,
                    1.0,
                    curve,
                )],
                &[24],
                64,
                &[],
                DEFAULT_AU_AUTOMATION_CAPACITY,
            )
            .unwrap();
            assert_eq!(prepared.frame_count(), 64);
            assert_eq!(prepared.subspan_boundaries(), &[24]);
            let points = prepared
                .points()
                .iter()
                .filter(|(parameter_id, _, _)| *parameter_id == id)
                .map(|(_, offset, value)| (*offset, *value))
                .collect::<Vec<_>>();
            match curve {
                AuAutomationCurve::Linear => {
                    for offset in [0, 23, 24, 63] {
                        assert!(points.contains(&(offset, f64::from(offset) / 63.0)));
                    }
                    assert_eq!(points.len(), 64);
                }
                AuAutomationCurve::Power(exponent) => {
                    for offset in 0..64 {
                        let t = f64::from(offset) / 63.0;
                        assert!(points.contains(&(offset, t.powf(exponent))));
                    }
                    assert_eq!(points.len(), 64);
                }
                AuAutomationCurve::Step => {
                    assert_eq!(points, vec![(15, 0.0), (16, 1.0), (24, 1.0)]);
                    let value_at = |sample| {
                        points
                            .iter()
                            .rev()
                            .find(|(offset, _)| *offset <= sample)
                            .map(|p| p.1)
                    };
                    assert_eq!(value_at(0), None);
                    for sample in [23, 24, 63] {
                        assert_eq!(value_at(sample), Some(1.0));
                    }
                }
            }
        }
    }
    #[test]
    fn expansion_limit_and_malformed_curve_fail_closed() {
        let s = |end, curve| AuAutomationSegment {
            parameter_id: 1,
            start: 0,
            end,
            from: 0.0,
            to: 1.0,
            min_value: 0.0,
            max_value: 1.0,
            curve,
        };
        assert_eq!(
            prepare_au_automation(&[s(4096, AuAutomationCurve::Power(1.0))])
                .unwrap()
                .points
                .len(),
            4096
        );
        assert!(prepare_au_automation(&[s(4097, AuAutomationCurve::Power(1.0))]).is_err());
        assert!(prepare_au_automation(&[s(2, AuAutomationCurve::Power(0.0))]).is_err());
    }
}

#[cfg(any(target_os = "macos", test))]
const AUDIO_UNIT_RENDER_OUTPUT_IS_SILENCE: u32 = 1 << 4;

#[cfg(any(target_os = "macos", test))]
fn clear_output_when_audio_unit_reports_silence(flags: u32, output: &mut AuOutputBus<'_>) {
    if flags & AUDIO_UNIT_RENDER_OUTPUT_IS_SILENCE == 0 {
        return;
    }
    output.left.fill(0.0);
    output.right.fill(0.0);
}

#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct AuRenderClock {
    /// Monotonic AudioUnitRender clock, independent from project transport.
    sample_time: f64,
}

#[cfg(any(target_os = "macos", test))]
impl AuRenderClock {
    fn sample_time(&self) -> f64 {
        self.sample_time
    }

    fn advance(&mut self, frames: usize) {
        self.sample_time += frames as f64;
    }
}

#[cfg(any(target_os = "macos", test))]
fn document_state_property<T, E>(mut request: impl FnMut(u32) -> Result<T, E>) -> Result<T, E> {
    // AudioUnitProperties.h: document restore prefers ClassInfoFromDocument
    // (50), falling back to ClassInfo (0) on any unsupported/error response.
    request(50).or_else(|_| request(0))
}

/// Role of one AU audio element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuBusRole {
    /// The primary input or output element.
    Main,
    /// An auxiliary input element used as a sidechain.
    Sidechain,
    /// An auxiliary output element.
    Auxiliary,
}

/// Descriptor for one AU audio element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuAudioBusDescriptor {
    /// Zero-based Audio Unit element index.
    pub index: u32,
    /// Host-visible element name.
    pub name: String,
    /// Negotiated channel count.
    pub channels: u32,
    /// Bus role inferred from element scope and index.
    pub role: AuBusRole,
    /// Whether this is the primary element.
    pub is_main: bool,
    /// Whether this is a sidechain input element.
    pub is_sidechain: bool,
    /// Whether this element is currently active.
    pub active: bool,
    /// Whether mono is supported by the element format negotiation.
    pub supports_mono: bool,
    /// Whether stereo is supported by the element format negotiation.
    pub supports_stereo: bool,
}

/// Complete audio bus descriptor returned by an AU processor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuBusDescriptor {
    /// Input elements, including sidechains.
    pub inputs: Vec<AuAudioBusDescriptor>,
    /// Output elements, including auxiliary outputs.
    pub outputs: Vec<AuAudioBusDescriptor>,
}

/// Borrowed audio input for one AU element. `None` denotes a disconnected bus.
pub struct AuInputBus<'a> {
    /// Number of channels requested for this bus.
    pub channels: u32,
    /// First channel samples.
    pub left: Option<&'a [f32]>,
    /// Second channel samples.
    pub right: Option<&'a [f32]>,
}

/// Borrowed audio output for one AU element.
pub struct AuOutputBus<'a> {
    /// Number of channels requested for this bus.
    pub channels: u32,
    /// First channel destination.
    pub left: &'a mut [f32],
    /// Second channel destination for stereo, or an empty slice for mono.
    pub right: &'a mut [f32],
}

/// `aufx`: audio effect that takes audio in and produces audio out.
pub const AU_TYPE_EFFECT: FourCc = u32::from_be_bytes(*b"aufx");
/// `aumf`: audio effect that additionally accepts MIDI.
pub const AU_TYPE_MUSIC_EFFECT: FourCc = u32::from_be_bytes(*b"aumf");
/// `aumu`: MIDI-driven instrument.
pub const AU_TYPE_MUSIC_DEVICE: FourCc = u32::from_be_bytes(*b"aumu");
/// `augn`: audio generator without MIDI input.
pub const AU_TYPE_GENERATOR: FourCc = u32::from_be_bytes(*b"augn");
/// `aumi`: MIDI-only processor that produces no audio.
pub const AU_TYPE_MIDI_PROCESSOR: FourCc = u32::from_be_bytes(*b"aumi");

/// Component types this crate hosts, in discovery order.
///
/// AUv3-only components are reached through the same AudioComponent registry;
/// this crate deliberately hosts them through the AUv2 C API only.
pub const HOSTED_AU_TYPES: [FourCc; 5] = [
    AU_TYPE_EFFECT,
    AU_TYPE_MUSIC_EFFECT,
    AU_TYPE_MUSIC_DEVICE,
    AU_TYPE_GENERATOR,
    AU_TYPE_MIDI_PROCESSOR,
];

/// What an Audio Unit does in a track chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuCapability {
    /// Audio in, audio out. `aufx` and `aumf`; `aumf` also accepts MIDI.
    Effect,
    /// Produces audio without an audio input. `aumu` (MIDI-driven) and `augn`.
    Instrument,
    /// Consumes and produces MIDI only. `aumi`.
    MidiEffect,
}

impl AuCapability {
    /// Classifies one component type, returning `None` for types Float does not host.
    pub const fn from_component_type(component_type: FourCc) -> Option<Self> {
        match component_type {
            AU_TYPE_EFFECT | AU_TYPE_MUSIC_EFFECT => Some(Self::Effect),
            AU_TYPE_MUSIC_DEVICE | AU_TYPE_GENERATOR => Some(Self::Instrument),
            AU_TYPE_MIDI_PROCESSOR => Some(Self::MidiEffect),
            _ => None,
        }
    }
}

/// AudioUnit component descriptor returned by system discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuDescriptor {
    /// Component type, normally `aufx` for effects.
    pub component_type: FourCc,
    /// Component subtype.
    pub component_subtype: FourCc,
    /// Component manufacturer.
    pub component_manufacturer: FourCc,
    /// Human-readable system component name, if available.
    pub name: String,
}

impl AuDescriptor {
    /// Returns what this component does in a chain, if Float hosts its type at all.
    pub const fn capability(&self) -> Option<AuCapability> {
        AuCapability::from_component_type(self.component_type)
    }

    /// Whether this component consumes MIDI channel messages.
    pub const fn accepts_midi(&self) -> bool {
        matches!(
            self.component_type,
            AU_TYPE_MUSIC_EFFECT | AU_TYPE_MUSIC_DEVICE | AU_TYPE_MIDI_PROCESSOR
        )
    }

    /// Whether this component renders without an audio input bus.
    pub const fn is_instrument(&self) -> bool {
        matches!(
            self.component_type,
            AU_TYPE_MUSIC_DEVICE | AU_TYPE_GENERATOR
        )
    }

    /// Stable backend identifier encoded as `type:subtype:manufacturer`.
    pub fn stable_id(&self) -> String {
        format!(
            "{}:{}:{}",
            fourcc_to_string(self.component_type),
            fourcc_to_string(self.component_subtype),
            fourcc_to_string(self.component_manufacturer)
        )
    }

    /// Parses a stable backend identifier produced by [`AuDescriptor::stable_id`].
    pub fn from_stable_id(id: &str) -> Result<Self, AuError> {
        let mut parts = id.split(':');
        let component_type = parse_fourcc(parts.next().unwrap_or(""))?;
        let component_subtype = parse_fourcc(parts.next().unwrap_or(""))?;
        let component_manufacturer = parse_fourcc(parts.next().unwrap_or(""))?;
        if parts.next().is_some() {
            return Err(AuError::InvalidIdentifier { id: id.to_owned() });
        }
        Ok(Self {
            component_type,
            component_subtype,
            component_manufacturer,
            name: id.to_owned(),
        })
    }
}

/// Minimal AU parameter metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct AuParameter {
    /// Native AudioUnitParameterInfo flags, absent if that property query failed.
    pub native_flags: Option<u32>,
    /// Numeric AudioUnit parameter id.
    pub id: u32,
    /// Human-readable name reported by the component.
    pub name: String,
    /// Minimum display value reported by the component.
    pub min: f64,
    /// Maximum display value reported by the component.
    pub max: f64,
    /// Default display value reported by the component.
    pub default: f64,
    /// Unit label, empty when the component reports none.
    pub unit: String,
}

/// One sample-offset MIDI 1.0 channel message for an Audio Unit music device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuMidiEvent {
    /// MIDI status byte including channel.
    pub status: u8,
    /// First MIDI data byte.
    pub data1: u8,
    /// Second MIDI data byte, or zero for two-byte messages.
    pub data2: u8,
    /// Offset within the current render block.
    pub sample_offset: u32,
}

/// Host playback and transport state passed to an Audio Unit via host callbacks.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AuTransportContext {
    /// Sample rate in Hz.
    pub sample_rate: f64,
    /// Tempo in BPM.
    pub tempo: f64,
    /// Absolute timeline sample position.
    pub current_sample: f64,
    /// Musical position in beats (ppq).
    pub current_beat: f64,
    /// Current measure downbeat position in beats.
    pub bar_start_beat: f64,
    /// Loop cycle start in beats.
    pub cycle_start_beat: f64,
    /// Loop cycle end in beats.
    pub cycle_end_beat: f64,
    /// Engine-owned timeline relocation epoch; unchanged when a child skips blocks.
    pub timeline_epoch: u64,
    /// Time signature numerator (e.g. 4.0).
    pub time_sig_numerator: f32,
    /// Time signature denominator (e.g. 4).
    pub time_sig_denominator: u32,
    /// Whether playback is running.
    pub playing: bool,
    /// Whether recording is running.
    pub recording: bool,
    /// Whether loop cycling is running.
    pub cycling: bool,
}

impl Default for AuTransportContext {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            tempo: 120.0,
            current_sample: 0.0,
            current_beat: 0.0,
            bar_start_beat: 0.0,
            cycle_start_beat: 0.0,
            cycle_end_beat: 0.0,
            timeline_epoch: 0,
            time_sig_numerator: 4.0,
            time_sig_denominator: 4,
            playing: true,
            recording: false,
            cycling: false,
        }
    }
}

/// Stable, race-free storage for host callbacks that may run on a vendor-owned thread.
/// The context writer is serialized by `&mut AuProcessorInner`; readers are bounded.
#[cfg(any(target_os = "macos", test))]
struct AtomicAuTransportContext {
    sequence: AtomicU64,
    change_generation: AtomicU64,
    observed_change_generation: AtomicU64,
    sample_rate: AtomicU64,
    tempo: AtomicU64,
    current_sample: AtomicU64,
    current_beat: AtomicU64,
    bar_start_beat: AtomicU64,
    cycle_start_beat: AtomicU64,
    cycle_end_beat: AtomicU64,
    timeline_epoch: AtomicU64,
    time_sig_numerator: AtomicU32,
    time_sig_denominator: AtomicU32,
    playing: AtomicU8,
    recording: AtomicU8,
    cycling: AtomicU8,
}

#[cfg(any(target_os = "macos", test))]
impl AtomicAuTransportContext {
    fn new(context: AuTransportContext) -> Self {
        Self {
            sequence: AtomicU64::new(0),
            change_generation: AtomicU64::new(0),
            observed_change_generation: AtomicU64::new(0),
            sample_rate: AtomicU64::new(context.sample_rate.to_bits()),
            tempo: AtomicU64::new(context.tempo.to_bits()),
            current_sample: AtomicU64::new(context.current_sample.to_bits()),
            current_beat: AtomicU64::new(context.current_beat.to_bits()),
            bar_start_beat: AtomicU64::new(context.bar_start_beat.to_bits()),
            cycle_start_beat: AtomicU64::new(context.cycle_start_beat.to_bits()),
            cycle_end_beat: AtomicU64::new(context.cycle_end_beat.to_bits()),
            timeline_epoch: AtomicU64::new(context.timeline_epoch),
            time_sig_numerator: AtomicU32::new(context.time_sig_numerator.to_bits()),
            time_sig_denominator: AtomicU32::new(context.time_sig_denominator),
            playing: AtomicU8::new(u8::from(context.playing)),
            recording: AtomicU8::new(u8::from(context.recording)),
            cycling: AtomicU8::new(u8::from(context.cycling)),
        }
    }

    #[cfg(test)]
    fn store(&self, context: AuTransportContext) {
        self.store_with_discontinuity(context, false);
    }

    fn store_with_discontinuity(&self, context: AuTransportContext, discontinuity: bool) {
        let changed = discontinuity
            || self.timeline_epoch.load(Ordering::SeqCst) != context.timeline_epoch
            || self.playing.load(Ordering::SeqCst) != u8::from(context.playing)
            || self.recording.load(Ordering::SeqCst) != u8::from(context.recording)
            || self.cycling.load(Ordering::SeqCst) != u8::from(context.cycling)
            || self.cycle_start_beat.load(Ordering::SeqCst) != context.cycle_start_beat.to_bits()
            || self.cycle_end_beat.load(Ordering::SeqCst) != context.cycle_end_beat.to_bits();
        // A single mutable processor owns writes. The sequence brackets the atomic
        // payload so foreign callback readers can reject an overlapping update.
        self.sequence.fetch_add(1, Ordering::SeqCst);
        self.sample_rate
            .store(context.sample_rate.to_bits(), Ordering::SeqCst);
        self.tempo.store(context.tempo.to_bits(), Ordering::SeqCst);
        self.current_sample
            .store(context.current_sample.to_bits(), Ordering::SeqCst);
        self.current_beat
            .store(context.current_beat.to_bits(), Ordering::SeqCst);
        self.bar_start_beat
            .store(context.bar_start_beat.to_bits(), Ordering::SeqCst);
        self.cycle_start_beat
            .store(context.cycle_start_beat.to_bits(), Ordering::SeqCst);
        self.cycle_end_beat
            .store(context.cycle_end_beat.to_bits(), Ordering::SeqCst);
        self.timeline_epoch
            .store(context.timeline_epoch, Ordering::SeqCst);
        self.time_sig_numerator
            .store(context.time_sig_numerator.to_bits(), Ordering::SeqCst);
        self.time_sig_denominator
            .store(context.time_sig_denominator, Ordering::SeqCst);
        self.playing
            .store(u8::from(context.playing), Ordering::SeqCst);
        self.recording
            .store(u8::from(context.recording), Ordering::SeqCst);
        self.cycling
            .store(u8::from(context.cycling), Ordering::SeqCst);
        if changed {
            self.change_generation.fetch_add(1, Ordering::SeqCst);
        }
        self.sequence.fetch_add(1, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn snapshot(&self) -> AuTransportContext {
        self.snapshot_versioned()
            .map(|(context, _)| context)
            .unwrap_or_default()
    }

    fn snapshot_for_transport_callback(&self) -> Option<(AuTransportContext, bool)> {
        let (context, generation) = self.snapshot_versioned()?;
        // Concurrent callbacks cannot move the acknowledged generation backwards.
        let previous = self
            .observed_change_generation
            .fetch_max(generation, Ordering::SeqCst);
        Some((context, generation > previous))
    }

    fn snapshot_versioned(&self) -> Option<(AuTransportContext, u64)> {
        for _ in 0..4 {
            let before = self.sequence.load(Ordering::SeqCst);
            if before & 1 != 0 {
                continue;
            }
            let context = AuTransportContext {
                sample_rate: f64::from_bits(self.sample_rate.load(Ordering::SeqCst)),
                tempo: f64::from_bits(self.tempo.load(Ordering::SeqCst)),
                current_sample: f64::from_bits(self.current_sample.load(Ordering::SeqCst)),
                current_beat: f64::from_bits(self.current_beat.load(Ordering::SeqCst)),
                bar_start_beat: f64::from_bits(self.bar_start_beat.load(Ordering::SeqCst)),
                cycle_start_beat: f64::from_bits(self.cycle_start_beat.load(Ordering::SeqCst)),
                cycle_end_beat: f64::from_bits(self.cycle_end_beat.load(Ordering::SeqCst)),
                timeline_epoch: self.timeline_epoch.load(Ordering::SeqCst),
                time_sig_numerator: f32::from_bits(self.time_sig_numerator.load(Ordering::SeqCst)),
                time_sig_denominator: self.time_sig_denominator.load(Ordering::SeqCst),
                playing: self.playing.load(Ordering::SeqCst) != 0,
                recording: self.recording.load(Ordering::SeqCst) != 0,
                cycling: self.cycling.load(Ordering::SeqCst) != 0,
            };
            let generation = self.change_generation.load(Ordering::SeqCst);
            let after = self.sequence.load(Ordering::SeqCst);
            if before == after {
                return Some((context, generation));
            }
        }
        // Never block an AudioUnit callback. A writer overlap is reported as
        // unavailable; every payload access remains atomic and race-free.
        None
    }
}

/// Audio Unit hosting failure.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum AuError {
    /// AudioUnit support is only available on macOS.
    #[error("Audio Unit hosting is unavailable on this platform")]
    Unavailable,
    /// Stable identifier could not be parsed.
    #[error("invalid Audio Unit identifier: {id}")]
    InvalidIdentifier {
        /// Invalid identifier.
        id: String,
    },
    /// Requested component could not be found.
    #[error("Audio Unit component was not found: {id}")]
    NotFound {
        /// Stable identifier.
        id: String,
    },
    /// A system AudioToolbox/AudioUnit call failed.
    #[error("Audio Unit call {operation} failed with OSStatus {status}")]
    OsStatus {
        /// API operation name.
        operation: &'static str,
        /// Returned OSStatus.
        status: i32,
    },
    /// Render input/output buffers were malformed.
    #[error("invalid Audio Unit buffer shape")]
    InvalidBuffer,
    /// A requested bus count or channel width is unsupported.
    #[error("unsupported Audio Unit bus layout: {reason}")]
    UnsupportedBusLayout {
        /// Human-readable validation reason.
        reason: &'static str,
    },
}

/// Converts a four-character code to a string.
pub fn fourcc_to_string(value: FourCc) -> String {
    value
        .to_be_bytes()
        .into_iter()
        .map(|byte| {
            if byte.is_ascii_graphic() || byte == b' ' {
                char::from(byte)
            } else {
                '?'
            }
        })
        .collect()
}

fn parse_fourcc(value: &str) -> Result<FourCc, AuError> {
    let bytes = value.as_bytes();
    if bytes.len() != 4 {
        return Err(AuError::InvalidIdentifier {
            id: value.to_owned(),
        });
    }
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Returns installed AUv2 effect components.
pub fn scan_effects() -> Result<Vec<AuDescriptor>, AuError> {
    platform::scan_types(&[AU_TYPE_EFFECT])
}

/// Returns every installed component Float can host, across [`HOSTED_AU_TYPES`].
///
/// Systems without AudioToolbox degrade to an empty list rather than an error,
/// which is what lets a non-macOS build still compile and scan.
pub fn scan_components() -> Result<Vec<AuDescriptor>, AuError> {
    platform::scan_types(&HOSTED_AU_TYPES)
}

/// One initialized AU processor: effect, instrument, or MIDI processor.
pub struct AuProcessor {
    owner: Arc<AuProcessorOwner>,
    pending_parameters: Vec<(u32, u32, f64)>,
    pending_midi: Vec<AuMidiEvent>,
    transport_context: AuTransportContext,
}

/// Fixed capacity for the prepared native parameter-offset queue.
const MAX_PENDING_PARAMETER_EVENTS: usize = 4096;
/// Fixed capacity for MIDI retained while a block is split for parameters.
const MAX_PENDING_MIDI_EVENTS: usize = 4096;

/// Native side effects of one parameter-split render, abstracted for tests.
trait SplitRenderTarget {
    fn apply_parameter(&mut self, parameter_id: u32, value: f64) -> Result<(), AuError>;
    fn dispatch_midi(&mut self, event: AuMidiEvent) -> Result<(), AuError>;
    fn render_span(&mut self, start: usize, end: usize) -> Result<(), AuError>;
}

/// Renders `frames` as consecutive spans split at parameter offsets.
///
/// `parameters` must be sorted by offset with every offset below `frames`;
/// `midi` must be stably sorted by offset. Before each span renders, the MIDI
/// events whose offset falls in `[start, end)` are dispatched with the offset
/// rebased to the span start, because `MusicDeviceMIDIEvent` offsets address
/// only the next render call. Events at or beyond `frames` go to the final
/// span, rebased the same way, so they stay past that render's end as before.
fn drive_split_render(
    parameters: &[(u32, u32, f64)],
    midi: &[AuMidiEvent],
    frames: usize,
    target: &mut impl SplitRenderTarget,
) -> Result<(), AuError> {
    let mut start = 0;
    let mut parameter = 0;
    let mut event = 0;
    while start < frames {
        while parameter < parameters.len() && parameters[parameter].1 as usize == start {
            let (id, _, value) = parameters[parameter];
            target.apply_parameter(id, value)?;
            parameter += 1;
        }
        let end = parameters.get(parameter).map_or(frames, |e| e.1 as usize);
        while event < midi.len() && (end == frames || (midi[event].sample_offset as usize) < end) {
            let mut rebased = midi[event];
            rebased.sample_offset -= start as u32;
            target.dispatch_midi(rebased)?;
            event += 1;
        }
        target.render_span(start, end)?;
        start = end;
    }
    Ok(())
}

/// Retains one MIDI event for a split render, stably ordered by offset.
///
/// Fails closed like the parameter queue when the preallocated capacity is
/// full; inserting within capacity never allocates.
fn retain_split_midi(queue: &mut Vec<AuMidiEvent>, event: AuMidiEvent) -> Result<(), AuError> {
    if queue.len() == queue.capacity() {
        return Err(AuError::InvalidBuffer);
    }
    let index = queue.partition_point(|queued| queued.sample_offset <= event.sample_offset);
    queue.insert(index, event);
    Ok(())
}

/// Production [`SplitRenderTarget`]: the native unit plus caller-owned buses.
struct NativeSplitTarget<'p, 'i, 'ib, 'o, 'ob> {
    processor: &'p mut AuProcessor,
    inputs: &'i [AuInputBus<'ib>],
    outputs: &'o mut [AuOutputBus<'ob>],
}

impl SplitRenderTarget for NativeSplitTarget<'_, '_, '_, '_, '_> {
    fn apply_parameter(&mut self, parameter_id: u32, value: f64) -> Result<(), AuError> {
        self.processor
            .inner_mut()
            .set_parameter(parameter_id, value, 0)
    }

    fn dispatch_midi(&mut self, event: AuMidiEvent) -> Result<(), AuError> {
        self.processor.inner_mut().send_midi_event(
            event.status,
            event.data1,
            event.data2,
            event.sample_offset,
        )
    }

    fn render_span(&mut self, start: usize, end: usize) -> Result<(), AuError> {
        let inputs = self.inputs;
        let span_inputs: [AuInputBus<'_>; MAX_AUDIO_BUSES] = std::array::from_fn(|index| {
            inputs.get(index).map_or(
                AuInputBus {
                    channels: 2,
                    left: None,
                    right: None,
                },
                |bus| AuInputBus {
                    channels: bus.channels,
                    left: bus.left.map(|s| &s[start..end]),
                    right: bus.right.map(|s| &s[start..end]),
                },
            )
        });
        let output_count = self.outputs.len();
        let mut iter = self.outputs.iter_mut();
        let mut span_outputs: [AuOutputBus<'_>; MAX_AUDIO_BUSES] = std::array::from_fn(|_| {
            iter.next().map_or(
                AuOutputBus {
                    channels: 1,
                    left: &mut [],
                    right: &mut [],
                },
                |bus| AuOutputBus {
                    channels: bus.channels,
                    left: &mut bus.left[start..end],
                    right: if bus.channels == 2 {
                        &mut bus.right[start..end]
                    } else {
                        &mut []
                    },
                },
            )
        });
        self.processor.set_parameter_span_context(start);
        self.processor.inner_mut().process_buses(
            &span_inputs[..inputs.len()],
            &mut span_outputs[..output_count],
        )
    }
}

/// Render context requested before an Audio Unit initializes its resources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuRenderMode {
    /// Process audio under the normal realtime calling contract.
    Realtime,
    /// Tell the Audio Unit that rendering has no realtime deadline.
    Offline,
}

/// Effective host mode after asking an Audio Unit to enable offline rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuRenderModeOutcome {
    /// No offline mode was requested.
    Realtime,
    /// The offline property was writable, set, and read back as enabled.
    /// The Audio Unit may still ignore the mode internally.
    OfflineEnabled,
    /// The property was unavailable or could not be confirmed as enabled.
    OfflineUnsupported {
        /// Audio Unit status when the property query or readback failed.
        /// `None` means the property was present but read-only, malformed, or false.
        status: Option<i32>,
    },
}

struct AuProcessorOwner {
    inner: UnsafeCell<platform::AuProcessorInner>,
}

// SAFETY: one child worker owns mutable processing access; the editor host only
// retains the owner to prevent teardown while its native view is alive.
unsafe impl Send for AuProcessorOwner {}
unsafe impl Sync for AuProcessorOwner {}

// SAFETY: the AudioUnit instance is moved to one child audio worker and is
// never accessed through a second Rust reference. Its Cocoa view is retained
// separately for the child main thread, as required by the AU host contract.
unsafe impl Send for AuProcessor {}

/// Native AUv2 editor view owned by one processor instance.
pub struct AuView {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    raw: *mut std::ffi::c_void,
    /// Keeps the processor alive while the native editor view exists.
    #[allow(dead_code)]
    owner: Arc<AuProcessorOwner>,
}

/// Non-owning main-thread access to one processor's AU editor controller.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct AuEditorHost {
    unit: *mut std::ffi::c_void,
    listener: *mut std::ffi::c_void,
    /// Keeps the Audio Unit alive until the native view is released.
    #[allow(dead_code)]
    owner: Arc<AuProcessorOwner>,
}

impl AuEditorHost {
    /// Creates the editor view on the caller's thread when supported.
    #[cfg(target_os = "macos")]
    pub fn create_view(&self) -> Option<AuView> {
        let raw = unsafe { platform::float_au_cocoa_view_create(self.unit, self.listener) };
        (!raw.is_null()).then_some(AuView {
            raw,
            owner: Arc::clone(&self.owner),
        })
    }

    /// Returns no native view on platforms without AudioToolbox Cocoa views.
    #[cfg(not(target_os = "macos"))]
    pub fn create_view(&self) -> Option<AuView> {
        let _ = self;
        None
    }
}

impl AuView {
    /// Returns the child-local NSView pointer for embedding in a child-owned window.
    #[cfg(target_os = "macos")]
    pub fn as_native_view(&self) -> *mut std::ffi::c_void {
        unsafe { platform::float_au_cocoa_view_native_view(self.raw) }
    }

    /// Returns the view's preferred size.
    #[cfg(target_os = "macos")]
    pub fn size(&self) -> Result<(i32, i32), AuError> {
        let mut width = 0;
        let mut height = 0;
        let ok = unsafe { platform::float_au_cocoa_view_size(self.raw, &mut width, &mut height) };
        (ok != 0)
            .then_some((width, height))
            .ok_or(AuError::InvalidBuffer)
    }

    /// Views cannot exist on platforms without AudioToolbox Cocoa views.
    #[cfg(not(target_os = "macos"))]
    pub fn size(&self) -> Result<(i32, i32), AuError> {
        let _ = self;
        Err(AuError::Unavailable)
    }

    /// Restores one display-domain parameter on the editor's main thread.
    ///
    /// The native controller is not touched by the audio worker. The AU
    /// listener suppresses the matching host-originated callback, including a
    /// callback delivered after `AudioUnitSetParameter` returns.
    #[cfg(target_os = "macos")]
    pub fn restore_parameter(&self, parameter_id: u32, value: f64) -> Result<(), AuError> {
        if !value.is_finite() {
            return Err(AuError::InvalidBuffer);
        }
        let ok = unsafe {
            platform::float_au_cocoa_view_restore_parameter(self.raw, parameter_id, value as f32)
        };
        (ok != 0).then_some(()).ok_or(AuError::OsStatus {
            operation: "AudioUnitSetParameter(editor restore)",
            status: -1,
        })
    }
}

#[cfg(target_os = "macos")]
impl Drop for AuView {
    fn drop(&mut self) {
        unsafe { platform::float_au_cocoa_view_destroy(self.raw) }
    }
}

impl AuProcessor {
    /// Instantiates and initializes an Audio Unit.
    ///
    /// Instruments (`aumu`, `augn`) are configured without an audio input bus,
    /// so a host must render them with [`AuProcessor::process_interleaved`] and
    /// an ignored input buffer.
    pub fn instantiate(
        descriptor: &AuDescriptor,
        sample_rate: f64,
        max_frames: u32,
    ) -> Result<Self, AuError> {
        Self::instantiate_with_render_mode(
            descriptor,
            sample_rate,
            max_frames,
            AuRenderMode::Realtime,
        )
        .map(|(processor, _)| processor)
    }

    /// Instantiates an Audio Unit and sets its render mode before initialization.
    ///
    /// Offline mode is best-effort: unsupported or unconfirmed property state is
    /// returned as [`AuRenderModeOutcome::OfflineUnsupported`], while unrelated
    /// Audio Unit errors fail initialization.
    pub fn instantiate_with_render_mode(
        descriptor: &AuDescriptor,
        sample_rate: f64,
        max_frames: u32,
        mode: AuRenderMode,
    ) -> Result<(Self, AuRenderModeOutcome), AuError> {
        let (inner, outcome) =
            platform::AuProcessorInner::instantiate(descriptor, sample_rate, max_frames, mode)?;
        Ok((
            Self {
                pending_parameters: Vec::with_capacity(MAX_PENDING_PARAMETER_EVENTS),
                pending_midi: Vec::with_capacity(MAX_PENDING_MIDI_EVENTS),
                transport_context: AuTransportContext::default(),
                owner: Arc::new(AuProcessorOwner {
                    inner: UnsafeCell::new(inner),
                }),
            },
            outcome,
        ))
    }

    /// Clears accumulated DSP history while retaining the loaded AU state.
    pub fn reset(&mut self) -> Result<(), AuError> {
        self.pending_parameters.clear();
        self.pending_midi.clear();
        self.inner_mut().reset()
    }

    fn inner(&self) -> &platform::AuProcessorInner {
        // SAFETY: immutable access is used for metadata only; the child
        // protocol serializes processing and editor control operations.
        unsafe { &*self.owner.inner.get() }
    }

    fn inner_mut(&mut self) -> &mut platform::AuProcessorInner {
        // SAFETY: AuProcessor is the sole mutable processing handle.
        unsafe { &mut *self.owner.inner.get() }
    }

    /// Returns parameter metadata queried from the component's global scope.
    pub fn parameters(&self) -> &[AuParameter] {
        self.inner().parameters()
    }

    /// Creates the AU's Cocoa editor view when the component provides one.
    pub fn create_view(&self) -> Option<AuView> {
        self.editor_host().create_view()
    }

    /// Returns a non-owning main-thread editor host for this processor.
    pub fn editor_host(&self) -> AuEditorHost {
        let inner = self.inner();
        AuEditorHost {
            unit: inner.editor_host_unit(),
            listener: inner.editor_listener_raw(),
            owner: Arc::clone(&self.owner),
        }
    }

    /// Installs a non-RT callback for AU parameter gestures from its native editor.
    pub fn set_editor_event_sink(
        &mut self,
        context: *mut std::ffi::c_void,
        callback: Option<EditorEventCallback>,
    ) {
        self.inner_mut().set_editor_event_sink(context, callback);
    }

    /// Sets one global-scope parameter at a block-local sample offset.
    ///
    /// Nonzero offsets are retained in a bounded prepared queue. Rendering is
    /// split at those offsets because non-ramp AUs may ignore SetParameter offsets.
    /// This is a native child adapter detail, not foreign-loop qualification.
    pub fn set_parameter(
        &mut self,
        parameter_id: u32,
        value: f64,
        sample_offset: u32,
    ) -> Result<(), AuError> {
        if !value.is_finite() {
            return Err(AuError::InvalidBuffer);
        }
        if sample_offset != 0 {
            if self.pending_parameters.len() == self.pending_parameters.capacity() {
                return Err(AuError::InvalidBuffer);
            }
            self.pending_parameters
                .push((parameter_id, sample_offset, value));
            Ok(())
        } else {
            self.inner_mut().set_parameter(parameter_id, value, 0)
        }
    }

    /// Applies pre-expanded points through the bounded native offset queue.
    pub fn apply_prepared_automation(
        &mut self,
        events: &PreparedAuAutomation,
    ) -> Result<(), AuError> {
        for &(id, offset, value) in &events.points {
            self.set_parameter(id, value, offset)?;
        }
        Ok(())
    }

    /// Applies one validated original-quantum subspan, rebasing offsets to its start.
    /// This method does not create or split Audio Unit transport contexts.
    pub fn apply_prepared_automation_subspan(
        &mut self,
        events: &PreparedAuAutomation,
        start: u32,
        end: u32,
    ) -> Result<(), AuError> {
        if start >= end || end > events.frame_count {
            return Err(AuError::InvalidBuffer);
        }
        let boundary_index = |offset| {
            if offset == 0 {
                Some(0)
            } else if offset == events.frame_count {
                Some(events.subspan_boundaries.len() + 1)
            } else {
                events
                    .subspan_boundaries
                    .binary_search(&offset)
                    .ok()
                    .map(|index| index + 1)
            }
        };
        if !matches!((boundary_index(start), boundary_index(end)), (Some(a), Some(b)) if b == a + 1)
        {
            return Err(AuError::InvalidBuffer);
        }
        for &(id, offset, value) in &events.points {
            if (start..end).contains(&offset) {
                self.set_parameter(id, value, offset - start)?;
            }
        }
        Ok(())
    }

    /// Reads one global-scope parameter.
    pub fn parameter(&self, parameter_id: u32) -> Result<f64, AuError> {
        self.inner().parameter(parameter_id)
    }

    /// Captures document state as a serialized property list.
    ///
    /// Prefers ClassInfoFromDocument, with legacy ClassInfo fallback.
    pub fn state(&self) -> Result<Vec<u8>, AuError> {
        self.inner().state()
    }

    /// Restores project/document state produced by [`AuProcessor::state`].
    ///
    /// Prefers ClassInfoFromDocument, with legacy ClassInfo fallback. An
    /// explicit reusable user preset needs the separate ClassInfo semantics.
    pub fn set_state(&mut self, state: &[u8]) -> Result<(), AuError> {
        self.inner_mut().set_state(state)
    }

    /// Returns the component's reported processing latency in samples.
    pub fn latency_samples(&self) -> u32 {
        self.inner().latency_samples()
    }

    /// Returns the complete input/output element layout.
    pub fn audio_bus_descriptor(&self) -> AuBusDescriptor {
        self.inner().audio_bus_descriptor()
    }

    /// Negotiates mono or stereo stream formats for every audio element.
    pub fn negotiate_bus_layout(
        &mut self,
        input_channels: &[u32],
        output_channels: &[u32],
    ) -> Result<(), AuError> {
        self.inner_mut()
            .negotiate_bus_layout(input_channels, output_channels)
    }

    /// Processes interleaved stereo samples into `output`.
    pub fn process_interleaved(
        &mut self,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(), AuError> {
        if self.pending_parameters.is_empty() {
            return self.inner_mut().process_interleaved(input, output);
        }
        if input.len() != output.len() || !input.len().is_multiple_of(2) {
            return Err(AuError::InvalidBuffer);
        }
        // Preserve this legacy API's packed-planar layout; production child uses buses.
        let frames = input.len() / 2;
        let (left, right) = input.split_at(frames);
        let (out_left, out_right) = output.split_at_mut(frames);
        self.process_buses(
            &[AuInputBus {
                channels: 2,
                left: Some(left),
                right: Some(right),
            }],
            &mut [AuOutputBus {
                channels: 2,
                left: out_left,
                right: out_right,
            }],
        )
    }

    fn set_parameter_span_context(&mut self, offset: usize) {
        let mut context = self.transport_context;
        context.current_sample += offset as f64;
        context.current_beat += offset as f64 * context.tempo / (context.sample_rate * 60.0);
        self.inner_mut().set_transport_context(&context);
    }

    /// Renders every output element into caller-owned preallocated buffers.
    ///
    /// Inputs and outputs are in descriptor order. Each output element is
    /// rendered independently through `AudioUnitRender`; sidechain element 1
    /// therefore remains separate from the main input element 0.
    pub fn process_buses(
        &mut self,
        inputs: &[AuInputBus<'_>],
        outputs: &mut [AuOutputBus<'_>],
    ) -> Result<(), AuError> {
        if self.pending_parameters.is_empty() {
            return self.inner_mut().process_buses(inputs, outputs);
        }
        let frames = outputs.first().map_or(0, |bus| bus.left.len());
        if inputs.len() > MAX_AUDIO_BUSES
            || outputs.len() > MAX_AUDIO_BUSES
            || inputs.iter().any(|b| {
                b.left.is_some_and(|s| s.len() != frames)
                    || b.right.is_some_and(|s| s.len() != frames)
            })
            || outputs
                .iter()
                .any(|b| b.left.len() != frames || (b.channels == 2 && b.right.len() != frames))
        {
            return Err(AuError::InvalidBuffer);
        }
        self.pending_parameters
            .sort_unstable_by_key(|event| event.1);
        if self
            .pending_parameters
            .last()
            .is_some_and(|e| e.1 as usize >= frames)
        {
            self.pending_parameters.clear();
            self.pending_midi.clear();
            return Err(AuError::InvalidBuffer);
        }
        // Taking the preallocated queues moves them without allocating, so the
        // target may borrow the processor; they are restored with capacity.
        let parameters = std::mem::take(&mut self.pending_parameters);
        let midi = std::mem::take(&mut self.pending_midi);
        let result = drive_split_render(
            &parameters,
            &midi,
            frames,
            &mut NativeSplitTarget {
                processor: self,
                inputs,
                outputs,
            },
        );
        self.pending_parameters = parameters;
        self.pending_midi = midi;
        self.pending_parameters.clear();
        self.pending_midi.clear();
        result
    }

    /// Sends one sample-offset MIDI event through the Audio Unit music-device API.
    pub fn send_midi_event(
        &mut self,
        status: u8,
        data1: u8,
        data2: u8,
        sample_offset: u32,
    ) -> Result<(), AuError> {
        self.send_midi(AuMidiEvent {
            status,
            data1,
            data2,
            sample_offset,
        })
    }

    /// Sends one typed sample-offset MIDI event through the Audio Unit music-device API.
    ///
    /// While nonzero-offset parameter events are pending, the block will render
    /// as split spans, so MIDI is retained (bounded, stably ordered by offset)
    /// and dispatched before its span with a rebased offset. Callers schedule a
    /// block's parameter automation before its MIDI. Without pending
    /// parameters the event is forwarded immediately, as for an unsplit render.
    pub fn send_midi(&mut self, event: AuMidiEvent) -> Result<(), AuError> {
        if !self.pending_parameters.is_empty() {
            return retain_split_midi(&mut self.pending_midi, event);
        }
        self.inner_mut().send_midi_event(
            event.status,
            event.data1,
            event.data2,
            event.sample_offset,
        )
    }

    /// Sets host playback and transport state for Audio Unit host callbacks.
    pub fn set_transport_context(&mut self, context: &AuTransportContext) {
        self.transport_context = *context;
        self.inner_mut().set_transport_context(context);
    }
}

#[cfg(target_os = "macos")]
#[allow(non_snake_case, non_upper_case_globals)]
mod platform {
    use std::ffi::{CStr, c_void};
    use std::ptr::NonNull;

    use super::{
        AuAudioBusDescriptor, AuBusDescriptor, AuBusRole, AuDescriptor, AuError, AuInputBus,
        AuOutputBus, AuParameter, AuRenderMode, AuRenderModeOutcome, MAX_AUDIO_BUSES,
        clear_output_when_audio_unit_reports_silence,
    };

    type OSStatus = i32;
    type AudioComponent = *mut c_void;
    type AudioUnit = *mut c_void;
    type CFStringRef = *const c_void;

    const NO_ERR: OSStatus = 0;
    const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
    const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
    const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
    const K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED: u32 = 1 << 5;
    const K_AUDIO_UNIT_PROPERTY_CLASS_INFO: u32 = 0;
    const K_AUDIO_UNIT_PROPERTY_OFFLINE_RENDER: u32 = 37;
    const K_AUDIO_UNIT_PROPERTY_PARAMETER_LIST: u32 = 3;
    const K_AUDIO_UNIT_PROPERTY_PARAMETER_INFO: u32 = 4;
    const K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT: u32 = 8;
    const K_AUDIO_UNIT_PROPERTY_ELEMENT_COUNT: u32 = 11;
    const K_AUDIO_UNIT_PROPERTY_LATENCY: u32 = 12;
    const K_AUDIO_UNIT_PROPERTY_MAXIMUM_FRAMES_PER_SLICE: u32 = 14;
    const K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK: u32 = 23;
    const K_AUDIO_UNIT_PROPERTY_HOST_CALLBACKS: u32 = 3017;
    const K_AUDIO_UNIT_SCOPE_GLOBAL: u32 = 0;
    const K_AUDIO_UNIT_SCOPE_INPUT: u32 = 1;
    const K_AUDIO_UNIT_SCOPE_OUTPUT: u32 = 2;
    const K_AUDIO_TIME_STAMP_SAMPLE_TIME_VALID: u32 = 1;
    /// `kAudioUnitParameterFlag_CFNameRelease`: the caller owns `cfNameString`.
    const K_AUDIO_UNIT_PARAMETER_FLAG_CF_NAME_RELEASE: u32 = 1 << 4;
    const K_CF_PROPERTY_LIST_XML_FORMAT_V1_0: u32 = 100;
    const K_CF_PROPERTY_LIST_IMMUTABLE: u32 = 0;
    const K_AUDIO_UNIT_ERR_INVALID_PROPERTY: i32 = -10879;
    const K_AUDIO_UNIT_ERR_PROPERTY_NOT_WRITABLE: i32 = -10865;

    fn set_offline_render_property(unit: AudioUnit) -> Result<AuRenderModeOutcome, AuError> {
        let mut property_size = 0_u32;
        let mut writable = 0_u8;
        // SAFETY: the Audio Unit is instantiated and both output pointers are valid.
        let status = unsafe {
            AudioUnitGetPropertyInfo(
                unit,
                K_AUDIO_UNIT_PROPERTY_OFFLINE_RENDER,
                K_AUDIO_UNIT_SCOPE_GLOBAL,
                0,
                &mut property_size,
                &mut writable,
            )
        };
        match status {
            NO_ERR => {}
            K_AUDIO_UNIT_ERR_INVALID_PROPERTY | K_AUDIO_UNIT_ERR_PROPERTY_NOT_WRITABLE => {
                return Ok(AuRenderModeOutcome::OfflineUnsupported {
                    status: Some(status),
                });
            }
            status => {
                return Err(AuError::OsStatus {
                    operation: "AudioUnitGetPropertyInfo(OfflineRender)",
                    status,
                });
            }
        }
        if property_size != std::mem::size_of::<u32>() as u32 || writable == 0 {
            return Ok(AuRenderModeOutcome::OfflineUnsupported { status: None });
        }

        let enabled = 1_u32;
        // SAFETY: the property is reported writable with the expected UInt32 size.
        let status = unsafe {
            AudioUnitSetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_OFFLINE_RENDER,
                K_AUDIO_UNIT_SCOPE_GLOBAL,
                0,
                (&enabled as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        match status {
            NO_ERR => {}
            K_AUDIO_UNIT_ERR_INVALID_PROPERTY | K_AUDIO_UNIT_ERR_PROPERTY_NOT_WRITABLE => {
                return Ok(AuRenderModeOutcome::OfflineUnsupported {
                    status: Some(status),
                });
            }
            status => {
                return Err(AuError::OsStatus {
                    operation: "AudioUnitSetProperty(OfflineRender)",
                    status,
                });
            }
        }

        let mut readback = 0_u32;
        let mut readback_size = std::mem::size_of::<u32>() as u32;
        // SAFETY: readback points to one UInt32 and readback_size reports its capacity.
        let status = unsafe {
            AudioUnitGetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_OFFLINE_RENDER,
                K_AUDIO_UNIT_SCOPE_GLOBAL,
                0,
                (&mut readback as *mut u32).cast(),
                &mut readback_size,
            )
        };
        if status != NO_ERR {
            disable_offline_render_property(unit)?;
            return Ok(AuRenderModeOutcome::OfflineUnsupported {
                status: Some(status),
            });
        }
        if readback_size != std::mem::size_of::<u32>() as u32 || readback != enabled {
            disable_offline_render_property(unit)?;
            return Ok(AuRenderModeOutcome::OfflineUnsupported { status: None });
        }
        Ok(AuRenderModeOutcome::OfflineEnabled)
    }

    fn disable_offline_render_property(unit: AudioUnit) -> Result<(), AuError> {
        let disabled = 0_u32;
        // SAFETY: `disabled` is a valid UInt32 value for the global offline property.
        let status = unsafe {
            AudioUnitSetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_OFFLINE_RENDER,
                K_AUDIO_UNIT_SCOPE_GLOBAL,
                0,
                (&disabled as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        check(status, "AudioUnitSetProperty(OfflineRender fallback)")
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AudioComponentDescription {
        componentType: u32,
        componentSubType: u32,
        componentManufacturer: u32,
        componentFlags: u32,
        componentFlagsMask: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AudioStreamBasicDescription {
        mSampleRate: f64,
        mFormatID: u32,
        mFormatFlags: u32,
        mBytesPerPacket: u32,
        mFramesPerPacket: u32,
        mBytesPerFrame: u32,
        mChannelsPerFrame: u32,
        mBitsPerChannel: u32,
        mReserved: u32,
    }

    #[repr(C)]
    struct AudioBuffer {
        mNumberChannels: u32,
        mDataByteSize: u32,
        mData: *mut c_void,
    }

    #[repr(C)]
    struct AudioBufferList2 {
        mNumberBuffers: u32,
        mBuffers: [AudioBuffer; 2],
    }

    // The field order and v1/v2 signatures must exactly match AudioUnitProperties.h.
    #[repr(C)]
    struct HostCallbackInfo {
        hostUserData: *mut c_void,
        beatAndTempoProc: Option<unsafe extern "C" fn(*mut c_void, *mut f64, *mut f64) -> OSStatus>,
        musicalTimeLocationProc: Option<
            unsafe extern "C" fn(*mut c_void, *mut u32, *mut f32, *mut u32, *mut f64) -> OSStatus,
        >,
        transportStateProc: Option<
            unsafe extern "C" fn(
                *mut c_void,
                *mut u8,
                *mut u8,
                *mut f64,
                *mut u8,
                *mut f64,
                *mut f64,
            ) -> OSStatus,
        >,
        transportStateProc2: Option<
            unsafe extern "C" fn(
                *mut c_void,
                *mut u8,
                *mut u8,
                *mut u8,
                *mut f64,
                *mut u8,
                *mut f64,
                *mut f64,
            ) -> OSStatus,
        >,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SMPTETime {
        mSubframes: i16,
        mSubframeDivisor: i16,
        mCounter: u32,
        mType: u32,
        mFlags: u32,
        mHours: i16,
        mMinutes: i16,
        mSeconds: i16,
        mFrames: i16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct AudioTimeStamp {
        mSampleTime: f64,
        mHostTime: u64,
        mRateScalar: f64,
        mWordClockTime: u64,
        mSMPTETime: SMPTETime,
        mFlags: u32,
        mReserved: u32,
    }

    type AudioUnitRenderActionFlags = u32;
    type AURenderCallback = extern "C" fn(
        *mut c_void,
        *mut AudioUnitRenderActionFlags,
        *const AudioTimeStamp,
        u32,
        u32,
        *mut AudioBufferList2,
    ) -> OSStatus;

    #[repr(C)]
    struct AURenderCallbackStruct {
        inputProc: Option<AURenderCallback>,
        inputProcRefCon: *mut c_void,
    }

    /// `AudioUnitParameterInfo` as declared in `AudioUnitProperties.h`.
    #[repr(C)]
    struct AudioUnitParameterInfo {
        name: [i8; 52],
        unitName: CFStringRef,
        clumpID: u32,
        cfNameString: CFStringRef,
        unit: u32,
        minValue: f32,
        maxValue: f32,
        defaultValue: f32,
        flags: u32,
    }

    #[derive(Clone, Copy)]
    struct InputBusRef {
        left: *const f32,
        right: *const f32,
        channels: u32,
        frames: usize,
    }

    impl Default for InputBusRef {
        fn default() -> Self {
            Self {
                left: std::ptr::null(),
                right: std::ptr::null(),
                channels: 0,
                frames: 0,
            }
        }
    }

    struct InputContext {
        buses: [InputBusRef; MAX_AUDIO_BUSES],
    }

    #[allow(clippy::duplicated_attributes)]
    #[link(name = "AudioToolbox", kind = "framework")]
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn AudioComponentFindNext(
            inComponent: AudioComponent,
            inDesc: *const AudioComponentDescription,
        ) -> AudioComponent;
        fn AudioComponentGetDescription(
            inComponent: AudioComponent,
            outDesc: *mut AudioComponentDescription,
        ) -> OSStatus;
        fn AudioComponentCopyName(
            inComponent: AudioComponent,
            outName: *mut CFStringRef,
        ) -> OSStatus;
        fn AudioComponentInstanceNew(
            inComponent: AudioComponent,
            outInstance: *mut AudioUnit,
        ) -> OSStatus;
        fn AudioComponentInstanceDispose(inInstance: AudioUnit) -> OSStatus;
        fn AudioUnitInitialize(inUnit: AudioUnit) -> OSStatus;
        fn AudioUnitUninitialize(inUnit: AudioUnit) -> OSStatus;
        fn AudioUnitReset(inUnit: AudioUnit, inScope: u32, inElement: u32) -> OSStatus;
        fn AudioUnitSetProperty(
            inUnit: AudioUnit,
            inID: u32,
            inScope: u32,
            inElement: u32,
            inData: *const c_void,
            inDataSize: u32,
        ) -> OSStatus;
        fn AudioUnitGetPropertyInfo(
            inUnit: AudioUnit,
            inID: u32,
            inScope: u32,
            inElement: u32,
            outDataSize: *mut u32,
            outWritable: *mut u8,
        ) -> OSStatus;
        fn AudioUnitGetProperty(
            inUnit: AudioUnit,
            inID: u32,
            inScope: u32,
            inElement: u32,
            outData: *mut c_void,
            ioDataSize: *mut u32,
        ) -> OSStatus;
        fn AudioUnitRender(
            inUnit: AudioUnit,
            ioActionFlags: *mut AudioUnitRenderActionFlags,
            inTimeStamp: *const AudioTimeStamp,
            inOutputBusNumber: u32,
            inNumberFrames: u32,
            ioData: *mut AudioBufferList2,
        ) -> OSStatus;
        fn AudioUnitSetParameter(
            inUnit: AudioUnit,
            inID: u32,
            inScope: u32,
            inElement: u32,
            inValue: f32,
            inBufferOffsetInFrames: u32,
        ) -> OSStatus;
        fn AudioUnitGetParameter(
            inUnit: AudioUnit,
            inID: u32,
            inScope: u32,
            inElement: u32,
            outValue: *mut f32,
        ) -> OSStatus;
        fn MusicDeviceMIDIEvent(
            inUnit: AudioUnit,
            inStatus: u32,
            inData1: u32,
            inData2: u32,
            inOffsetSampleFrame: u32,
        ) -> OSStatus;
        fn CFStringGetCStringPtr(theString: CFStringRef, encoding: u32) -> *const i8;
        fn CFStringGetCString(
            theString: CFStringRef,
            buffer: *mut i8,
            bufferSize: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
        fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize)
        -> *const c_void;
        fn CFDataGetLength(data: *const c_void) -> isize;
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFPropertyListCreateData(
            allocator: *const c_void,
            propertyList: *const c_void,
            format: u32,
            options: u32,
            error: *mut *const c_void,
        ) -> *const c_void;
        fn CFPropertyListCreateWithData(
            allocator: *const c_void,
            data: *const c_void,
            options: u32,
            format: *mut u32,
            error: *mut *const c_void,
        ) -> *const c_void;
        pub fn float_au_cocoa_view_create(unit: AudioUnit, listener: *mut c_void) -> *mut c_void;
        pub fn float_au_cocoa_view_native_view(view: *mut c_void) -> *mut c_void;
        pub fn float_au_cocoa_view_size(
            view: *mut c_void,
            width: *mut i32,
            height: *mut i32,
        ) -> i32;
        pub fn float_au_cocoa_view_restore_parameter(
            view: *mut c_void,
            parameter: u32,
            value: f32,
        ) -> i32;
        pub fn float_au_cocoa_view_destroy(view: *mut c_void);
        fn float_au_editor_listener_install(
            unit: AudioUnit,
            context: *mut c_void,
            callback: Option<super::EditorEventCallback>,
        ) -> *mut c_void;
        fn float_au_editor_listener_remove(listener: *mut c_void);
        fn float_au_editor_listener_set_suppressed(listener: *mut c_void, suppressed: bool);
        fn float_au_editor_listener_mark_suppressed(
            listener: *mut c_void,
            parameter: u32,
            value: f32,
        );
    }

    pub fn scan_types(types: &[super::FourCc]) -> Result<Vec<AuDescriptor>, AuError> {
        let mut descriptors = Vec::new();
        for component_type in types {
            let query = AudioComponentDescription {
                componentType: *component_type,
                componentSubType: 0,
                componentManufacturer: 0,
                componentFlags: 0,
                componentFlagsMask: 0,
            };
            let mut component = std::ptr::null_mut();
            loop {
                // SAFETY: AudioComponentFindNext only reads the query and returns an opaque system handle.
                component = unsafe { AudioComponentFindNext(component, &query) };
                if component.is_null() {
                    break;
                }
                let mut desc = AudioComponentDescription {
                    componentType: 0,
                    componentSubType: 0,
                    componentManufacturer: 0,
                    componentFlags: 0,
                    componentFlagsMask: 0,
                };
                // SAFETY: desc is a valid out pointer for the returned component.
                let status = unsafe { AudioComponentGetDescription(component, &mut desc) };
                if status != NO_ERR {
                    continue;
                }
                descriptors.push(AuDescriptor {
                    component_type: desc.componentType,
                    component_subtype: desc.componentSubType,
                    component_manufacturer: desc.componentManufacturer,
                    name: copy_component_name(component)
                        .unwrap_or_else(|| super::fourcc_to_string(desc.componentSubType)),
                });
            }
        }
        Ok(descriptors)
    }

    pub struct AuProcessorInner {
        unit: NonNull<c_void>,
        context: Box<InputContext>,
        transport_context: Box<super::AtomicAuTransportContext>,
        render_clock: super::AuRenderClock,
        sample_rate: f64,
        has_audio_input: bool,
        input_buses: Vec<AuAudioBusDescriptor>,
        output_buses: Vec<AuAudioBusDescriptor>,
        parameters: Vec<AuParameter>,
        editor_listener: Option<NonNull<c_void>>,
    }

    impl AuProcessorInner {
        pub fn reset(&mut self) -> Result<(), AuError> {
            // Resetting AU DSP history preserves loaded instrument/program state.
            check(
                unsafe { AudioUnitReset(self.unit.as_ptr(), 0, 0) },
                "AudioUnitReset",
            )
        }

        pub fn editor_host_unit(&self) -> *mut c_void {
            self.unit.as_ptr()
        }

        pub fn editor_listener_raw(&self) -> *mut c_void {
            self.editor_listener
                .map_or(std::ptr::null_mut(), |listener| listener.as_ptr())
        }

        pub fn audio_bus_descriptor(&self) -> AuBusDescriptor {
            AuBusDescriptor {
                inputs: self.input_buses.clone(),
                outputs: self.output_buses.clone(),
            }
        }

        pub fn negotiate_bus_layout(
            &mut self,
            input_channels: &[u32],
            output_channels: &[u32],
        ) -> Result<(), AuError> {
            if input_channels.len() != self.input_buses.len()
                || output_channels.len() != self.output_buses.len()
                || input_channels
                    .iter()
                    .chain(output_channels)
                    .any(|channels| !matches!(channels, 1 | 2))
            {
                return Err(AuError::UnsupportedBusLayout {
                    reason: "bus count or channel width is unsupported",
                });
            }
            let old_inputs = self
                .input_buses
                .iter()
                .map(|bus| bus.channels)
                .collect::<Vec<_>>();
            let old_outputs = self
                .output_buses
                .iter()
                .map(|bus| bus.channels)
                .collect::<Vec<_>>();
            if let Err(error) = self.set_all_stream_formats(input_channels, output_channels) {
                // Best-effort rollback keeps a failed negotiation from leaving a
                // descriptor that disagrees with the native AU format.
                let _ = self.set_all_stream_formats(&old_inputs, &old_outputs);
                return Err(error);
            }
            for (bus, &channels) in self.input_buses.iter_mut().zip(input_channels) {
                bus.channels = channels;
            }
            for (bus, &channels) in self.output_buses.iter_mut().zip(output_channels) {
                bus.channels = channels;
            }
            Ok(())
        }

        pub fn set_editor_event_sink(
            &mut self,
            context: *mut c_void,
            callback: Option<super::EditorEventCallback>,
        ) {
            if let Some(listener) = self.editor_listener.take() {
                unsafe { float_au_editor_listener_remove(listener.as_ptr()) };
            }
            let Some(callback) = callback else {
                return;
            };
            let raw = unsafe {
                float_au_editor_listener_install(self.unit.as_ptr(), context, Some(callback))
            };
            self.editor_listener = NonNull::new(raw);
        }

        pub fn instantiate(
            descriptor: &AuDescriptor,
            sample_rate: f64,
            max_frames: u32,
            mode: AuRenderMode,
        ) -> Result<(Self, AuRenderModeOutcome), AuError> {
            let query = AudioComponentDescription {
                componentType: descriptor.component_type,
                componentSubType: descriptor.component_subtype,
                componentManufacturer: descriptor.component_manufacturer,
                componentFlags: 0,
                componentFlagsMask: 0,
            };
            // SAFETY: query is a valid AudioComponentDescription.
            let component = unsafe { AudioComponentFindNext(std::ptr::null_mut(), &query) };
            if component.is_null() {
                return Err(AuError::NotFound {
                    id: descriptor.stable_id(),
                });
            }

            let mut unit = std::ptr::null_mut();
            // SAFETY: unit is a valid out pointer. Ownership is transferred to this wrapper on success.
            check(
                unsafe { AudioComponentInstanceNew(component, &mut unit) },
                "AudioComponentInstanceNew",
            )?;
            let unit = NonNull::new(unit).ok_or(AuError::OsStatus {
                operation: "AudioComponentInstanceNew",
                status: -1,
            })?;

            let input_count = element_count(unit.as_ptr(), K_AUDIO_UNIT_SCOPE_INPUT)?;
            let output_count = element_count(unit.as_ptr(), K_AUDIO_UNIT_SCOPE_OUTPUT)?;
            if input_count > MAX_AUDIO_BUSES || output_count > MAX_AUDIO_BUSES {
                unsafe { AudioComponentInstanceDispose(unit.as_ptr()) };
                return Err(AuError::UnsupportedBusLayout {
                    reason: "Audio Unit declares too many audio elements",
                });
            }
            let input_buses =
                enumerate_audio_buses(unit.as_ptr(), K_AUDIO_UNIT_SCOPE_INPUT, input_count)?;
            let output_buses =
                enumerate_audio_buses(unit.as_ptr(), K_AUDIO_UNIT_SCOPE_OUTPUT, output_count)?;
            let mut inner = Self {
                unit,
                context: Box::new(InputContext {
                    buses: [InputBusRef::default(); MAX_AUDIO_BUSES],
                }),
                transport_context: Box::new(super::AtomicAuTransportContext::new(
                    super::AuTransportContext::default(),
                )),
                render_clock: super::AuRenderClock::default(),
                sample_rate,
                has_audio_input: input_count > 0 && !descriptor.is_instrument(),
                input_buses,
                output_buses,
                parameters: Vec::new(),
                editor_listener: None,
            };
            let render_mode_outcome = inner.configure(sample_rate, max_frames, mode)?;
            inner.parameters = inner.enumerate_parameters();
            Ok((inner, render_mode_outcome))
        }

        pub fn parameters(&self) -> &[AuParameter] {
            &self.parameters
        }

        fn configure(
            &mut self,
            _sample_rate: f64,
            max_frames: u32,
            mode: AuRenderMode,
        ) -> Result<AuRenderModeOutcome, AuError> {
            self.set_all_stream_formats(
                &self
                    .input_buses
                    .iter()
                    .map(|bus| bus.channels)
                    .collect::<Vec<_>>(),
                &self
                    .output_buses
                    .iter()
                    .map(|bus| bus.channels)
                    .collect::<Vec<_>>(),
            )?;
            let frames_size =
                u32::try_from(std::mem::size_of::<u32>()).map_err(|_| AuError::InvalidBuffer)?;
            // SAFETY: max_frames points to a valid u32.
            let _ = unsafe {
                AudioUnitSetProperty(
                    self.unit.as_ptr(),
                    K_AUDIO_UNIT_PROPERTY_MAXIMUM_FRAMES_PER_SLICE,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    0,
                    (&max_frames as *const u32).cast(),
                    frames_size,
                )
            };

            if self.has_audio_input {
                let callback_size = u32::try_from(std::mem::size_of::<AURenderCallbackStruct>())
                    .map_err(|_| AuError::InvalidBuffer)?;
                for bus in 0..self.input_buses.len() {
                    let callback = AURenderCallbackStruct {
                        inputProc: Some(input_callback),
                        inputProcRefCon: (&mut *self.context as *mut InputContext).cast(),
                    };
                    // SAFETY: callback is a valid render callback descriptor and context outlives the AudioUnit.
                    check(
                        unsafe {
                            AudioUnitSetProperty(
                                self.unit.as_ptr(),
                                K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK,
                                K_AUDIO_UNIT_SCOPE_INPUT,
                                bus as u32,
                                (&callback as *const AURenderCallbackStruct).cast(),
                                callback_size,
                            )
                        },
                        "AudioUnitSetProperty(SetRenderCallback)",
                    )?;
                }
            }

            let host_callbacks = HostCallbackInfo {
                hostUserData: (&*self.transport_context as *const super::AtomicAuTransportContext)
                    .cast_mut()
                    .cast(),
                transportStateProc: Some(au_transport_state_callback),
                transportStateProc2: Some(au_transport_state2_callback),
                beatAndTempoProc: Some(au_beat_and_tempo_callback),
                musicalTimeLocationProc: Some(au_musical_time_location_callback),
            };
            let host_callback_size = u32::try_from(std::mem::size_of::<HostCallbackInfo>())
                .map_err(|_| AuError::InvalidBuffer)?;
            // SAFETY: host_callbacks is a valid HostCallbackInfo and transport_context outlives the AudioUnit.
            let _ = unsafe {
                AudioUnitSetProperty(
                    self.unit.as_ptr(),
                    K_AUDIO_UNIT_PROPERTY_HOST_CALLBACKS,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    0,
                    (&host_callbacks as *const HostCallbackInfo).cast(),
                    host_callback_size,
                )
            };

            let render_mode_outcome = match mode {
                AuRenderMode::Realtime => AuRenderModeOutcome::Realtime,
                AuRenderMode::Offline => set_offline_render_property(self.unit.as_ptr())?,
            };

            // SAFETY: unit is fully configured, including the requested render mode.
            check(
                unsafe { AudioUnitInitialize(self.unit.as_ptr()) },
                "AudioUnitInitialize",
            )?;
            Ok(render_mode_outcome)
        }

        fn set_all_stream_formats(
            &self,
            input_channels: &[u32],
            output_channels: &[u32],
        ) -> Result<(), AuError> {
            let size = u32::try_from(std::mem::size_of::<AudioStreamBasicDescription>())
                .map_err(|_| AuError::InvalidBuffer)?;
            for (scope, channels) in [
                (K_AUDIO_UNIT_SCOPE_INPUT, input_channels),
                (K_AUDIO_UNIT_SCOPE_OUTPUT, output_channels),
            ] {
                for (element, &channel_count) in channels.iter().enumerate() {
                    if !matches!(channel_count, 1 | 2) {
                        return Err(AuError::UnsupportedBusLayout {
                            reason: "only mono and stereo buses are supported",
                        });
                    }
                    let format = AudioStreamBasicDescription {
                        mSampleRate: self.sample_rate,
                        mFormatID: K_AUDIO_FORMAT_LINEAR_PCM,
                        mFormatFlags: K_AUDIO_FORMAT_FLAG_IS_FLOAT
                            | K_AUDIO_FORMAT_FLAG_IS_PACKED
                            | K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED,
                        mBytesPerPacket: 4,
                        mFramesPerPacket: 1,
                        mBytesPerFrame: 4,
                        mChannelsPerFrame: channel_count,
                        mBitsPerChannel: 32,
                        mReserved: 0,
                    };
                    // SAFETY: unit is owned and format points to a live ASBD value of the given size.
                    check(
                        unsafe {
                            AudioUnitSetProperty(
                                self.unit.as_ptr(),
                                K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT,
                                scope,
                                element as u32,
                                (&format as *const AudioStreamBasicDescription).cast(),
                                size,
                            )
                        },
                        "AudioUnitSetProperty(StreamFormat)",
                    )?;
                }
            }
            Ok(())
        }

        fn enumerate_parameters(&self) -> Vec<AuParameter> {
            let mut size = 0_u32;
            let mut writable = 0_u8;
            // SAFETY: out pointers are valid; failure means no parameter list for this AU/scope.
            let status = unsafe {
                AudioUnitGetPropertyInfo(
                    self.unit.as_ptr(),
                    K_AUDIO_UNIT_PROPERTY_PARAMETER_LIST,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    0,
                    &mut size,
                    &mut writable,
                )
            };
            let Ok(param_id_size) = u32::try_from(std::mem::size_of::<u32>()) else {
                return Vec::new();
            };
            if status != NO_ERR || size == 0 || !size.is_multiple_of(param_id_size) {
                return Vec::new();
            }
            let count = (size / param_id_size) as usize;
            let mut ids = vec![0_u32; count];
            let mut io_size = size;
            // SAFETY: ids has exactly `size` bytes and io_size points to that size.
            let status = unsafe {
                AudioUnitGetProperty(
                    self.unit.as_ptr(),
                    K_AUDIO_UNIT_PROPERTY_PARAMETER_LIST,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    0,
                    ids.as_mut_ptr().cast(),
                    &mut io_size,
                )
            };
            if status != NO_ERR {
                return Vec::new();
            }
            ids.into_iter().map(|id| self.parameter_info(id)).collect()
        }

        /// Queries one parameter's real range, default, name, and unit label.
        ///
        /// A component that refuses `ParameterInfo` still gets an entry, because
        /// dropping it would hide a parameter the AU does accept writes for.
        fn parameter_info(&self, id: u32) -> AuParameter {
            let fallback = AuParameter {
                native_flags: None,
                id,
                name: format!("AU Parameter {id}"),
                min: 0.0,
                max: 1.0,
                default: 0.0,
                unit: String::new(),
            };
            let Ok(mut size) = u32::try_from(std::mem::size_of::<AudioUnitParameterInfo>()) else {
                return fallback;
            };
            let mut info = std::mem::MaybeUninit::<AudioUnitParameterInfo>::zeroed();
            // SAFETY: info is sized exactly as the property the AU writes.
            let status = unsafe {
                AudioUnitGetProperty(
                    self.unit.as_ptr(),
                    K_AUDIO_UNIT_PROPERTY_PARAMETER_INFO,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    id,
                    info.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            if status != NO_ERR {
                return fallback;
            }
            // SAFETY: AudioUnitGetProperty returned success, so the struct is initialized.
            let info = unsafe { info.assume_init() };
            let name = if info.cfNameString.is_null() {
                // SAFETY: `name` is a NUL-terminated C string field inside the struct.
                unsafe { CStr::from_ptr(info.name.as_ptr()) }
                    .to_string_lossy()
                    .into_owned()
            } else {
                let name = cf_string_to_string(info.cfNameString).unwrap_or_default();
                if info.flags & K_AUDIO_UNIT_PARAMETER_FLAG_CF_NAME_RELEASE != 0 {
                    // SAFETY: the flag states this CFString is owned by the caller.
                    unsafe { CFRelease(info.cfNameString.cast()) };
                }
                name
            };
            let unit = if info.unitName.is_null() {
                String::new()
            } else {
                cf_string_to_string(info.unitName).unwrap_or_default()
            };
            AuParameter {
                native_flags: Some(info.flags),
                id,
                name: if name.is_empty() { fallback.name } else { name },
                min: f64::from(info.minValue),
                max: f64::from(info.maxValue),
                default: f64::from(info.defaultValue),
                unit,
            }
        }

        pub fn set_parameter(
            &mut self,
            parameter_id: u32,
            value: f64,
            sample_offset: u32,
        ) -> Result<(), AuError> {
            if !value.is_finite() {
                return Err(AuError::InvalidBuffer);
            }
            if let Some(listener) = self.editor_listener {
                // Host-originated restoration must not echo as a new editor
                // gesture. The guard is atomic in the native listener.
                unsafe { float_au_editor_listener_set_suppressed(listener.as_ptr(), true) };
                unsafe {
                    float_au_editor_listener_mark_suppressed(
                        listener.as_ptr(),
                        parameter_id,
                        value as f32,
                    )
                };
            }
            // SAFETY: all arguments are scalars and the unit is initialized.
            let result = check(
                unsafe {
                    AudioUnitSetParameter(
                        self.unit.as_ptr(),
                        parameter_id,
                        K_AUDIO_UNIT_SCOPE_GLOBAL,
                        0,
                        value as f32,
                        sample_offset,
                    )
                },
                "AudioUnitSetParameter",
            );
            if let Some(listener) = self.editor_listener {
                unsafe { float_au_editor_listener_set_suppressed(listener.as_ptr(), false) };
            }
            result
        }

        pub fn parameter(&self, parameter_id: u32) -> Result<f64, AuError> {
            let mut value = 0.0_f32;
            // SAFETY: value is a live out pointer for one f32.
            check(
                unsafe {
                    AudioUnitGetParameter(
                        self.unit.as_ptr(),
                        parameter_id,
                        K_AUDIO_UNIT_SCOPE_GLOBAL,
                        0,
                        &mut value,
                    )
                },
                "AudioUnitGetParameter",
            )?;
            Ok(f64::from(value))
        }

        pub fn state(&self) -> Result<Vec<u8>, AuError> {
            let plist = super::document_state_property(|property| {
                let mut plist: *const c_void = std::ptr::null();
                let mut size = u32::try_from(std::mem::size_of::<*const c_void>())
                    .map_err(|_| AuError::InvalidBuffer)?;
                // SAFETY: each attempt uses fresh live out pointers sized for
                // one CFPropertyListRef. Failed calls have no usable result.
                check(
                    unsafe {
                        AudioUnitGetProperty(
                            self.unit.as_ptr(),
                            property,
                            K_AUDIO_UNIT_SCOPE_GLOBAL,
                            0,
                            (&mut plist as *mut *const c_void).cast(),
                            &mut size,
                        )
                    },
                    "AudioUnitGetProperty(DocumentState)",
                )?;
                if plist.is_null() && property != K_AUDIO_UNIT_PROPERTY_CLASS_INFO {
                    return Err(AuError::InvalidBuffer);
                }
                Ok(plist)
            })?;
            if plist.is_null() {
                return Ok(Vec::new());
            }
            // SAFETY: plist is a live CFPropertyList returned by the AU; ownership is ours.
            let data = unsafe {
                CFPropertyListCreateData(
                    std::ptr::null(),
                    plist,
                    K_CF_PROPERTY_LIST_XML_FORMAT_V1_0,
                    0,
                    std::ptr::null_mut(),
                )
            };
            // SAFETY: ClassInfo follows the Get rule only for the AU's copy; the
            // documented contract hands ownership of the returned list to the caller.
            unsafe { CFRelease(plist) };
            if data.is_null() {
                return Err(AuError::OsStatus {
                    operation: "CFPropertyListCreateData",
                    status: -1,
                });
            }
            // SAFETY: data is a live CFData created above.
            let bytes = unsafe {
                let length = CFDataGetLength(data).max(0) as usize;
                let ptr = CFDataGetBytePtr(data);
                let bytes = if ptr.is_null() || length == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(ptr, length).to_vec()
                };
                CFRelease(data);
                bytes
            };
            Ok(bytes)
        }

        pub fn set_state(&mut self, state: &[u8]) -> Result<(), AuError> {
            if state.is_empty() {
                return Ok(());
            }
            let length = isize::try_from(state.len()).map_err(|_| AuError::InvalidBuffer)?;
            // SAFETY: state is valid for `length` bytes for the duration of the call.
            let data = unsafe { CFDataCreate(std::ptr::null(), state.as_ptr(), length) };
            if data.is_null() {
                return Err(AuError::InvalidBuffer);
            }
            // SAFETY: data is a live CFData holding the serialized property list.
            let plist = unsafe {
                CFPropertyListCreateWithData(
                    std::ptr::null(),
                    data,
                    K_CF_PROPERTY_LIST_IMMUTABLE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            // SAFETY: data was created above and is no longer needed.
            unsafe { CFRelease(data) };
            if plist.is_null() {
                // Malformed blobs are a state error, not a system failure.
                return Err(AuError::InvalidBuffer);
            }
            let size = u32::try_from(std::mem::size_of::<*const c_void>())
                .map_err(|_| AuError::InvalidBuffer)?;
            let result = super::document_state_property(|property| {
                // SAFETY: plist remains live for both attempts. The AU retains
                // anything it needs; ownership stays here until final release.
                check(
                    unsafe {
                        AudioUnitSetProperty(
                            self.unit.as_ptr(),
                            property,
                            K_AUDIO_UNIT_SCOPE_GLOBAL,
                            0,
                            (&plist as *const *const c_void).cast(),
                            size,
                        )
                    },
                    "AudioUnitSetProperty(DocumentState)",
                )
            });
            // SAFETY: plist was created by this function and the AU retained what it needs.
            unsafe { CFRelease(plist) };
            result
        }

        pub fn latency_samples(&self) -> u32 {
            let mut seconds = 0.0_f64;
            let Ok(mut size) = u32::try_from(std::mem::size_of::<f64>()) else {
                return 0;
            };
            // SAFETY: seconds and size are live out pointers for one Float64.
            let status = unsafe {
                AudioUnitGetProperty(
                    self.unit.as_ptr(),
                    K_AUDIO_UNIT_PROPERTY_LATENCY,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    0,
                    (&mut seconds as *mut f64).cast(),
                    &mut size,
                )
            };
            if status != NO_ERR || !seconds.is_finite() || seconds <= 0.0 {
                return 0;
            }
            (seconds * self.sample_rate)
                .round()
                .min(f64::from(u32::MAX)) as u32
        }

        pub fn process_interleaved(
            &mut self,
            input: &[f32],
            output: &mut [f32],
        ) -> Result<(), AuError> {
            if input.len() != output.len() || !input.len().is_multiple_of(2) {
                return Err(AuError::InvalidBuffer);
            }
            let frames = input.len() / 2;
            let (input_left, input_right) = input.split_at(frames);
            let (output_left, output_right) = output.split_at_mut(frames);
            let input_bus = AuInputBus {
                channels: 2,
                left: Some(input_left),
                right: Some(input_right),
            };
            let output_bus = AuOutputBus {
                channels: 2,
                left: output_left,
                right: output_right,
            };
            if !self.has_audio_input {
                self.process_buses_internal(&[], &mut [output_bus], true)
            } else {
                self.process_buses_internal(
                    std::slice::from_ref(&input_bus),
                    &mut [output_bus],
                    true,
                )
            }
        }

        pub fn process_buses(
            &mut self,
            inputs: &[AuInputBus<'_>],
            outputs: &mut [AuOutputBus<'_>],
        ) -> Result<(), AuError> {
            self.process_buses_internal(inputs, outputs, false)
        }

        fn process_buses_internal(
            &mut self,
            inputs: &[AuInputBus<'_>],
            outputs: &mut [AuOutputBus<'_>],
            legacy_main_only: bool,
        ) -> Result<(), AuError> {
            if (inputs.len() != self.input_buses.len()
                && (self.has_audio_input || !inputs.is_empty()))
                || (!legacy_main_only && outputs.len() != self.output_buses.len())
                || (legacy_main_only && outputs.is_empty())
            {
                return Err(AuError::UnsupportedBusLayout {
                    reason: "process bus count does not match negotiated layout",
                });
            }
            let mut frames = None;
            for (index, bus) in inputs.iter().enumerate() {
                if !matches!(bus.channels, 1 | 2)
                    || bus.channels != self.input_buses[index].channels
                {
                    return Err(AuError::UnsupportedBusLayout {
                        reason: "input channel width does not match negotiated layout",
                    });
                }
                let bus_frames = bus.left.or(bus.right).map_or(0, |samples| samples.len());
                if bus.left.is_some_and(|samples| samples.len() != bus_frames)
                    || bus.right.is_some_and(|samples| samples.len() != bus_frames)
                {
                    return Err(AuError::InvalidBuffer);
                }
                if let Some(expected) = frames {
                    if expected != bus_frames {
                        return Err(AuError::InvalidBuffer);
                    }
                } else {
                    frames = Some(bus_frames);
                }
                self.context.buses[index] = InputBusRef {
                    left: bus
                        .left
                        .map_or(std::ptr::null(), |samples| samples.as_ptr()),
                    right: bus
                        .right
                        .map_or(std::ptr::null(), |samples| samples.as_ptr()),
                    channels: bus.channels,
                    frames: bus_frames,
                };
            }
            for (index, bus) in outputs.iter_mut().enumerate() {
                if !matches!(bus.channels, 1 | 2)
                    || bus.channels != self.output_buses[index].channels
                {
                    return Err(AuError::UnsupportedBusLayout {
                        reason: "output channel width does not match negotiated layout",
                    });
                }
                let bus_frames = bus.left.len();
                if (bus.channels == 2 && bus.right.len() != bus_frames)
                    || (bus.channels == 1 && !bus.right.is_empty())
                {
                    return Err(AuError::InvalidBuffer);
                }
                if let Some(expected) = frames {
                    if expected != bus_frames {
                        return Err(AuError::InvalidBuffer);
                    }
                } else {
                    frames = Some(bus_frames);
                }
                let frames_u32 = u32::try_from(bus_frames).map_err(|_| AuError::InvalidBuffer)?;
                let byte_size = u32::try_from(std::mem::size_of_val(bus.left))
                    .map_err(|_| AuError::InvalidBuffer)?;
                let mut buffers = AudioBufferList2 {
                    mNumberBuffers: bus.channels,
                    mBuffers: [
                        AudioBuffer {
                            mNumberChannels: 1,
                            mDataByteSize: byte_size,
                            mData: bus.left.as_mut_ptr().cast(),
                        },
                        AudioBuffer {
                            mNumberChannels: 1,
                            mDataByteSize: byte_size,
                            mData: if bus.channels == 2 {
                                bus.right.as_mut_ptr().cast()
                            } else {
                                std::ptr::null_mut()
                            },
                        },
                    ],
                };
                let timestamp = AudioTimeStamp {
                    mSampleTime: self.render_clock.sample_time(),
                    mFlags: K_AUDIO_TIME_STAMP_SAMPLE_TIME_VALID,
                    ..AudioTimeStamp::default()
                };
                let mut flags = 0_u32;
                // SAFETY: buffers point to caller-owned output slices for this call.
                check(
                    unsafe {
                        AudioUnitRender(
                            self.unit.as_ptr(),
                            &mut flags,
                            &timestamp,
                            index as u32,
                            frames_u32,
                            &mut buffers,
                        )
                    },
                    "AudioUnitRender",
                )?;
                clear_output_when_audio_unit_reports_silence(flags, bus);
            }
            let frames = frames.unwrap_or(0);
            self.render_clock.advance(frames);
            Ok(())
        }

        pub fn send_midi_event(
            &mut self,
            status: u8,
            data1: u8,
            data2: u8,
            sample_offset: u32,
        ) -> Result<(), AuError> {
            // SAFETY: unit is initialized and scalar MIDI arguments have no borrowed lifetime.
            check(
                unsafe {
                    MusicDeviceMIDIEvent(
                        self.unit.as_ptr(),
                        u32::from(status),
                        u32::from(data1),
                        u32::from(data2),
                        sample_offset,
                    )
                },
                "MusicDeviceMIDIEvent",
            )
        }

        pub fn set_transport_context(&mut self, context: &super::AuTransportContext) {
            // Only engine relocation epochs identify a seek/loop wrap. A sandbox
            // child can legitimately skip audio blocks while catching up.
            self.transport_context
                .store_with_discontinuity(*context, false);
        }
    }

    unsafe extern "C" fn au_transport_state_callback(
        host_user_data: *mut c_void,
        out_is_playing: *mut u8,
        out_transport_changed: *mut u8,
        out_current_sample: *mut f64,
        out_is_cycling: *mut u8,
        out_cycle_start_beat: *mut f64,
        out_cycle_end_beat: *mut f64,
    ) -> OSStatus {
        // SAFETY: the v1 ABI has no recording output; the common v2 implementation
        // accepts a null output and both signatures match the SDK contract test.
        unsafe {
            au_transport_state2_callback(
                host_user_data,
                out_is_playing,
                std::ptr::null_mut(),
                out_transport_changed,
                out_current_sample,
                out_is_cycling,
                out_cycle_start_beat,
                out_cycle_end_beat,
            )
        }
    }

    unsafe extern "C" fn au_transport_state2_callback(
        host_user_data: *mut c_void,
        out_is_playing: *mut u8,
        out_is_recording: *mut u8,
        out_transport_changed: *mut u8,
        out_current_sample: *mut f64,
        out_is_cycling: *mut u8,
        out_cycle_start_beat: *mut f64,
        out_cycle_end_beat: *mut f64,
    ) -> OSStatus {
        if host_user_data.is_null() {
            return -1;
        }
        // SAFETY: callbacks retain this boxed context until AudioUnit disposal;
        // all accesses are atomic and a contended snapshot fails without blocking.
        let Some((ctx, changed)) =
            (unsafe { &*(host_user_data as *const super::AtomicAuTransportContext) })
                .snapshot_for_transport_callback()
        else {
            return -10863;
        };
        // SAFETY: each non-null output is a writable SDK-typed pointer supplied by
        // the AudioUnit; v1 deliberately passes null for the recording output.
        unsafe {
            if !out_is_playing.is_null() {
                *out_is_playing = u8::from(ctx.playing);
            }
            if !out_is_recording.is_null() {
                *out_is_recording = u8::from(ctx.recording);
            }
            if !out_transport_changed.is_null() {
                *out_transport_changed = u8::from(changed);
            }
            if !out_current_sample.is_null() {
                *out_current_sample = ctx.current_sample;
            }
            if !out_is_cycling.is_null() {
                *out_is_cycling = u8::from(ctx.cycling);
            }
            if !out_cycle_start_beat.is_null() {
                *out_cycle_start_beat = ctx.cycle_start_beat;
            }
            if !out_cycle_end_beat.is_null() {
                *out_cycle_end_beat = ctx.cycle_end_beat;
            }
        }
        NO_ERR
    }

    unsafe extern "C" fn au_beat_and_tempo_callback(
        host_user_data: *mut c_void,
        out_current_beat: *mut f64,
        out_current_tempo: *mut f64,
    ) -> OSStatus {
        if host_user_data.is_null() {
            return -1;
        }
        // SAFETY: hostUserData points to the boxed atomic context installed before
        // AudioUnit initialization; it remains alive until after unit disposal.
        let Some((ctx, _)) =
            (unsafe { &*(host_user_data as *const super::AtomicAuTransportContext) })
                .snapshot_versioned()
        else {
            return -10863;
        };
        if !out_current_beat.is_null() {
            unsafe { *out_current_beat = ctx.current_beat };
        }
        if !out_current_tempo.is_null() {
            unsafe { *out_current_tempo = ctx.tempo };
        }
        NO_ERR
    }

    unsafe extern "C" fn au_musical_time_location_callback(
        host_user_data: *mut c_void,
        out_delta_sample_offset_to_next_beat: *mut u32,
        out_time_sig_numerator: *mut f32,
        out_time_sig_denominator: *mut u32,
        out_current_measure_down_beat: *mut f64,
    ) -> OSStatus {
        if host_user_data.is_null() {
            return -1;
        }
        // SAFETY: hostUserData points to the boxed atomic context installed before
        // AudioUnit initialization; it remains alive until after unit disposal.
        let Some((ctx, _)) =
            (unsafe { &*(host_user_data as *const super::AtomicAuTransportContext) })
                .snapshot_versioned()
        else {
            return -10863;
        };
        if !out_delta_sample_offset_to_next_beat.is_null() {
            let samples_per_beat = if ctx.tempo > 0.0 {
                (60.0 / ctx.tempo) * ctx.sample_rate
            } else {
                ctx.sample_rate
            };
            let beat_fraction = ctx.current_beat.fract().abs();
            let remaining_beat = if beat_fraction > 0.0 {
                1.0 - beat_fraction
            } else {
                0.0
            };
            let delta_samples = (remaining_beat * samples_per_beat).round().max(0.0) as u32;
            unsafe { *out_delta_sample_offset_to_next_beat = delta_samples };
        }
        if !out_time_sig_numerator.is_null() {
            unsafe { *out_time_sig_numerator = ctx.time_sig_numerator };
        }
        if !out_time_sig_denominator.is_null() {
            unsafe { *out_time_sig_denominator = ctx.time_sig_denominator };
        }
        if !out_current_measure_down_beat.is_null() {
            unsafe { *out_current_measure_down_beat = ctx.bar_start_beat };
        }
        NO_ERR
    }

    impl Drop for AuProcessorInner {
        fn drop(&mut self) {
            // SAFETY: unit is owned by this wrapper and may be uninitialized/disposed during drop.
            unsafe {
                if let Some(listener) = self.editor_listener.take() {
                    float_au_editor_listener_remove(listener.as_ptr());
                }
                let _ = AudioUnitUninitialize(self.unit.as_ptr());
                let _ = AudioComponentInstanceDispose(self.unit.as_ptr());
            }
        }
    }

    extern "C" fn input_callback(
        ref_con: *mut c_void,
        _action_flags: *mut AudioUnitRenderActionFlags,
        _time_stamp: *const AudioTimeStamp,
        _bus_number: u32,
        number_frames: u32,
        data: *mut AudioBufferList2,
    ) -> OSStatus {
        if ref_con.is_null() || data.is_null() {
            return -50;
        }
        // SAFETY: AudioUnit calls with the InputContext pointer installed during configure.
        let context = unsafe { &*(ref_con.cast::<InputContext>()) };
        // SAFETY: AudioUnit supplies a valid AudioBufferList for the configured non-interleaved format.
        let data = unsafe { &mut *data };
        let bus_index = _bus_number as usize;
        if bus_index >= MAX_AUDIO_BUSES {
            return -50;
        }
        let input = context.buses[bus_index];
        let frames = number_frames as usize;
        // A mono input element (negotiated mono stream format) pulls exactly
        // one non-interleaved buffer; only a stereo element pulls two.
        if input.channels == 0
            || input.frames < frames
            || input.channels > 2
            || data.mNumberBuffers < input.channels
        {
            return -50;
        }
        for channel in 0..input.channels as usize {
            let buffer = &mut data.mBuffers[channel];
            let Some(out) = NonNull::new(buffer.mData.cast::<f32>()) else {
                return -50;
            };
            let Ok(byte_size) = u32::try_from(frames * std::mem::size_of::<f32>()) else {
                return -50;
            };
            buffer.mDataByteSize = byte_size;
            // SAFETY: AU provided `frames` writable f32 values in this channel buffer.
            let output = unsafe { std::slice::from_raw_parts_mut(out.as_ptr(), frames) };
            let source = if channel == 0 {
                input.left
            } else {
                input.right
            };
            for (frame, sample) in output.iter_mut().enumerate() {
                *sample = if source.is_null() {
                    0.0
                } else {
                    // SAFETY: the process call validated `source` for `frames` samples.
                    unsafe { *source.add(frame) }
                };
            }
        }
        NO_ERR
    }

    fn copy_component_name(component: AudioComponent) -> Option<String> {
        let mut string_ref = std::ptr::null();
        // SAFETY: string_ref is a valid out pointer; CF object is released below on success.
        let status = unsafe { AudioComponentCopyName(component, &mut string_ref) };
        if status != NO_ERR || string_ref.is_null() {
            return None;
        }
        let result = cf_string_to_string(string_ref);
        // SAFETY: string_ref follows CoreFoundation create/copy ownership rule.
        unsafe { CFRelease(string_ref.cast()) };
        result
    }

    fn cf_string_to_string(string_ref: CFStringRef) -> Option<String> {
        const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
        // SAFETY: string_ref is a live CFStringRef.
        let ptr = unsafe { CFStringGetCStringPtr(string_ref, K_CF_STRING_ENCODING_UTF8) };
        if !ptr.is_null() {
            // SAFETY: CoreFoundation returned a NUL-terminated UTF-8 pointer.
            return Some(
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        let mut buffer = [0_i8; 512];
        // SAFETY: buffer is writable and string_ref is live.
        let ok = unsafe {
            CFStringGetCString(
                string_ref,
                buffer.as_mut_ptr(),
                buffer.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        (ok != 0).then(|| {
            // SAFETY: CFStringGetCString wrote a NUL-terminated string on success.
            unsafe { CStr::from_ptr(buffer.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        })
    }

    fn element_count(unit: AudioUnit, scope: u32) -> Result<usize, AuError> {
        let mut count = 0_u32;
        let mut size =
            u32::try_from(std::mem::size_of::<u32>()).map_err(|_| AuError::InvalidBuffer)?;
        // SAFETY: count and size are live out pointers sized for one u32.
        check(
            unsafe {
                AudioUnitGetProperty(
                    unit,
                    K_AUDIO_UNIT_PROPERTY_ELEMENT_COUNT,
                    scope,
                    0,
                    (&mut count as *mut u32).cast(),
                    &mut size,
                )
            },
            "AudioUnitGetProperty(ElementCount)",
        )?;
        usize::try_from(count).map_err(|_| AuError::InvalidBuffer)
    }

    fn enumerate_audio_buses(
        unit: AudioUnit,
        scope: u32,
        count: usize,
    ) -> Result<Vec<AuAudioBusDescriptor>, AuError> {
        let mut buses = Vec::with_capacity(count);
        for index in 0..count {
            let mut format = std::mem::MaybeUninit::<AudioStreamBasicDescription>::zeroed();
            let mut size = u32::try_from(std::mem::size_of::<AudioStreamBasicDescription>())
                .map_err(|_| AuError::InvalidBuffer)?;
            // SAFETY: format and size are live out pointers for one ASBD.
            check(
                unsafe {
                    AudioUnitGetProperty(
                        unit,
                        K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT,
                        scope,
                        index as u32,
                        format.as_mut_ptr().cast(),
                        &mut size,
                    )
                },
                "AudioUnitGetProperty(StreamFormat)",
            )?;
            // SAFETY: AudioUnitGetProperty returned success.
            let format = unsafe { format.assume_init() };
            if !matches!(format.mChannelsPerFrame, 1 | 2) {
                return Err(AuError::UnsupportedBusLayout {
                    reason: "Audio Unit bus has unsupported channel width",
                });
            }
            let is_input = scope == K_AUDIO_UNIT_SCOPE_INPUT;
            let is_main = index == 0;
            buses.push(AuAudioBusDescriptor {
                index: index as u32,
                name: format!("{} {index}", if is_input { "Input" } else { "Output" }),
                channels: format.mChannelsPerFrame,
                role: if is_main {
                    AuBusRole::Main
                } else if is_input {
                    AuBusRole::Sidechain
                } else {
                    AuBusRole::Auxiliary
                },
                is_main,
                is_sidechain: is_input && !is_main,
                active: true,
                supports_mono: true,
                supports_stereo: true,
            });
        }
        Ok(buses)
    }

    fn check(status: OSStatus, operation: &'static str) -> Result<(), AuError> {
        if status == NO_ERR {
            Ok(())
        } else {
            Err(AuError::OsStatus { operation, status })
        }
    }
    #[cfg(test)]
    mod host_callback_contract_tests {
        use super::*;
        use std::sync::atomic::Ordering;

        unsafe extern "C" {
            fn float_au_host_callback_offset(field: u32) -> usize;
            fn float_au_test_host_callback_values(info: *const HostCallbackInfo) -> i32;
        }

        #[test]
        fn sdk_invokes_v1_v2_tempo_and_musical_callbacks_with_correct_outputs() {
            host_callback_layout_matches_apple_sdk();
            let context = super::super::AtomicAuTransportContext::new(Default::default());
            context.store(super::super::AuTransportContext {
                current_sample: 12345.0,
                current_beat: 9.25,
                bar_start_beat: 8.0,
                cycle_start_beat: 2.0,
                cycle_end_beat: 6.0,
                time_sig_numerator: 3.0,
                time_sig_denominator: 8,
                recording: true,
                cycling: true,
                ..Default::default()
            });
            let info = HostCallbackInfo {
                hostUserData: (&context as *const super::super::AtomicAuTransportContext)
                    .cast_mut()
                    .cast(),
                beatAndTempoProc: Some(au_beat_and_tempo_callback),
                musicalTimeLocationProc: Some(au_musical_time_location_callback),
                transportStateProc: Some(au_transport_state_callback),
                transportStateProc2: Some(au_transport_state2_callback),
            };
            // SAFETY: layout is checked against the SDK above, all function pointers
            // match its ABI and the stack context outlives this synchronous SDK probe.
            assert_eq!(unsafe { float_au_test_host_callback_values(&info) }, 1);
        }

        #[test]
        fn contended_musical_callbacks_reject_without_overwriting_outputs() {
            let context = super::super::AtomicAuTransportContext::new(Default::default());
            let pointer = (&context as *const super::super::AtomicAuTransportContext)
                .cast_mut()
                .cast();
            context.sequence.fetch_add(1, Ordering::SeqCst);
            let mut beat = -9.0;
            let mut tempo = -8.0;
            let mut delta = 77;
            let mut numerator = -7.0;
            let mut denominator = 66;
            let mut downbeat = -6.0;
            // SAFETY: all outputs are correctly typed stack values, and the context
            // lives until both synchronous callback calls have returned.
            unsafe {
                assert_eq!(
                    au_beat_and_tempo_callback(pointer, &mut beat, &mut tempo),
                    -10863
                );
                assert_eq!(
                    au_musical_time_location_callback(
                        pointer,
                        &mut delta,
                        &mut numerator,
                        &mut denominator,
                        &mut downbeat
                    ),
                    -10863
                );
            }
            assert_eq!((beat, tempo), (-9.0, -8.0));
            assert_eq!(
                (delta, numerator, denominator, downbeat),
                (77, -7.0, 66, -6.0)
            );
        }

        #[test]
        fn host_callback_layout_matches_apple_sdk() {
            let rust_offsets = [
                std::mem::offset_of!(HostCallbackInfo, hostUserData),
                std::mem::offset_of!(HostCallbackInfo, beatAndTempoProc),
                std::mem::offset_of!(HostCallbackInfo, musicalTimeLocationProc),
                std::mem::offset_of!(HostCallbackInfo, transportStateProc),
                std::mem::offset_of!(HostCallbackInfo, transportStateProc2),
                std::mem::size_of::<HostCallbackInfo>(),
            ];
            for (field, rust_offset) in rust_offsets.into_iter().enumerate() {
                // SAFETY: the SDK probe accepts only a scalar field index and returns a size.
                let sdk_offset = unsafe { float_au_host_callback_offset(field as u32) };
                assert_eq!(rust_offset, sdk_offset, "SDK field {field}");
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::{
        AuBusDescriptor, AuDescriptor, AuError, AuInputBus, AuOutputBus, AuParameter, AuRenderMode,
        AuRenderModeOutcome,
    };

    pub fn scan_types(_types: &[super::FourCc]) -> Result<Vec<AuDescriptor>, AuError> {
        Ok(Vec::new())
    }

    pub struct AuProcessorInner;

    impl AuProcessorInner {
        pub fn reset(&mut self) -> Result<(), AuError> {
            Ok(())
        }

        pub fn editor_host_unit(&self) -> *mut std::ffi::c_void {
            std::ptr::null_mut()
        }

        pub fn editor_listener_raw(&self) -> *mut std::ffi::c_void {
            std::ptr::null_mut()
        }

        pub fn set_editor_event_sink(
            &mut self,
            _context: *mut std::ffi::c_void,
            _callback: Option<super::EditorEventCallback>,
        ) {
        }

        pub fn set_parameter(
            &mut self,
            _parameter_id: u32,
            _value: f64,
            _sample_offset: u32,
        ) -> Result<(), AuError> {
            Err(AuError::Unavailable)
        }

        pub fn parameter(&self, _parameter_id: u32) -> Result<f64, AuError> {
            Err(AuError::Unavailable)
        }

        pub fn state(&self) -> Result<Vec<u8>, AuError> {
            Err(AuError::Unavailable)
        }

        pub fn set_state(&mut self, _state: &[u8]) -> Result<(), AuError> {
            Err(AuError::Unavailable)
        }

        pub fn latency_samples(&self) -> u32 {
            0
        }

        pub fn audio_bus_descriptor(&self) -> AuBusDescriptor {
            AuBusDescriptor::default()
        }

        pub fn negotiate_bus_layout(
            &mut self,
            _input_channels: &[u32],
            _output_channels: &[u32],
        ) -> Result<(), AuError> {
            Err(AuError::Unavailable)
        }

        pub fn instantiate(
            descriptor: &AuDescriptor,
            _sample_rate: f64,
            _max_frames: u32,
            _mode: AuRenderMode,
        ) -> Result<(Self, AuRenderModeOutcome), AuError> {
            Err(AuError::NotFound {
                id: descriptor.stable_id(),
            })
        }

        pub fn parameters(&self) -> &[AuParameter] {
            &[]
        }

        pub fn process_interleaved(
            &mut self,
            _input: &[f32],
            _output: &mut [f32],
        ) -> Result<(), AuError> {
            Err(AuError::Unavailable)
        }

        pub fn process_buses(
            &mut self,
            _inputs: &[AuInputBus<'_>],
            _outputs: &mut [AuOutputBus<'_>],
        ) -> Result<(), AuError> {
            Err(AuError::Unavailable)
        }

        pub fn send_midi_event(
            &mut self,
            _status: u8,
            _data1: u8,
            _data2: u8,
            _sample_offset: u32,
        ) -> Result<(), AuError> {
            Err(AuError::Unavailable)
        }

        pub fn set_transport_context(&mut self, _context: &super::AuTransportContext) {}
    }
}

#[cfg(test)]
mod tests {
    use super::AuOutputBus;
    use super::{AuError, AuMidiEvent, SplitRenderTarget, drive_split_render, retain_split_midi};

    #[derive(Debug, PartialEq)]
    enum NativeCall {
        Parameter(u32, f64),
        Midi(u8, u32),
        Render(usize, usize),
    }

    #[derive(Default)]
    struct RecordingTarget(Vec<NativeCall>);

    impl SplitRenderTarget for RecordingTarget {
        fn apply_parameter(&mut self, parameter_id: u32, value: f64) -> Result<(), AuError> {
            self.0.push(NativeCall::Parameter(parameter_id, value));
            Ok(())
        }

        fn dispatch_midi(&mut self, event: AuMidiEvent) -> Result<(), AuError> {
            self.0
                .push(NativeCall::Midi(event.data1, event.sample_offset));
            Ok(())
        }

        fn render_span(&mut self, start: usize, end: usize) -> Result<(), AuError> {
            self.0.push(NativeCall::Render(start, end));
            Ok(())
        }
    }

    fn note(key: u8, sample_offset: u32) -> AuMidiEvent {
        AuMidiEvent {
            status: 0x90,
            data1: key,
            data2: 100,
            sample_offset,
        }
    }

    #[test]
    fn split_midi_retention_is_stable_by_offset_and_bounded() {
        let mut queue = Vec::with_capacity(4);
        for event in [note(64, 96), note(60, 0), note(62, 37), note(63, 37)] {
            retain_split_midi(&mut queue, event).unwrap();
        }
        let keys: Vec<_> = queue.iter().map(|e| (e.data1, e.sample_offset)).collect();
        assert_eq!(keys, [(60, 0), (62, 37), (63, 37), (64, 96)]);
        assert!(matches!(
            retain_split_midi(&mut queue, note(65, 1)),
            Err(AuError::InvalidBuffer)
        ));
        assert_eq!((queue.len(), queue.capacity()), (4, 4));
    }

    #[test]
    fn split_render_dispatches_midi_before_its_span_with_rebased_offset() {
        use NativeCall::{Midi, Parameter, Render};
        let parameters = [(7, 37, 0.5), (7, 64, 0.25)];
        // Stably offset-sorted, as AuProcessor::send_midi retains them; 200 is
        // past the 128-frame block and keeps its past-the-end position.
        let midi = [
            note(60, 0),
            note(61, 36),
            note(62, 37),
            note(63, 37),
            note(64, 96),
            note(65, 200),
        ];
        let mut target = RecordingTarget::default();
        drive_split_render(&parameters, &midi, 128, &mut target).unwrap();
        assert_eq!(
            target.0,
            [
                Midi(60, 0),
                Midi(61, 36),
                Render(0, 37),
                Parameter(7, 0.5),
                Midi(62, 0),
                Midi(63, 0),
                Render(37, 64),
                Parameter(7, 0.25),
                Midi(64, 32),
                Midi(65, 136),
                Render(64, 128),
            ]
        );
    }

    #[test]
    fn audio_unit_output_silence_flag_clears_reused_buffers() {
        let mut left = [0.25_f32; 4];
        let mut right = [-0.5_f32; 4];
        let mut outputs = [AuOutputBus {
            channels: 2,
            left: &mut left,
            right: &mut right,
        }];

        super::clear_output_when_audio_unit_reports_silence(0, &mut outputs[0]);
        assert_eq!(outputs[0].left, [0.25; 4]);
        assert_eq!(outputs[0].right, [-0.5; 4]);
        super::clear_output_when_audio_unit_reports_silence(
            super::AUDIO_UNIT_RENDER_OUTPUT_IS_SILENCE,
            &mut outputs[0],
        );
        assert_eq!(outputs[0].left, [0.0; 4]);
        assert_eq!(outputs[0].right, [0.0; 4]);
    }

    #[test]
    fn render_clock_advances_independently_of_parked_transport_position() {
        let mut render_clock = super::AuRenderClock::default();
        for (project_sample, expected_render_sample) in [
            (512.0, 0.0),
            (512.0, 512.0),
            (48_000.0, 1_024.0),
            (512.0, 1_536.0),
        ] {
            let transport = super::AuTransportContext {
                current_sample: project_sample,
                playing: false,
                ..super::AuTransportContext::default()
            };
            assert_eq!(transport.current_sample, project_sample);
            assert_eq!(render_clock.sample_time(), expected_render_sample);
            render_clock.advance(512);
        }
    }

    #[test]
    fn document_state_keeps_full_state_when_the_component_supports_it() {
        let mut requested = Vec::new();
        let result: Result<_, ()> = super::document_state_property(|property| {
            requested.push(property);
            Ok("document-specific state")
        });
        assert_eq!(result, Ok("document-specific state"));
        assert_eq!(requested, [50]);
    }

    #[test]
    fn document_state_falls_back_for_legacy_components_and_preserves_final_error() {
        let mut requested = Vec::new();
        let result = super::document_state_property(|property| {
            requested.push(property);
            if property == 50 {
                Err("unsupported")
            } else {
                Ok("legacy state")
            }
        });
        assert_eq!(result, Ok("legacy state"));
        assert_eq!(requested, [50, 0]);
        let result: Result<(), _> = super::document_state_property(|property| {
            Err(if property == 50 {
                "document failed"
            } else {
                "legacy failed"
            })
        });
        assert_eq!(result, Err("legacy failed"));
    }
    use super::*;

    #[test]
    fn stable_id_roundtrips_fourcc_codes() {
        let descriptor = AuDescriptor {
            component_type: u32::from_be_bytes(*b"aufx"),
            component_subtype: u32::from_be_bytes(*b"lpas"),
            component_manufacturer: u32::from_be_bytes(*b"appl"),
            name: "Lowpass".to_owned(),
        };
        let parsed = AuDescriptor::from_stable_id(&descriptor.stable_id()).unwrap();
        assert_eq!(parsed.component_type, descriptor.component_type);
        assert_eq!(parsed.component_subtype, descriptor.component_subtype);
        assert_eq!(
            parsed.component_manufacturer,
            descriptor.component_manufacturer
        );
    }

    #[test]
    fn pitch_bend_and_cc_contract_preserves_raw_au_midi_bytes() {
        let pitch_bend = AuMidiEvent {
            status: 0xE0,
            data1: 0x00,
            data2: 0x40,
            sample_offset: 17,
        };
        assert_eq!(
            (pitch_bend.status, pitch_bend.data1, pitch_bend.data2),
            (0xE0, 0x00, 0x40)
        );
        let control_change = AuMidiEvent {
            status: 0xB0,
            data1: 64,
            data2: 127,
            sample_offset: 23,
        };
        assert_eq!(
            (
                control_change.status,
                control_change.data1,
                control_change.data2,
            ),
            (0xB0, 64, 127)
        );
        let program_change = AuMidiEvent {
            status: 0xC5, // Channel 6
            data1: 42,
            data2: 0,
            sample_offset: 31,
        };
        assert_eq!(
            (
                program_change.status,
                program_change.data1,
                program_change.data2,
            ),
            (0xC5, 42, 0)
        );
    }

    #[test]
    fn transport_context_defaults() {
        let transport = AuTransportContext::default();
        assert_eq!(transport.tempo, 120.0);
        assert_eq!(transport.sample_rate, 48_000.0);
        assert_eq!(transport.time_sig_numerator, 4.0);
        assert_eq!(transport.time_sig_denominator, 4);
        assert!(transport.playing);
        assert!(!transport.recording);
        assert!(!transport.cycling);
    }

    #[test]
    fn transport_changes_are_reported_once_without_flagging_normal_advance() {
        let context = AtomicAuTransportContext::new(AuTransportContext::default());
        assert!(!context.snapshot_for_transport_callback().unwrap().1);
        let mut state = AuTransportContext {
            current_sample: 512.0,
            ..Default::default()
        };
        context.store_with_discontinuity(state, false);
        assert!(!context.snapshot_for_transport_callback().unwrap().1);
        state.playing = false;
        context.store(state);
        assert!(context.snapshot_for_transport_callback().unwrap().1);
        assert!(!context.snapshot_for_transport_callback().unwrap().1);
        context.store(state);
        assert!(!context.snapshot_for_transport_callback().unwrap().1);
        state.current_sample = 48000.0;
        context.store_with_discontinuity(state, true);
        assert!(context.snapshot_for_transport_callback().unwrap().1);
        state.recording = true;
        context.store(state);
        assert!(context.snapshot_for_transport_callback().unwrap().1);
        state.cycling = true;
        state.cycle_end_beat = 8.0;
        context.store(state);
        assert!(context.snapshot_for_transport_callback().unwrap().1);
        // A writer overlap must not consume the pending change generation.
        state.playing = true;
        context.store(state);
        context.sequence.fetch_add(1, Ordering::SeqCst);
        assert!(context.snapshot_for_transport_callback().is_none());
        context.sequence.fetch_add(1, Ordering::SeqCst);
        assert!(context.snapshot_for_transport_callback().unwrap().1);
    }

    #[test]
    fn skipped_blocks_do_not_report_relocation_but_engine_epoch_does() {
        let context = AtomicAuTransportContext::new(Default::default());
        let mut state = AuTransportContext {
            current_sample: 1536.0,
            ..Default::default()
        };
        context.store(state);
        assert!(!context.snapshot_for_transport_callback().unwrap().1);
        state.current_sample = 512.0;
        state.timeline_epoch = 1;
        context.store(state);
        assert!(context.snapshot_for_transport_callback().unwrap().1);
        assert!(!context.snapshot_for_transport_callback().unwrap().1);
        state.current_sample = 4096.0;
        context.store(state);
        assert!(!context.snapshot_for_transport_callback().unwrap().1);
    }

    #[test]
    fn atomic_transport_snapshot_is_coherent_during_updates() {
        let first = AuTransportContext {
            sample_rate: 48_000.0,
            tempo: 120.0,
            current_sample: 12_000.0,
            current_beat: 1.0,
            bar_start_beat: 0.0,
            cycle_start_beat: 2.0,
            cycle_end_beat: 6.0,
            timeline_epoch: 1,
            time_sig_numerator: 4.0,
            time_sig_denominator: 4,
            playing: true,
            recording: false,
            cycling: true,
        };
        let second = AuTransportContext {
            sample_rate: 96_000.0,
            tempo: 90.0,
            current_sample: 24_000.0,
            current_beat: 3.0,
            bar_start_beat: 2.0,
            cycle_start_beat: 4.0,
            cycle_end_beat: 8.0,
            timeline_epoch: 2,
            time_sig_numerator: 3.0,
            time_sig_denominator: 8,
            playing: false,
            recording: true,
            cycling: false,
        };
        let atomic = std::sync::Arc::new(AtomicAuTransportContext::new(first));
        let writer = Arc::clone(&atomic);
        let thread = std::thread::spawn(move || {
            for index in 0..50_000 {
                writer.store(if index & 1 == 0 { second } else { first });
            }
        });
        for _ in 0..50_000 {
            let snapshot = atomic.snapshot();
            assert!(
                snapshot == first
                    || snapshot == second
                    || snapshot == AuTransportContext::default()
            );
        }
        thread.join().unwrap();
    }

    #[test]
    fn component_types_map_to_chain_capabilities() {
        for (code, expected, midi, instrument) in [
            (*b"aufx", AuCapability::Effect, false, false),
            (*b"aumf", AuCapability::Effect, true, false),
            (*b"aumu", AuCapability::Instrument, true, true),
            (*b"augn", AuCapability::Instrument, false, true),
            (*b"aumi", AuCapability::MidiEffect, true, false),
        ] {
            let descriptor = AuDescriptor {
                component_type: u32::from_be_bytes(code),
                component_subtype: 0,
                component_manufacturer: 0,
                name: String::new(),
            };
            assert_eq!(descriptor.capability(), Some(expected));
            assert_eq!(descriptor.accepts_midi(), midi);
            assert_eq!(descriptor.is_instrument(), instrument);
        }
        // Output and mixer units are reachable through the same registry but are
        // not chain processors, so discovery must not offer them.
        assert_eq!(
            AuCapability::from_component_type(u32::from_be_bytes(*b"auou")),
            None
        );
    }

    #[test]
    fn scan_components_covers_every_hosted_type_and_degrades_cleanly() {
        let descriptors = scan_components().unwrap();
        for descriptor in &descriptors {
            assert!(
                descriptor.capability().is_some(),
                "{} is not a hosted component type",
                descriptor.stable_id()
            );
        }
        let effects = scan_effects().unwrap();
        assert!(
            effects.len() <= descriptors.len(),
            "the effect-only scan cannot exceed the full scan"
        );
        for effect in &effects {
            assert_eq!(effect.component_type, AU_TYPE_EFFECT);
        }
    }

    /// Components this crate may load inside the test process.
    ///
    /// Hosting third-party AUs in-process is exactly what the sandbox child
    /// exists to avoid: loading every installed instrument here crashed the test
    /// binary with SIGSEGV inside a third-party sampler. System components are
    /// present on every macOS machine, so the coverage stays real without
    /// putting foreign code in the test process.
    fn is_system_component(descriptor: &AuDescriptor) -> bool {
        descriptor.component_manufacturer == u32::from_be_bytes(*b"appl")
    }

    #[test]
    fn instrument_instantiates_and_renders_midi_notes_when_present() {
        let Some((mut processor, descriptor)) = scan_components()
            .unwrap()
            .into_iter()
            .filter(|descriptor| {
                descriptor.is_instrument()
                    && descriptor.accepts_midi()
                    && is_system_component(descriptor)
            })
            .find_map(|descriptor| {
                AuProcessor::instantiate(&descriptor, 48_000.0, 128)
                    .ok()
                    .map(|processor| (processor, descriptor))
            })
        else {
            eprintln!("skipping AU instrument coverage: no instrument component instantiated");
            return;
        };
        let input = vec![0.0_f32; 256];
        let mut output = vec![0.0_f32; 256];
        if descriptor.accepts_midi() {
            processor.send_midi_event(0x90, 69, 100, 0).unwrap();
        }
        let mut audible = false;
        for _ in 0..8 {
            processor.process_interleaved(&input, &mut output).unwrap();
            audible |= output.iter().any(|sample| *sample != 0.0);
        }
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert!(
            audible,
            "{} produced silence for a held note",
            descriptor.stable_id()
        );
    }

    #[test]
    fn parameters_and_state_roundtrip_on_a_real_component() {
        let Some((mut processor, descriptor)) = scan_components()
            .unwrap()
            .into_iter()
            .filter(is_system_component)
            .find_map(|descriptor| {
                let processor = AuProcessor::instantiate(&descriptor, 48_000.0, 128).ok()?;
                (!processor.parameters().is_empty()).then_some((processor, descriptor))
            })
        else {
            eprintln!("skipping AU parameter coverage: no component with parameters instantiated");
            return;
        };
        let parameter = processor.parameters()[0].clone();
        assert!(parameter.max >= parameter.min);
        assert!(!parameter.name.is_empty());

        let target = if parameter.default > parameter.min {
            parameter.min
        } else {
            parameter.max
        };
        processor.set_parameter(parameter.id, target, 0).unwrap();
        assert!((processor.parameter(parameter.id).unwrap() - target).abs() <= 1.0e-3);

        let state = processor.state().unwrap();
        assert!(
            !state.is_empty(),
            "{} reported no ClassInfo state",
            descriptor.stable_id()
        );
        processor
            .set_parameter(parameter.id, parameter.default, 0)
            .unwrap();
        processor.set_state(&state).unwrap();
        assert!((processor.parameter(parameter.id).unwrap() - target).abs() <= 1.0e-3);
        assert!(matches!(
            processor.set_state(b"not a property list"),
            Err(AuError::InvalidBuffer)
        ));
    }

    #[test]
    fn scan_effects_degrades_to_empty_when_no_components_exist() {
        let descriptors = scan_effects().unwrap();
        for descriptor in descriptors {
            assert_eq!(descriptor.component_type, u32::from_be_bytes(*b"aufx"));
            assert!(!descriptor.stable_id().is_empty());
        }
    }

    #[test]
    fn instantiate_and_render_first_available_effect_when_present() {
        let descriptors = scan_effects().unwrap();
        let Some((mut processor, _descriptor)) = descriptors
            .iter()
            .filter(|descriptor| is_system_component(descriptor))
            .find_map(|descriptor| {
                AuProcessor::instantiate(descriptor, 48_000.0, 128)
                    .ok()
                    .map(|processor| (processor, descriptor))
            })
        else {
            return;
        };
        let input: Vec<f32> = (0..128)
            .flat_map(|frame| {
                let sample = ((frame as f32) * 0.03).sin() * 0.1;
                [sample, sample]
            })
            .collect();
        let mut output = vec![0.0_f32; input.len()];
        processor.process_interleaved(&input, &mut output).unwrap();
        assert_eq!(output.len(), input.len());
        assert!(output.iter().all(|sample| sample.is_finite()));
    }
}

#[cfg(test)]
mod automation_abi_boundary_tests {
    use super::*;
    #[test]
    fn prepared_display_values_must_fit_audio_unit_parameter_scalar() {
        let segment = AuAutomationSegment {
            parameter_id: 0,
            start: 0,
            end: 2,
            from: f64::MAX,
            to: f64::MAX,
            min_value: -f64::MAX,
            max_value: f64::MAX,
            curve: AuAutomationCurve::Linear,
        };
        assert!(
            prepare_au_automation_bounded(&[segment], &[], 2, &[], DEFAULT_AU_AUTOMATION_CAPACITY)
                .is_err()
        );
    }
}

#[cfg(test)]
mod automation_alignment_regressions {
    use super::*;
    #[test]
    fn wire_subspans_require_eight_byte_alignment() {
        let mut limits = DEFAULT_AU_AUTOMATION_CAPACITY;
        limits.alignment = 1;
        assert!(prepare_au_automation_bounded(&[], &[], 1, &[], limits).is_err());
    }
}

// Shared by planning and its arithmetic boundary tests; no allocation.
fn checked_automation_footprint(
    records: usize,
    extra: usize,
    subspans: usize,
    alignment: usize,
) -> Option<(usize, usize, usize)> {
    if alignment < 8 || !alignment.is_power_of_two() {
        return None;
    }
    let record_bytes = records.checked_mul(40)?;
    let subspan_bytes = subspans.checked_mul(64)?;
    let subspan_start = record_bytes.checked_add(extra)?.checked_add(7)? & !7;
    let total = subspan_start
        .checked_add(subspan_bytes)?
        .checked_add(alignment - 1)?
        & !(alignment - 1);
    Some((record_bytes, subspan_bytes, total))
}

#[cfg(test)]
mod automation_arithmetic_regressions {
    use super::*;
    #[test]
    fn checked_wire_footprint_rejects_every_overflow_stage() {
        assert!(checked_automation_footprint(usize::MAX, 0, 1, 64).is_none());
        assert!(checked_automation_footprint(1, usize::MAX, 1, 64).is_none());
        assert!(checked_automation_footprint(1, 0, usize::MAX, 64).is_none());
        assert!(checked_automation_footprint(0, usize::MAX - 7, 1, 64).is_none());
        assert_eq!(
            checked_automation_footprint(6, 5, 3, 64),
            Some((240, 192, 448))
        );
        assert_eq!(
            checked_automation_footprint(1, 1, 1, 8),
            Some((40, 64, 112))
        );
    }
}
