//! Child-process-only Steinberg VST3 SDK adapter boundary.
//!
//! This crate owns the VST3 C++ ABI/unsafe boundary. It is intended to be used
//! by `float-plugin-host`; the main audio engine must not link or load VST3
//! bundles directly.

#![deny(missing_docs)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use thiserror::Error;

/// Callback used by the child-owned editor to report bounded GUI events.
pub type EditorEventCallback = extern "C" fn(*mut std::ffi::c_void, u32, u32, f64, u64);

/// Forwards native GUI resize to the SDK adapter, or rejects it without the SDK.
///
/// # Safety
/// `view` must be null or a retained IPlugView on its owning GUI thread.
pub unsafe fn native_view_on_size(view: *mut std::ffi::c_void, width: i32, height: i32) -> i32 {
    // SAFETY: caller retains the view and invokes on its GUI thread.
    unsafe { ffi::float_vst3_view_on_size(view, width, height) }
}

/// Forwards a native GUI size constraint through the optional SDK boundary.
///
/// # Safety
/// `view` must be null or a retained IPlugView on its GUI thread. Non-null
/// dimension pointers must refer to exclusive writable i32 values for the call.
pub unsafe fn native_view_constrain_size(
    view: *mut std::ffi::c_void,
    width: *mut i32,
    height: *mut i32,
) -> i32 {
    // SAFETY: the caller supplies valid retained view and dimension pointers.
    unsafe { ffi::float_vst3_view_check_size_constraint(view, width, height) }
}

/// Forwards native DPI negotiation through the optional SDK boundary.
/// Returns 1 for acknowledgement, 2 for an absent optional interface, 0 for failure.
///
/// # Safety
/// `view` must be null or a retained IPlugView on its owning GUI thread.
pub unsafe fn native_view_set_content_scale(view: *mut std::ffi::c_void, factor: f32) -> i32 {
    // SAFETY: the caller retains the view and invokes on its GUI thread.
    unsafe { ffi::float_vst3_view_set_content_scale_factor(view, factor) }
}

/// Maximum number of audio buses accepted by the adapter.
pub const MAX_AUDIO_BUSES: usize = 16;

/// Automation segment interpolation supported by the VST3 adapter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AutomationCurve {
    /// Linear interpolation in normalized parameter space.
    Linear,
    /// Power curve with a finite positive exponent.
    Power(f64),
    /// Hold the old value through `start - 1`, then change at `start`.
    Step,
}

/// One block-local automation segment over the half-open range `[start, end)`.
/// A one-sample Linear or Power segment emits `to` at `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomationSegment {
    /// Parameter identifier.
    pub parameter_id: u32,
    /// Start sample offset.
    pub start: u32,
    /// End sample offset, exclusive.
    pub end: u32,
    /// Start normalized value.
    pub from: f64,
    /// End normalized value.
    pub to: f64,
    /// Interpolation curve.
    pub curve: AutomationCurve,
}

/// Immutable, bounded parameter points prepared outside the audio thread.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedAutomationEvents {
    points: Vec<(u32, i32, f64)>,
    extra: Vec<u8>,
    capacity: AutomationCapacity,
    frame_count: u32,
    subspan_boundaries: Vec<u32>,
}

impl PreparedAutomationEvents {
    /// Returns the immutable points prepared for the original quantum.
    pub fn points(&self) -> &[(u32, i32, f64)] {
        &self.points
    }

    /// Returns the validated frame count of the original quantum.
    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    /// Returns the immutable internal boundaries used to validate prepared subspans.
    pub fn subspan_boundaries(&self) -> &[u32] {
        &self.subspan_boundaries
    }

    /// Returns the checked capacity measured from the exact points applied by this object.
    pub fn capacity(&self) -> AutomationCapacity {
        self.capacity
    }

    /// Returns the immutable auxiliary bytes retained with this prepared payload.
    pub fn extra_bytes(&self) -> &[u8] {
        &self.extra
    }
}

/// Independent limits used while preparing a VST3 automation payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationCapacityLimits {
    /// Maximum number of generated parameter records.
    pub max_records: usize,
    /// Maximum bytes occupied by parameter records.
    pub max_record_bytes: usize,
    /// Maximum caller supplied auxiliary bytes.
    pub max_extra_bytes: usize,
    /// Maximum number of generated subspans.
    pub max_subspans: usize,
    /// Maximum bytes occupied by subspan descriptors.
    pub max_subspan_bytes: usize,
    /// Maximum final byte count after alignment.
    pub max_total_bytes: usize,
    /// Alignment applied to the complete payload.
    pub alignment: usize,
}

/// Exact capacity of an immutable prepared automation payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationCapacity {
    /// Generated parameter records.
    pub record_count: usize,
    /// Bytes occupied by generated records.
    pub record_bytes: usize,
    /// Caller supplied auxiliary bytes.
    pub extra_bytes: usize,
    /// Generated block subspans.
    pub subspan_count: usize,
    /// Bytes occupied by subspan descriptors.
    pub subspan_bytes: usize,
    /// Aligned payload byte count.
    pub total_bytes: usize,
}

/// Default bounded VST3 automation capacity.
pub const DEFAULT_AUTOMATION_CAPACITY: AutomationCapacityLimits = AutomationCapacityLimits {
    max_records: MAX_AUTOMATION_POINTS,
    max_record_bytes: MAX_AUTOMATION_POINTS * 40,
    max_extra_bytes: 64 * 1024,
    max_subspans: 4097,
    max_subspan_bytes: 4097 * 64,
    max_total_bytes: 256 * 1024,
    alignment: 64,
};

/// Maximum expanded automation points accepted by this adapter.
pub const MAX_AUTOMATION_POINTS: usize = 4096;

// Keep these limits aligned with ParameterChanges and ParamValueQueue in bridge.cpp.
const MAX_NATIVE_PARAMETER_QUEUES: usize = 256;
const MAX_NATIVE_POINTS_PER_PARAMETER: usize = 256;

/// Expands automation segments before processing; rejects over-budget input.
pub fn prepare_automation(
    segments: &[AutomationSegment],
) -> Result<PreparedAutomationEvents, Vst3Error> {
    let frames = segments.iter().map(|s| s.end).max().unwrap_or(0);
    prepare_automation_bounded(segments, &[], frames, &[], DEFAULT_AUTOMATION_CAPACITY)
}

/// Expands segments and validated block subspan boundaries, then measures the retained payload.
/// `frame_count` defines the block span, including when `segments` is empty. Boundaries must
/// be strictly increasing offsets inside `(0, frame_count)`; parameter records use 40 bytes.
pub fn prepare_automation_bounded(
    segments: &[AutomationSegment],
    subspan_boundaries: &[u32],
    frame_count: u32,
    extra: &[u8],
    limits: AutomationCapacityLimits,
) -> Result<PreparedAutomationEvents, Vst3Error> {
    if limits.alignment < 8 || !limits.alignment.is_power_of_two() {
        return Err(Vst3Error::InvalidBuffer {
            reason: "invalid automation alignment",
        });
    }
    let subspan_count =
        subspan_boundaries
            .len()
            .checked_add(1)
            .ok_or(Vst3Error::InvalidBuffer {
                reason: "automation capacity overflow",
            })?;
    let subspan_bytes = subspan_count
        .checked_mul(64)
        .ok_or(Vst3Error::InvalidBuffer {
            reason: "automation capacity overflow",
        })?;
    if frame_count > i32::MAX as u32
        || subspan_count > limits.max_subspans
        || subspan_bytes > limits.max_subspan_bytes
        || extra.len() > limits.max_extra_bytes
        || subspan_boundaries
            .iter()
            .any(|&b| b == 0 || b >= frame_count)
        || subspan_boundaries.windows(2).any(|w| w[0] >= w[1])
    {
        return Err(Vst3Error::InvalidBuffer {
            reason: "automation capacity budget exceeded",
        });
    }
    let mut points = Vec::new();
    for s in segments {
        let lane_start = points.len();
        if s.start >= s.end
            || s.start > i32::MAX as u32
            || s.end.saturating_sub(1) > i32::MAX as u32
            || s.end > frame_count
            || !s.from.is_finite()
            || !s.to.is_finite()
            || s.from < 0.0
            || s.from > 1.0
            || s.to < 0.0
            || s.to > 1.0
            || matches!(s.curve, AutomationCurve::Power(p) if !p.is_finite() || p <= 0.0)
        {
            return Err(Vst3Error::InvalidBuffer {
                reason: "malformed automation segment",
            });
        }
        let n = usize::try_from(s.end - s.start).map_err(|_| Vst3Error::InvalidBuffer {
            reason: "automation capacity overflow",
        })?;
        let add = if matches!(s.curve, AutomationCurve::Linear) {
            if n == 1 { 1 } else { 2 }
        } else if matches!(s.curve, AutomationCurve::Step) {
            if s.start > 0 { 2 } else { 1 }
        } else {
            n
        };
        let boundary_points = subspan_boundaries
            .iter()
            .filter(|&&b| {
                b > s.start
                    && b < s.end
                    && (matches!(s.curve, AutomationCurve::Step)
                        || matches!(s.curve, AutomationCurve::Linear))
            })
            .try_fold(0_usize, |count, &boundary| {
                let add = if matches!(s.curve, AutomationCurve::Linear) {
                    if boundary == s.end - 1 { 1 } else { 2 }
                } else {
                    1
                };
                count.checked_add(add)
            })
            .ok_or(Vst3Error::InvalidBuffer {
                reason: "automation capacity overflow",
            })?;
        let add = add
            .checked_add(boundary_points)
            .ok_or(Vst3Error::InvalidBuffer {
                reason: "automation capacity overflow",
            })?;
        let next = points
            .len()
            .checked_add(add)
            .ok_or(Vst3Error::InvalidBuffer {
                reason: "automation capacity overflow",
            })?;
        if next > limits.max_records || next > MAX_AUTOMATION_POINTS {
            return Err(Vst3Error::InvalidBuffer {
                reason: "automation point budget exceeded",
            });
        }
        let preflight_record_bytes = next.checked_mul(40).ok_or(Vst3Error::InvalidBuffer {
            reason: "automation capacity overflow",
        })?;
        let preflight_total =
            checked_automation_footprint(next, extra.len(), subspan_count, limits.alignment)
                .map(|(_, _, total)| total)
                .ok_or(Vst3Error::InvalidBuffer {
                    reason: "automation capacity overflow",
                })?;
        if preflight_record_bytes > limits.max_record_bytes
            || preflight_total > limits.max_total_bytes
        {
            return Err(Vst3Error::InvalidBuffer {
                reason: "automation capacity budget exceeded",
            });
        }
        match s.curve {
            AutomationCurve::Linear if n == 1 => {
                points.push((s.parameter_id, s.start as i32, s.to));
            }
            AutomationCurve::Linear => {
                points.push((
                    s.parameter_id,
                    i32::try_from(s.start).map_err(|_| Vst3Error::InvalidBuffer {
                        reason: "sample offset overflow",
                    })?,
                    s.from,
                ));
                points.push((
                    s.parameter_id,
                    i32::try_from(s.end - 1).map_err(|_| Vst3Error::InvalidBuffer {
                        reason: "sample offset overflow",
                    })?,
                    s.to,
                ));
            }
            AutomationCurve::Step => {
                if s.start > 0 {
                    points.push((
                        s.parameter_id,
                        i32::try_from(s.start - 1).map_err(|_| Vst3Error::InvalidBuffer {
                            reason: "sample offset overflow",
                        })?,
                        s.from,
                    ));
                }
                points.push((
                    s.parameter_id,
                    i32::try_from(s.start).map_err(|_| Vst3Error::InvalidBuffer {
                        reason: "sample offset overflow",
                    })?,
                    s.to,
                ));
            }
            AutomationCurve::Power(p) => {
                for i in 0..n {
                    let t = if n == 1 {
                        1.0
                    } else {
                        i as f64 / (n - 1) as f64
                    };
                    points.push((
                        s.parameter_id,
                        i32::try_from(
                            s.start
                                .checked_add(u32::try_from(i).map_err(|_| {
                                    Vst3Error::InvalidBuffer {
                                        reason: "sample offset overflow",
                                    }
                                })?)
                                .ok_or(Vst3Error::InvalidBuffer {
                                    reason: "sample offset overflow",
                                })?,
                        )
                        .map_err(|_| Vst3Error::InvalidBuffer {
                            reason: "sample offset overflow",
                        })?,
                        s.from + (s.to - s.from) * t.powf(p),
                    ));
                }
            }
        }
        for &boundary in subspan_boundaries.iter().filter(|&&b| {
            b > s.start
                && b < s.end
                && (matches!(s.curve, AutomationCurve::Step)
                    || matches!(s.curve, AutomationCurve::Linear))
        }) {
            if matches!(s.curve, AutomationCurve::Linear) {
                let before = boundary - 1;
                let value_at = |sample: u32| {
                    let t = f64::from(sample - s.start) / f64::from(s.end - s.start - 1);
                    s.from + (s.to - s.from) * t
                };
                points.push((
                    s.parameter_id,
                    i32::try_from(before).map_err(|_| Vst3Error::InvalidBuffer {
                        reason: "sample offset overflow",
                    })?,
                    value_at(before),
                ));
                if boundary == s.end - 1 {
                    continue;
                }
                points.push((
                    s.parameter_id,
                    i32::try_from(boundary).map_err(|_| Vst3Error::InvalidBuffer {
                        reason: "sample offset overflow",
                    })?,
                    value_at(boundary),
                ));
                continue;
            }
            if matches!(s.curve, AutomationCurve::Linear | AutomationCurve::Power(_))
                && boundary == s.end - 1
            {
                continue;
            }
            let t = f64::from(boundary - s.start) / f64::from(s.end - s.start - 1);
            let value = match s.curve {
                AutomationCurve::Step => s.to,
                AutomationCurve::Linear => s.from + (s.to - s.from) * t,
                AutomationCurve::Power(p) => s.from + (s.to - s.from) * t.powf(p),
            };
            points.push((
                s.parameter_id,
                i32::try_from(boundary).map_err(|_| Vst3Error::InvalidBuffer {
                    reason: "sample offset overflow",
                })?,
                value,
            ));
        }
        points[lane_start..].sort_by_key(|point| point.1);
    }
    // Keep source lane and within-lane point order unchanged for deterministic application.
    let record_count = points.len();
    validate_native_automation_capacity(&points)?;
    if record_count > limits.max_records {
        return Err(Vst3Error::InvalidBuffer {
            reason: "automation record budget exceeded",
        });
    }
    let record_bytes = record_count
        .checked_mul(40)
        .ok_or(Vst3Error::InvalidBuffer {
            reason: "automation capacity overflow",
        })?;
    if record_bytes > limits.max_record_bytes {
        return Err(Vst3Error::InvalidBuffer {
            reason: "automation record byte budget exceeded",
        });
    }
    let (_, _, total_bytes) =
        checked_automation_footprint(record_count, extra.len(), subspan_count, limits.alignment)
            .ok_or(Vst3Error::InvalidBuffer {
                reason: "automation capacity overflow",
            })?;
    if total_bytes > limits.max_total_bytes {
        return Err(Vst3Error::InvalidBuffer {
            reason: "automation total byte budget exceeded",
        });
    }
    Ok(PreparedAutomationEvents {
        points,
        extra: extra.to_vec(),
        frame_count,
        subspan_boundaries: subspan_boundaries.to_vec(),
        capacity: AutomationCapacity {
            record_count,
            record_bytes,
            extra_bytes: extra.len(),
            subspan_count,
            subspan_bytes,
            total_bytes,
        },
    })
}

fn validate_native_automation_capacity(points: &[(u32, i32, f64)]) -> Result<(), Vst3Error> {
    let mut distinct_parameters = 0_usize;
    for (index, (parameter_id, _, _)) in points.iter().enumerate() {
        if points[..index]
            .iter()
            .any(|(earlier_id, _, _)| earlier_id == parameter_id)
        {
            continue;
        }
        distinct_parameters =
            distinct_parameters
                .checked_add(1)
                .ok_or(Vst3Error::InvalidBuffer {
                    reason: "native automation parameter queue capacity overflow",
                })?;
        if distinct_parameters > MAX_NATIVE_PARAMETER_QUEUES {
            return Err(Vst3Error::InvalidBuffer {
                reason: "native automation parameter queue capacity exceeded",
            });
        }
        let point_count = points
            .iter()
            .filter(|(candidate_id, _, _)| candidate_id == parameter_id)
            .count();
        if point_count > MAX_NATIVE_POINTS_PER_PARAMETER {
            return Err(Vst3Error::InvalidBuffer {
                reason: "native automation point capacity exceeded",
            });
        }
    }
    Ok(())
}

fn validate_native_automation_subspan_capacity(
    points: &[(u32, i32, f64)],
    start: i32,
    end: i32,
) -> Result<(), Vst3Error> {
    let selected = |point: &(u32, i32, f64)| (start..end).contains(&point.1);
    let mut queues = 0;
    for (index, point) in points
        .iter()
        .enumerate()
        .filter(|(_, point)| selected(point))
    {
        if points[..index]
            .iter()
            .any(|earlier| selected(earlier) && earlier.0 == point.0)
        {
            continue;
        }
        queues += 1;
        if queues > MAX_NATIVE_PARAMETER_QUEUES {
            return Err(Vst3Error::InvalidBuffer {
                reason: "native automation parameter queue capacity exceeded",
            });
        }
        if points
            .iter()
            .filter(|candidate| selected(candidate) && candidate.0 == point.0)
            .count()
            > MAX_NATIVE_POINTS_PER_PARAMETER
        {
            return Err(Vst3Error::InvalidBuffer {
                reason: "native automation point capacity exceeded",
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod automation_prepare_tests {
    use super::*;

    fn fixture() -> Vec<AutomationSegment> {
        vec![
            AutomationSegment {
                parameter_id: 2,
                start: 0,
                end: 3,
                from: 0.0,
                to: 1.0,
                curve: AutomationCurve::Power(2.0),
            },
            AutomationSegment {
                parameter_id: 1,
                start: 3,
                end: 5,
                from: 0.25,
                to: 0.75,
                curve: AutomationCurve::Step,
            },
        ]
    }

    #[test]
    fn capacity_counts_generated_lane_points_step_predecessor_and_loop_boundaries() {
        let prepared = prepare_automation_bounded(
            &fixture(),
            &[2, 4],
            5,
            &[0; 5],
            DEFAULT_AUTOMATION_CAPACITY,
        )
        .unwrap();
        assert_eq!(
            prepared.points,
            vec![
                (2, 0, 0.0),
                (2, 1, 0.25),
                (2, 2, 1.0),
                (1, 2, 0.25),
                (1, 3, 0.75),
                (1, 4, 0.75)
            ]
        );
        assert_eq!(
            prepared.capacity(),
            AutomationCapacity {
                record_count: 6,
                record_bytes: 240,
                extra_bytes: 5,
                subspan_count: 3,
                subspan_bytes: 192,
                total_bytes: 448
            }
        );
    }

    #[test]
    fn each_capacity_resource_rejects_one_over_and_arithmetic_overflow() {
        let make = |limits: AutomationCapacityLimits, extra| {
            prepare_automation_bounded(&fixture(), &[2, 4], 5, &vec![0; extra], limits)
        };
        let mut l = DEFAULT_AUTOMATION_CAPACITY;
        l.max_records = 5;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AUTOMATION_CAPACITY;
        l.max_record_bytes = 239;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AUTOMATION_CAPACITY;
        l.max_extra_bytes = 4;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AUTOMATION_CAPACITY;
        l.max_subspans = 2;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AUTOMATION_CAPACITY;
        l.max_subspan_bytes = 191;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AUTOMATION_CAPACITY;
        l.max_total_bytes = 447;
        assert!(make(l, 5).is_err());
        let mut l = DEFAULT_AUTOMATION_CAPACITY;
        l.alignment = 3;
        assert!(make(l, 5).is_err());
    }

    #[test]
    fn exact_independent_limits_accept_and_boundaries_must_be_strictly_sorted() {
        let mut limits = DEFAULT_AUTOMATION_CAPACITY;
        limits.max_records = 6;
        limits.max_record_bytes = 240;
        limits.max_extra_bytes = 5;
        limits.max_subspans = 3;
        limits.max_subspan_bytes = 192;
        limits.max_total_bytes = 448;
        let ok = prepare_automation_bounded(&fixture(), &[2, 4], 5, &[0; 5], limits).unwrap();
        assert_eq!(ok.capacity().total_bytes, 448);
        assert!(prepare_automation_bounded(&fixture(), &[4, 2], 5, &[], limits).is_err());
        assert!(prepare_automation_bounded(&fixture(), &[2, 2], 5, &[], limits).is_err());
        assert!(prepare_automation_bounded(&fixture(), &[5], 5, &[], limits).is_err());
    }

    #[test]
    fn normalized_values_must_be_finite_and_within_zero_to_one() {
        let mut segment = fixture()[0];
        segment.from = -0.01;
        assert!(prepare_automation(&[segment]).is_err());
        segment.from = f64::NAN;
        assert!(prepare_automation(&[segment]).is_err());
    }
    #[test]
    fn step_keeps_predecessor_and_exact_transition() {
        let e = prepare_automation(&[AutomationSegment {
            parameter_id: 8,
            start: 4,
            end: 5,
            from: 0.2,
            to: 0.8,
            curve: AutomationCurve::Step,
        }])
        .unwrap();
        assert_eq!(e.points, vec![(8, 3, 0.2), (8, 4, 0.8)]);
    }

    #[test]
    fn linear_and_power_cover_the_inclusive_integer_samples() {
        let linear = AutomationSegment {
            parameter_id: 1,
            start: 2,
            end: 5,
            from: 0.0,
            to: 1.0,
            curve: AutomationCurve::Linear,
        };
        let power = AutomationSegment {
            curve: AutomationCurve::Power(2.0),
            ..linear
        };
        let l = prepare_automation(&[linear]).unwrap();
        let p = prepare_automation(&[power]).unwrap();
        assert_eq!(l.points, vec![(1, 2, 0.0), (1, 4, 1.0)]);
        assert_eq!(p.points, vec![(1, 2, 0.0), (1, 3, 0.25), (1, 4, 1.0)]);
    }

    #[test]
    fn linear_points_preserve_original_quantum_values_at_subspan_edges() {
        let segment = AutomationSegment {
            parameter_id: 7,
            start: 0,
            end: 64,
            from: 0.0,
            to: 1.0,
            curve: AutomationCurve::Linear,
        };
        let prepared =
            prepare_automation_bounded(&[segment], &[24], 64, &[], DEFAULT_AUTOMATION_CAPACITY)
                .unwrap();
        let samples = prepared
            .points
            .iter()
            .map(|&(_, offset, value)| (offset, value))
            .collect::<Vec<_>>();
        assert_eq!(
            samples,
            vec![(0, 0.0), (23, 23.0 / 63.0), (24, 24.0 / 63.0), (63, 1.0)]
        );
    }

    #[test]
    fn linear_final_sample_split_preserves_predecessor_and_endpoint_when_rebased() {
        let segment = AutomationSegment {
            parameter_id: 7,
            start: 0,
            end: 64,
            from: 0.0,
            to: 1.0,
            curve: AutomationCurve::Linear,
        };
        // Derive expected values from the original source ramp, independently of the plan.
        let source_value = |sample: u32| f64::from(sample) / 63.0;
        for boundary in [1, 63] {
            let expected_record_count = if boundary == 1 { 4 } else { 3 };
            let mut exact_limits = DEFAULT_AUTOMATION_CAPACITY;
            exact_limits.max_records = expected_record_count;
            let prepared =
                prepare_automation_bounded(&[segment], &[boundary], 64, &[], exact_limits).unwrap();
            assert_eq!(prepared.points().len(), expected_record_count);
            assert_eq!(prepared.capacity().record_count, expected_record_count);
            let mut one_under = exact_limits;
            one_under.max_records -= 1;
            assert!(
                prepare_automation_bounded(&[segment], &[boundary], 64, &[], one_under).is_err()
            );
            let left = prepared
                .points()
                .iter()
                .filter(|&&(_, offset, _)| (0..boundary as i32).contains(&offset))
                .map(|&(_, offset, value)| (offset, value))
                .collect::<Vec<_>>();
            assert!(left.iter().any(|&(offset, value)| {
                offset == boundary as i32 - 1 && value == source_value(boundary - 1)
            }));
            let right = prepared
                .points()
                .iter()
                .filter(|&&(_, offset, _)| (boundary as i32..64).contains(&offset))
                .map(|&(_, offset, value)| (offset - boundary as i32, value))
                .collect::<Vec<_>>();
            assert!(right.contains(&(0, source_value(boundary))));
            if boundary == 63 {
                assert_eq!(right, vec![(0, source_value(63))]);
            }
        }
    }

    #[test]
    fn original_quantum_curves_keep_split_24_points() {
        let segment = |parameter_id, start, end, from, to, curve| AutomationSegment {
            parameter_id,
            start,
            end,
            from,
            to,
            curve,
        };
        for (id, curve) in [
            (1, AutomationCurve::Linear),
            (2, AutomationCurve::Power(2.0)),
            (3, AutomationCurve::Step),
        ] {
            let prepared = prepare_automation_bounded(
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
                DEFAULT_AUTOMATION_CAPACITY,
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
                AutomationCurve::Linear => {
                    assert_eq!(
                        points,
                        vec![(0, 0.0), (23, 23.0 / 63.0), (24, 24.0 / 63.0), (63, 1.0)]
                    );
                }
                AutomationCurve::Power(exponent) => {
                    assert_eq!(points.len(), 64);
                    for offset in 0..64 {
                        let t = f64::from(offset) / 63.0;
                        assert!(points.contains(&(offset, t.powf(exponent))));
                    }
                }
                AutomationCurve::Step => {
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
    fn prepared_automation_admission_requires_a_fresh_clear_and_is_one_shot() {
        let plan = prepare_automation(&[AutomationSegment {
            parameter_id: 4,
            start: 0,
            end: 256,
            from: 0.0,
            to: 1.0,
            curve: AutomationCurve::Power(2.0),
        }])
        .unwrap();
        assert_eq!(plan.points.len(), 256);
        validate_native_automation_capacity(&plan.points).unwrap();

        let admission = PreparedAutomationAdmission::new();
        assert!(!admission.reserve_prepared());
        admission.mark_cleared();
        assert!(admission.reserve_prepared());
        assert!(admission.reject_if_prepared_owned().is_err());
        assert!(!admission.reserve_prepared());
        admission.mark_cleared();
        admission.invalidate();
        assert!(!admission.reserve_prepared());
        admission.mark_cleared();
        assert!(admission.reserve_prepared());
        assert!(admission.reject_if_prepared_owned().is_err());
        admission.mark_cleared();
        assert!(admission.reserve_prepared());
    }

    #[test]
    fn generated_points_fit_the_native_vst3_queue_before_publication() {
        let exact = (0..MAX_NATIVE_POINTS_PER_PARAMETER)
            .map(|offset| (4, offset as i32, offset as f64))
            .collect::<Vec<_>>();
        assert!(validate_native_automation_capacity(&exact).is_ok());
        let mut one_over = exact.clone();
        one_over.push((4, 256, 256.0));
        assert!(matches!(
            validate_native_automation_capacity(&one_over),
            Err(Vst3Error::InvalidBuffer {
                reason: "native automation point capacity exceeded"
            })
        ));
        let too_many_queues = (0..=MAX_NATIVE_PARAMETER_QUEUES)
            .map(|id| (id as u32, 0, 0.0))
            .collect::<Vec<_>>();
        assert!(matches!(
            validate_native_automation_capacity(&too_many_queues),
            Err(Vst3Error::InvalidBuffer {
                reason: "native automation parameter queue capacity exceeded"
            })
        ));
        let segment = |end| AutomationSegment {
            parameter_id: 4,
            start: 0,
            end,
            from: 0.0,
            to: 1.0,
            curve: AutomationCurve::Power(2.0),
        };
        assert!(prepare_automation_bounded(
            &[segment(256)],
            &[],
            256,
            &[],
            DEFAULT_AUTOMATION_CAPACITY,
        )
        .is_ok());
        assert!(prepare_automation_bounded(
            &[segment(257)],
            &[],
            257,
            &[],
            DEFAULT_AUTOMATION_CAPACITY,
        )
        .is_err());
    }
    #[test]
    fn expansion_limit_and_curve_validation() {
        let s = |end, curve| AutomationSegment {
            parameter_id: 1,
            start: 0,
            end,
            from: 0.0,
            to: 1.0,
            curve,
        };
        assert_eq!(
            prepare_automation(&[s(256, AutomationCurve::Power(1.0))])
                .unwrap()
                .points
                .len(),
            256
        );
        assert!(prepare_automation(&[s(257, AutomationCurve::Power(1.0))]).is_err());
        assert!(prepare_automation(&[s(2, AutomationCurve::Power(f64::NAN))]).is_err());
    }
}

/// Processing mode selected before a VST3 component is activated.
///
/// Offline mode is appropriate for file rendering and tells plug-ins that
/// processing calls may run faster than the project clock. The mode is passed
/// to both `ProcessSetup` and every `ProcessData`; changing between realtime
/// and offline requires a new `setupProcessing` call on the VST3 control thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub enum Vst3ProcessMode {
    /// Device-driven or otherwise realtime-paced processing.
    #[default]
    Realtime = 0,
    /// Non-realtime file rendering.
    Offline = 2,
}

/// Role of an audio bus in a VST3 component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vst3BusRole {
    /// The primary program input or output.
    Main,
    /// An auxiliary input used as a sidechain.
    Sidechain,
    /// An auxiliary output.
    Auxiliary,
}

/// Descriptor for one VST3 audio bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vst3AudioBusDescriptor {
    /// Zero-based VST3 bus index.
    pub index: u32,
    /// Host-visible bus name.
    pub name: String,
    /// Negotiated channel count. Only one and two are supported.
    pub channels: u32,
    /// Bus role derived from `BusInfo::busType` and direction.
    pub role: Vst3BusRole,
    /// Whether this is the primary bus.
    pub is_main: bool,
    /// Whether this is a sidechain input.
    pub is_sidechain: bool,
    /// Whether the component currently has this bus active.
    pub active: bool,
    /// Whether the adapter can negotiate mono.
    pub supports_mono: bool,
    /// Whether the adapter can negotiate stereo.
    pub supports_stereo: bool,
}

/// Complete audio bus descriptor returned by a VST3 processor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vst3BusDescriptor {
    /// Audio input buses, including sidechains.
    pub inputs: Vec<Vst3AudioBusDescriptor>,
    /// Audio output buses, including auxiliary outputs.
    pub outputs: Vec<Vst3AudioBusDescriptor>,
}

/// Borrowed audio input for one VST3 bus. A missing channel means a disconnected
/// input; the bridge supplies silence to the component for that channel.
pub struct Vst3InputBus<'a> {
    /// Number of channels requested for this bus.
    pub channels: u32,
    /// First channel samples, or `None` for a disconnected input.
    pub left: Option<&'a [f32]>,
    /// Second channel samples, or `None` for a mono/disconnected channel.
    pub right: Option<&'a [f32]>,
}

/// Borrowed audio output for one VST3 bus.
pub struct Vst3OutputBus<'a> {
    /// Number of channels requested for this bus.
    pub channels: u32,
    /// First channel destination.
    pub left: &'a mut [f32],
    /// Second channel destination for stereo; must be empty for mono.
    pub right: &'a mut [f32],
}

/// Host playback and transport state passed to a VST3 process context.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vst3TransportContext {
    /// Sample rate in Hz.
    pub sample_rate: f64,
    /// Tempo in BPM.
    pub tempo: f64,
    /// Absolute project time in samples.
    pub project_time_samples: i64,
    /// Musical position in beats (ppq).
    pub project_time_music: f64,
    /// Measure downbeat in beats.
    pub bar_position_music: f64,
    /// Loop cycle start in beats.
    pub cycle_start_music: f64,
    /// Loop cycle end in beats.
    pub cycle_end_music: f64,
    /// Time signature numerator (e.g. 4).
    pub time_sig_numerator: i32,
    /// Time signature denominator (e.g. 4).
    pub time_sig_denominator: i32,
    /// Transport state flags.
    pub flags: u32,
}

impl Vst3TransportContext {
    /// Flag indicating playback is active.
    pub const FLAG_PLAYING: u32 = 1 << 0;
    /// Flag indicating recording is active.
    pub const FLAG_RECORDING: u32 = 1 << 1;
    /// Flag indicating loop cycling is active.
    pub const FLAG_CYCLING: u32 = 1 << 2;
    /// Flag indicating musical timeline, tempo, and meter values are valid.
    pub const FLAG_VALID: u32 = 1 << 3;
}

impl Default for Vst3TransportContext {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            tempo: 120.0,
            project_time_samples: 0,
            project_time_music: 0.0,
            bar_position_music: 0.0,
            cycle_start_music: 0.0,
            cycle_end_music: 0.0,
            time_sig_numerator: 4,
            time_sig_denominator: 4,
            flags: Self::FLAG_VALID,
        }
    }
}

/// Environment variable pointing at a local Steinberg VST3 SDK checkout.
pub const VST3_SDK_DIR_ENV: &str = "STEINBERG_VST3_SDK_DIR";
/// Environment variable pointing at a CMake build directory containing examples.
pub const VST3_SDK_BUILD_DIR_ENV: &str = "STEINBERG_VST3_SDK_BUILD_DIR";
/// Environment variable overriding the built AGain bundle path.
pub const FLOAT_VST3_AGAIN_BUNDLE_ENV: &str = "FLOAT_VST3_AGAIN_BUNDLE";
/// Environment variable overriding the built ADelay bundle path.
pub const FLOAT_VST3_ADELAY_BUNDLE_ENV: &str = "FLOAT_VST3_ADELAY_BUNDLE";
/// Environment variable that turns SDK-gated test skips into failures.
pub const FLOAT_REQUIRE_VST3_SDK_ENV: &str = "FLOAT_REQUIRE_VST3_SDK";

/// Minimal SDK discovery result used by the child process before loading VST3s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vst3Sdk {
    root: PathBuf,
}

impl Vst3Sdk {
    /// Discovers the SDK from [`VST3_SDK_DIR_ENV`].
    pub fn discover() -> Result<Self, Vst3Error> {
        let root = std::env::var_os(VST3_SDK_DIR_ENV).ok_or(Vst3Error::SdkUnavailable {
            reason: "STEINBERG_VST3_SDK_DIR is not set".to_owned(),
        })?;
        Self::from_root(root)
    }

    /// Creates an SDK handle from an explicit checkout root.
    pub fn from_root(root: impl Into<PathBuf>) -> Result<Self, Vst3Error> {
        let root = root.into();
        let public_sdk = root.join("public.sdk");
        let pluginterfaces = root.join("pluginterfaces");
        if !public_sdk.is_dir() || !pluginterfaces.is_dir() {
            return Err(Vst3Error::SdkUnavailable {
                reason: format!(
                    "{} does not look like a Steinberg VST3 SDK checkout",
                    root.display()
                ),
            });
        }
        Ok(Self { root })
    }

    /// Returns the SDK checkout root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the conventional AGain example bundle path under an SDK build dir.
    pub fn again_bundle(build_dir: impl AsRef<Path>) -> PathBuf {
        build_dir.as_ref().join("VST3/AGain.vst3")
    }

    /// Returns the conventional ADelay example bundle path under an SDK build dir.
    pub fn adelay_bundle(build_dir: impl AsRef<Path>) -> PathBuf {
        build_dir.as_ref().join("VST3/ADelay.vst3")
    }
}

/// Returns the configured AGain bundle path if present.
pub fn discover_again_bundle() -> Option<PathBuf> {
    std::env::var_os(FLOAT_VST3_AGAIN_BUNDLE_ENV)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(VST3_SDK_BUILD_DIR_ENV).map(Vst3Sdk::again_bundle))
        .or_else(|| {
            let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;
            let again = manifest.join("../../target/vst3sdk-xcode/VST3/Release/again.vst3");
            again.exists().then_some(again)
        })
}

/// Returns the configured ADelay bundle path if present.
pub fn discover_adelay_bundle() -> Option<PathBuf> {
    std::env::var_os(FLOAT_VST3_ADELAY_BUNDLE_ENV)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(VST3_SDK_BUILD_DIR_ENV).map(Vst3Sdk::adelay_bundle))
        .or_else(|| {
            let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;
            let adelay = manifest.join("../../target/vst3sdk-xcode/VST3/Release/adelay.vst3");
            adelay.exists().then_some(adelay)
        })
}

/// Environment variable overriding the built NoteExpressionSynth bundle path.
pub const FLOAT_VST3_SYNTH_BUNDLE_ENV: &str = "FLOAT_VST3_SYNTH_BUNDLE";

/// Returns the configured NoteExpressionSynth bundle path if present.
///
/// This is the SDK's instrument example and the only SDK-backed way to cover
/// note routing into a VST3 with no audio input bus.
pub fn discover_note_expression_synth_bundle() -> Option<PathBuf> {
    std::env::var_os(FLOAT_VST3_SYNTH_BUNDLE_ENV)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(VST3_SDK_BUILD_DIR_ENV)
                .map(|dir| PathBuf::from(dir).join("VST3/note-expression-synth.vst3"))
        })
        .or_else(|| {
            let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;
            let synth =
                manifest.join("../../target/vst3sdk-xcode/VST3/Release/note-expression-synth.vst3");
            synth.exists().then_some(synth)
        })
}

/// Returns the conventional HostChecker bundle path if an SDK build dir is configured.
pub fn discover_hostchecker_bundle() -> Option<PathBuf> {
    std::env::var_os("FLOAT_VST3_HOSTCHECKER_BUNDLE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(VST3_SDK_BUILD_DIR_ENV)
                .map(|dir| PathBuf::from(dir).join("VST3/Release/host-checker.vst3"))
        })
        .or_else(|| {
            let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;
            let checker =
                manifest.join("../../target/vst3sdk-xcode/VST3/Release/host-checker.vst3");
            checker.exists().then_some(checker)
        })
}

/// Returns a discovered SDK example bundle or skips/fails with an explicit reason.
///
/// When [`FLOAT_REQUIRE_VST3_SDK_ENV`] is set, missing SDK material is a hard
/// failure so CI cannot hide SDK coverage gaps behind green skips.
pub fn sdk_bundle_or_skip(name: &str, bundle: Option<PathBuf>) -> Option<PathBuf> {
    if !cfg!(float_vst3_sdk_bridge) {
        let message = format!("SDK-backed VST3 coverage for {name} requires a compiled SDK bridge");
        assert!(
            std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_none(),
            "{message}; SDK coverage was explicitly required"
        );
        eprintln!("skipping {message}");
        return None;
    }
    match bundle {
        Some(bundle) if bundle.exists() => {
            eprintln!(
                "running SDK-backed VST3 coverage for {name}: {}",
                bundle.display()
            );
            Some(bundle)
        }
        Some(bundle) => {
            let message = format!(
                "SDK-backed VST3 coverage for {name} requires bundle at {}, but it does not exist",
                bundle.display()
            );
            if std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_some() {
                panic!("{message}; unset {FLOAT_REQUIRE_VST3_SDK_ENV} to allow an explicit skip");
            }
            eprintln!("skipping {message}");
            None
        }
        None => {
            let message = "SDK-backed VST3 coverage requires STEINBERG_VST3_SDK_DIR/STEINBERG_VST3_SDK_BUILD_DIR or FLOAT_VST3_*_BUNDLE; ADR-0029 auto-detects target/vst3sdk-xcode/VST3/Release/*.vst3";
            if std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_some() {
                panic!("{message}; unset {FLOAT_REQUIRE_VST3_SDK_ENV} to allow an explicit skip");
            }
            eprintln!("skipping SDK-backed VST3 coverage for {name}: {message}");
            None
        }
    }
}

/// What a VST3 Audio Module Class does in a track chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vst3Capability {
    /// Audio in, audio out.
    Effect,
    /// Produces audio from note events and has no audio input bus.
    Instrument,
    /// Vendor-declared MIDI-only processor.
    ///
    /// VST3 has no standard MIDI-effect sub-category, so this is only reported
    /// for classes that declare a `MIDI` sub-category; anything else that
    /// consumes events is an effect with an event input bus.
    MidiEffect,
}

impl Vst3Capability {
    /// Classifies one class from its `|`-separated `PClassInfo2::subCategories`.
    pub fn from_subcategories(subcategories: &str) -> Self {
        let mut capability = Self::Effect;
        for token in subcategories.split('|').map(str::trim) {
            if token.eq_ignore_ascii_case("Instrument") {
                return Self::Instrument;
            }
            if token.eq_ignore_ascii_case("MIDI") {
                capability = Self::MidiEffect;
            }
        }
        capability
    }
}

/// One Audio Module Class exported by a VST3 bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vst3ClassInfo {
    /// Class id as 32 upper-case hex digits; stable across installs and machines.
    pub class_id: String,
    /// User-visible class name.
    pub name: String,
    /// Vendor string, empty when the factory exposes no `PClassInfo2`.
    pub vendor: String,
    /// Raw `|`-separated sub-category string.
    pub subcategories: String,
}

impl Vst3ClassInfo {
    /// Returns what this class does in a chain.
    pub fn capability(&self) -> Vst3Capability {
        Vst3Capability::from_subcategories(&self.subcategories)
    }
}

/// Whether this binary contains the native SDK-backed VST3 bridge.
///
/// Distribution checks must query their actual executables; cached Cargo build
/// outputs can belong to a different SDK environment or feature selection.
pub const fn sdk_bridge_available() -> bool {
    cfg!(float_vst3_sdk_bridge)
}

#[cfg(all(target_os = "linux", any(test, float_vst3_sdk_bridge)))]
fn linux_module_path(path: &Path) -> PathBuf {
    if !path.is_dir()
        || path
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("vst3"))
    {
        return path.to_owned();
    }
    // Use the process target, not the kernel architecture on a multiarch host.
    let arch = match std::env::consts::ARCH {
        "x86" => "i386",
        arch => arch,
    };
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(".so");
    path.join("Contents")
        .join(format!("{arch}-linux"))
        .join(name)
}

/// Reads every Audio Module Class a bundle exports, without activating any of them.
///
/// This loads plug-in code, so callers must run it in the scanner or sandbox
/// child process, never in the audio engine. Builds without the SDK bridge
/// return [`Vst3Error::SdkUnavailable`] so the caller can degrade.
pub fn scan_bundle(bundle_path: impl AsRef<Path>) -> Result<Vec<Vst3ClassInfo>, Vst3Error> {
    ffi::scan_bundle(bundle_path.as_ref())
}

/// SDK-backed VST3 processor handle.
pub struct Vst3Processor {
    owner: Arc<Vst3ProcessorOwner>,
}

struct Vst3ProcessorOwner {
    raw: *mut ffi::FloatVst3Handle,
    automation_admission: PreparedAutomationAdmission,
}

/// Shared assembly policy, not a concurrent native-queue exclusion lease.
///
/// The existing child worker/main-thread protocol must serialize native access.
/// A fresh explicit clear can be reserved once by a prepared plan; that plan
/// owns the parameter queues until processing succeeds or the caller explicitly
/// clears them. Legacy/control writers publish Unknown before entering FFI.
/// If native code fails after a partial write, Unknown is retained: restoring a
/// fresh-clear proof would allow a prepared packet over potentially dirty data.
/// A failed process retains PreparedOwned because consumption is not proven.
struct PreparedAutomationAdmission(AtomicU8);

const QUEUE_UNKNOWN: u8 = 0;
const QUEUE_FRESH_CLEARED: u8 = 1;
const QUEUE_PREPARED_OWNED: u8 = 2;

impl PreparedAutomationAdmission {
    fn new() -> Self {
        Self(AtomicU8::new(QUEUE_UNKNOWN))
    }

    fn mark_cleared(&self) {
        self.0.store(QUEUE_FRESH_CLEARED, Ordering::Release);
    }

    // Call only after rejecting PreparedOwned, or after successful processing.
    // Release/Acquire publish assembly decisions; they do not serialize FFI.
    fn invalidate(&self) {
        self.0.store(QUEUE_UNKNOWN, Ordering::Release);
    }

    fn reserve_prepared(&self) -> bool {
        self.0
            .compare_exchange(
                QUEUE_FRESH_CLEARED,
                QUEUE_PREPARED_OWNED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn reject_if_prepared_owned(&self) -> Result<(), Vst3Error> {
        if self.0.load(Ordering::Acquire) == QUEUE_PREPARED_OWNED {
            Err(Vst3Error::InvalidBuffer {
                reason: "prepared automation owns the pending parameter queue; process or clear it first",
            })
        } else {
            Ok(())
        }
    }
}

// SAFETY: the native handle is an opaque child-owned object. The owner only
// keeps its lifetime; processing and controller calls remain serialized by
// the child worker/main-thread protocol.
unsafe impl Send for Vst3ProcessorOwner {}
unsafe impl Sync for Vst3ProcessorOwner {}

impl Drop for Vst3ProcessorOwner {
    fn drop(&mut self) {
        ffi::destroy(self.raw);
    }
}

// SAFETY: the opaque SDK handle is owned by exactly one worker thread. The
// native editor receives its separate IPlugView and is driven by the child
// main thread; no Rust reference to the handle crosses that boundary.
unsafe impl Send for Vst3Processor {}

impl Vst3Processor {
    /// Loads a VST3 bundle and activates the first audio component.
    pub fn load(
        bundle_path: impl AsRef<Path>,
        sample_rate: f64,
        max_samples_per_block: i32,
        restart_flags: *mut u32,
    ) -> Result<Self, Vst3Error> {
        Self::load_class(
            bundle_path,
            None,
            sample_rate,
            max_samples_per_block,
            restart_flags,
        )
    }

    /// Loads one specific Audio Module Class of a bundle by scanned class id.
    ///
    /// Passing `None` keeps the historical behaviour of taking the first class,
    /// which is only correct for single-class bundles.
    pub fn load_class(
        bundle_path: impl AsRef<Path>,
        class_id: Option<&str>,
        sample_rate: f64,
        max_samples_per_block: i32,
        restart_flags: *mut u32,
    ) -> Result<Self, Vst3Error> {
        Self::load_class_with_process_mode(
            bundle_path,
            class_id,
            sample_rate,
            max_samples_per_block,
            restart_flags,
            Vst3ProcessMode::Realtime,
        )
    }

    /// Loads a VST3 class with a processing mode fixed before activation.
    ///
    /// `process_mode` is configured on the child control thread during
    /// `setupProcessing`, before the component becomes active. The adapter
    /// sends the same value on every processing call.
    pub fn load_class_with_process_mode(
        bundle_path: impl AsRef<Path>,
        class_id: Option<&str>,
        sample_rate: f64,
        max_samples_per_block: i32,
        restart_flags: *mut u32,
        process_mode: Vst3ProcessMode,
    ) -> Result<Self, Vst3Error> {
        ffi::create(
            bundle_path.as_ref(),
            class_id,
            sample_rate,
            max_samples_per_block,
            restart_flags,
            process_mode,
        )
        .map(|raw| Self {
            owner: Arc::new(Vst3ProcessorOwner {
                raw,
                automation_admission: PreparedAutomationAdmission::new(),
            }),
        })
    }

    /// Returns how many audio input buses the loaded component declares.
    ///
    /// Zero means the component is an instrument and must be rendered without
    /// an audio input.
    pub fn audio_input_bus_count(&self) -> i32 {
        ffi::audio_input_bus_count(self.owner.raw)
    }

    /// Returns how many event input buses the loaded component declares.
    ///
    /// Zero means note and controller events would be discarded, so a host can
    /// decide not to route MIDI to this component at all.
    pub fn event_input_bus_count(&self) -> i32 {
        ffi::event_input_bus_count(self.owner.raw)
    }

    /// Returns the complete audio bus layout captured during instantiation.
    pub fn audio_bus_descriptor(&self) -> Vst3BusDescriptor {
        ffi::audio_bus_descriptor(self.owner.raw)
    }

    /// Negotiates mono or stereo arrangements for every declared audio bus.
    ///
    /// The two slices must contain exactly the declared input and output buses.
    /// The operation is performed before processing and rejects unsupported
    /// widths without entering the RT path.
    pub fn negotiate_bus_layout(
        &mut self,
        input_channels: &[u32],
        output_channels: &[u32],
    ) -> Result<(), Vst3Error> {
        ffi::negotiate_bus_layout(self.owner.raw, input_channels, output_channels)
    }

    /// Returns the plugin-reported processing latency.
    pub fn latency_samples(&self) -> u32 {
        ffi::latency_samples(self.owner.raw)
    }

    /// Sets a normalized VST3 parameter value.
    pub fn set_parameter_normalized(
        &mut self,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.invalidate_prepared_automation_admission();
        ffi::set_parameter_normalized(self.owner.raw, parameter_id, value)
    }

    /// Restores a normalized value after a host-side gesture rejection.
    ///
    /// The controller write is guarded against feeding the value back through
    /// the editor gesture callback, while the processor receives the value in
    /// the next audio block.
    pub fn restore_parameter_normalized(
        &mut self,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.invalidate_prepared_automation_admission();
        ffi::restore_parameter_normalized(self.owner.raw, parameter_id, value)
    }

    /// Clears any accumulated parameter changes.
    pub fn clear_parameter_changes(&mut self) {
        ffi::clear_parameter_changes(self.owner.raw);
        self.owner.automation_admission.mark_cleared();
    }

    /// Installs a non-RT callback for controller gesture events.
    ///
    /// The callback is invoked by the plug-in's controller handler. Callers
    /// should point it at a fixed-capacity child-owned queue; it must not block
    /// or allocate because a plug-in may issue callbacks from its UI thread.
    pub fn set_editor_event_sink(
        &mut self,
        context: *mut std::ffi::c_void,
        callback: Option<EditorEventCallback>,
    ) {
        ffi::set_editor_event_sink(self.owner.raw, context, callback);
    }

    /// Accumulates one parameter change for the next processing block.
    ///
    /// Returns an ownership error before FFI while a prepared plan is pending.
    /// Process that plan or explicitly clear its parameter queues before mixing
    /// legacy changes. Existing legacy-only native capacity behavior is unchanged.
    pub fn add_parameter_change(
        &mut self,
        parameter_id: u32,
        sample_offset: i32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.invalidate_prepared_automation_admission();
        ffi::add_parameter_change(self.owner.raw, parameter_id, sample_offset, value);
        Ok(())
    }

    /// Queues all points from a previously validated automation preparation.
    ///
    /// Requires a fresh explicit parameter clear with no intervening legacy
    /// writer. On success, subsequent parameter/control writes are rejected
    /// until a successful process call or another explicit parameter clear.
    pub fn apply_prepared_automation(
        &mut self,
        events: &PreparedAutomationEvents,
    ) -> Result<(), Vst3Error> {
        validate_native_automation_capacity(&events.points)?;
        self.reserve_prepared_automation_admission()?;
        for &(id, offset, value) in &events.points {
            ffi::add_parameter_change(self.owner.raw, id, offset, value);
        }
        Ok(())
    }

    /// Applies prepared points in one validated original-quantum subspan.
    /// Clear the native parameter queues immediately before each application.
    /// This method rebases event offsets; it does not set or split VST3 transport contexts.
    pub fn apply_prepared_automation_subspan(
        &mut self,
        events: &PreparedAutomationEvents,
        start: u32,
        end: u32,
    ) -> Result<(), Vst3Error> {
        if start >= end || end > events.frame_count {
            return Err(Vst3Error::InvalidBuffer {
                reason: "invalid prepared automation subspan",
            });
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
            return Err(Vst3Error::InvalidBuffer {
                reason: "unprepared automation subspan boundary",
            });
        }
        validate_native_automation_subspan_capacity(&events.points, start as i32, end as i32)?;
        self.reserve_prepared_automation_admission()?;
        for &(id, offset, value) in &events.points {
            if (start as i32..end as i32).contains(&offset) {
                ffi::add_parameter_change(self.owner.raw, id, offset - start as i32, value);
            }
        }
        Ok(())
    }

    fn reserve_prepared_automation_admission(&self) -> Result<(), Vst3Error> {
        self.owner
            .automation_admission
            .reserve_prepared()
            .then_some(())
            .ok_or(Vst3Error::InvalidBuffer {
                reason: "clear_parameter_changes is required before prepared automation",
            })
    }

    fn invalidate_prepared_automation_admission(&self) {
        self.owner.automation_admission.invalidate();
    }

    /// Clears MIDI note events accumulated for the next processing block.
    pub fn clear_note_events(&mut self) {
        ffi::clear_note_events(self.owner.raw);
    }

    /// Accumulates one sample-accurate MIDI note event for the next processing block.
    pub fn add_note_event(
        &mut self,
        sample_offset: i32,
        key: u8,
        velocity: u8,
        note_on: bool,
    ) -> Result<bool, Vst3Error> {
        self.add_midi_event(
            sample_offset,
            if note_on { 0x90 } else { 0x80 },
            key,
            if note_on { velocity } else { 0 },
        )
    }

    /// Accumulates one sample-accurate raw MIDI channel event for the next block.
    ///
    /// The bridge may map controllers to parameter queues. Without native
    /// mapping introspection, all MIDI appends conservatively return an ownership
    /// error while a prepared plan owns those queues, including note messages.
    /// `Ok(false)` retains the historical native unsupported/full-event result;
    /// `Err` means ownership rejection and occurs before touching native storage.
    pub fn add_midi_event(
        &mut self,
        sample_offset: i32,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> Result<bool, Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.owner.automation_admission.invalidate();
        Ok(ffi::add_midi_event(
            self.owner.raw,
            sample_offset,
            status,
            data1,
            data2,
        ))
    }

    /// Sets host playback and transport state for the next processing block.
    pub fn set_transport_context(&mut self, context: &Vst3TransportContext) -> bool {
        ffi::set_transport_context(self.owner.raw, context)
    }

    /// Returns the number of parameters.
    pub fn parameter_count(&self) -> i32 {
        ffi::get_parameter_count(self.owner.raw)
    }

    /// Returns parameter metadata at the given index.
    pub fn parameter_info(&self, index: i32) -> Option<ffi::FloatVst3ParameterInfo> {
        ffi::get_parameter_info(self.owner.raw, index)
    }

    /// Converts a plain parameter value to a normalized value.
    pub fn plain_to_normalized(&self, parameter_id: u32, plain: f64) -> f64 {
        ffi::plain_to_normalized(self.owner.raw, parameter_id, plain)
    }

    /// Converts a normalized parameter value to a plain value.
    pub fn normalized_to_plain(&self, parameter_id: u32, normalized: f64) -> f64 {
        ffi::normalized_to_plain(self.owner.raw, parameter_id, normalized)
    }

    /// Processes one stereo block.
    pub fn process(
        &mut self,
        input_left: &[f32],
        input_right: &[f32],
        output_left: &mut [f32],
        output_right: &mut [f32],
    ) -> Result<(), Vst3Error> {
        let frames = input_left
            .len()
            .min(input_right.len())
            .min(output_left.len())
            .min(output_right.len());
        let result = ffi::process(
            self.owner.raw,
            &input_left[..frames],
            &input_right[..frames],
            &mut output_left[..frames],
            &mut output_right[..frames],
        );
        if result.is_ok() {
            self.owner.automation_admission.invalidate();
        }
        result
    }

    /// Processes all audio buses with caller-owned, preallocated buffers.
    ///
    /// Bus order is the descriptor order. Inputs and outputs are validated
    /// against the negotiated layout; no bus is silently dropped or folded
    /// into the main stereo path.
    pub fn process_buses(
        &mut self,
        inputs: &[Vst3InputBus<'_>],
        outputs: &mut [Vst3OutputBus<'_>],
    ) -> Result<(), Vst3Error> {
        let result = ffi::process_buses(self.owner.raw, inputs, outputs);
        if result.is_ok() {
            self.owner.automation_admission.invalidate();
        }
        result
    }

    /// Captures the component state bytes via `IComponent::getState`.
    pub fn state(&self) -> Result<Vec<u8>, Vst3Error> {
        ffi::get_state(self.owner.raw)
    }

    /// Restores component state bytes via `IComponent::setState`.
    pub fn set_state(&mut self, state: &[u8]) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.invalidate_prepared_automation_admission();
        ffi::set_state(self.owner.raw, state)
    }

    /// Restores only processor state via `IComponent::setState`.
    ///
    /// Controller state is a main-thread operation and is exposed separately by
    /// [`Vst3EditorHost::set_controller_component_state`].
    pub fn set_component_state(&mut self, state: &[u8]) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.invalidate_prepared_automation_admission();
        ffi::set_component_state(self.owner.raw, state)
    }

    /// Creates the editor view for the plug-in if supported.
    pub fn create_view(&self) -> Option<Vst3View> {
        self.editor_host().create_view()
    }

    /// Returns a main-thread controller host that retains the native owner.
    ///
    /// Retain this host on the creating thread until after the processing worker
    /// has joined, even without an editor. The final native disconnect/terminate
    /// then runs on that thread. It also supports lazy view creation without
    /// moving the processor or making a second instance.
    pub fn editor_host(&self) -> Vst3EditorHost {
        Vst3EditorHost {
            owner: Arc::clone(&self.owner),
        }
    }
}

/// Main-thread access that retains one processor's VST3 controller and owner.
pub struct Vst3EditorHost {
    owner: Arc<Vst3ProcessorOwner>,
}

impl Vst3EditorHost {
    /// Creates the editor view on the caller's thread when supported.
    pub fn create_view(&self) -> Option<Vst3View> {
        let raw_view = ffi::create_view(self.owner.raw);
        if raw_view.is_null() {
            None
        } else {
            Some(Vst3View {
                raw: raw_view,
                frame: std::cell::Cell::new(std::ptr::null_mut()),
                owner: Arc::clone(&self.owner),
            })
        }
    }

    /// Restores a controller value without emitting an editor gesture.
    pub fn restore_parameter_normalized(
        &self,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.owner.automation_admission.invalidate();
        ffi::restore_controller_parameter(self.owner.raw, parameter_id, value)
    }

    /// Restores controller state on the caller's (child main) thread.
    pub fn set_controller_component_state(&self, state: &[u8]) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.owner.automation_admission.invalidate();
        ffi::set_controller_state(self.owner.raw, state)
    }

    /// Delivers processor output parameter changes to the controller.
    ///
    /// The bridge collects these changes from the processing thread in a fixed
    /// capacity queue. This method drains that queue on the child control thread
    /// and applies the values with editor callbacks suppressed.
    pub fn drain_processor_parameter_changes(&self) -> Result<u32, Vst3Error> {
        ffi::drain_processor_parameter_changes(self.owner.raw)
    }

    /// Returns the cumulative number of processor parameter changes dropped
    /// because the bounded queue was full.
    pub fn output_parameter_change_overflow_count(&self) -> u64 {
        ffi::output_parameter_change_overflow_count(self.owner.raw)
    }

    /// Returns the cached plug-in latency on the child control thread.
    pub fn latency_samples(&self) -> u32 {
        ffi::latency_samples(self.owner.raw)
    }

    /// Captures component state on the child control thread.
    ///
    /// VST3 specifies `IComponent::getState` as a UI/control-thread operation;
    /// callers must quiesce the processing worker before invoking this method.
    pub fn component_state(&self) -> Result<Vec<u8>, Vst3Error> {
        ffi::get_state(self.owner.raw)
    }

    /// Restores component state on the child control thread.
    ///
    /// VST3 specifies `IComponent::setState` as a UI/control-thread operation;
    /// callers must quiesce the processing worker before invoking this method.
    pub fn set_component_state(&self, state: &[u8]) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.owner.automation_admission.invalidate();
        ffi::set_component_state(self.owner.raw, state)
    }

    /// Restarts processing and refreshes latency on the designated control thread.
    ///
    /// The host must quiesce its processing worker before calling this method.
    /// VST3 requires `IComponent::setActive` on the UI/control thread; calling
    /// this while the component is processing or from its audio worker is invalid.
    pub fn restart_component(&self) -> Result<(), Vst3Error> {
        self.owner.automation_admission.reject_if_prepared_owned()?;
        self.owner.automation_admission.invalidate();
        // SAFETY: the owner keeps the native handle alive; callers must invoke this
        // control operation from the VST3 designated main/control thread.
        if ffi::restart_component_result(self.owner.raw) {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "VST3 component restart failed".to_owned(),
            })
        }
    }
}

/// VST3 plug-in editor view handle.
pub struct Vst3View {
    raw: *mut std::ffi::c_void,
    frame: std::cell::Cell<*mut std::ffi::c_void>,
    owner: Arc<Vst3ProcessorOwner>,
}

impl Vst3View {
    /// Creates a view wrapper from a raw pointer.
    pub fn from_raw(raw: *mut std::ffi::c_void) -> Self {
        Self {
            raw,
            frame: std::cell::Cell::new(std::ptr::null_mut()),
            owner: Arc::new(Vst3ProcessorOwner {
                raw: std::ptr::null_mut(),
                automation_admission: PreparedAutomationAdmission::new(),
            }),
        }
    }

    /// Restores a controller value from the child main thread without
    /// generating an editor gesture callback. The worker separately queues the
    /// same normalized value for the processor.
    pub fn restore_parameter_normalized(
        &self,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        Vst3EditorHost {
            owner: Arc::clone(&self.owner),
        }
        .restore_parameter_normalized(parameter_id, value)
    }

    /// Returns the raw view pointer.
    pub fn as_raw(&self) -> *mut std::ffi::c_void {
        self.raw
    }

    /// Gets the current size of the view.
    pub fn size(&self) -> Result<(i32, i32), Vst3Error> {
        let mut width = 0;
        let mut height = 0;
        // SAFETY: raw is a valid IPlugView and pointers are to local variables.
        let ok = unsafe { ffi::float_vst3_view_get_size(self.raw, &mut width, &mut height) };
        if ok == 1 {
            Ok((width, height))
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to get view size".to_owned(),
            })
        }
    }

    /// Notifies the view of a size change.
    pub fn on_size(&self, width: i32, height: i32) -> Result<(), Vst3Error> {
        // SAFETY: raw is a valid IPlugView.
        let ok = unsafe { ffi::float_vst3_view_on_size(self.raw, width, height) };
        if ok == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to resize view".to_owned(),
            })
        }
    }

    /// Returns whether the plug-in permits user-driven editor resizing.
    pub fn can_resize(&self) -> bool {
        // SAFETY: raw is a valid IPlugView.
        unsafe { ffi::float_vst3_view_can_resize(self.raw) == 1 }
    }

    /// Applies the plug-in's editor size constraint to a proposed client size.
    pub fn constrain_size(&self, width: i32, height: i32) -> Result<(i32, i32), Vst3Error> {
        let mut width = width;
        let mut height = height;
        // SAFETY: raw is a valid IPlugView and both dimensions are live locals.
        let ok = unsafe {
            ffi::float_vst3_view_check_size_constraint(self.raw, &mut width, &mut height)
        };
        if ok == 1 {
            Ok((width, height))
        } else {
            Err(Vst3Error::Runtime {
                reason: "plug-in rejected editor size".to_owned(),
            })
        }
    }

    /// Notifies a view that supports `IPlugViewContentScaleSupport` of its DPI scale.
    ///
    /// Views that do not expose the optional interface accept this as a no-op.
    pub fn set_content_scale_factor(&self, factor: f32) -> Result<(), Vst3Error> {
        self.try_set_content_scale_factor(factor).map(|_| ())
    }

    /// Requests content scaling on the UI thread and reports explicit support.
    ///
    /// `Ok(true)` means the view returned `kResultTrue` and owns scaling of its
    /// dimensions and content. `Ok(false)` means the optional interface is absent.
    /// Rejection (including `kNotImplemented`) is an error, not support.
    pub fn try_set_content_scale_factor(&self, factor: f32) -> Result<bool, Vst3Error> {
        // SAFETY: raw is a valid IPlugView and the bridge validates the factor.
        let ok = unsafe { ffi::float_vst3_view_set_content_scale_factor(self.raw, factor) };
        match ok {
            1 => Ok(true),
            2 => Ok(false),
            _ => Err(Vst3Error::Runtime {
                reason: "plug-in rejected editor content scale".to_owned(),
            }),
        }
    }

    /// Attaches the view to a child-owned native content view.
    pub fn attached_to_native_view(
        &self,
        native_view: *mut std::ffi::c_void,
    ) -> Result<(), Vst3Error> {
        #[cfg(windows)]
        let platform_type = "HWND";
        #[cfg(not(windows))]
        let platform_type = "NSView";
        self.attached(native_view as usize, platform_type)
    }

    /// Installs an `IPlugFrame` that forwards plug-in resize requests to the
    /// child-owned native window. The context must remain valid until this view
    /// is removed; the bridge deactivates it before returning from `removed`.
    ///
    /// # Safety
    ///
    /// `context` must remain valid for every callback until this view is
    /// removed or dropped. The callback must obey the host platform's GUI-thread
    /// requirements and must not unwind across the C++ ABI.
    pub unsafe fn set_native_frame(
        &self,
        context: *mut std::ffi::c_void,
        callback: unsafe extern "C" fn(*mut std::ffi::c_void, i32, i32) -> i32,
    ) -> Result<(), Vst3Error> {
        if context.is_null() {
            return Err(Vst3Error::Runtime {
                reason: "native editor frame context is null".to_owned(),
            });
        }
        if !self.frame.get().is_null() {
            return Err(Vst3Error::Runtime {
                reason: "native editor frame is already installed".to_owned(),
            });
        }
        // SAFETY: context and callback are retained only until `removed`, which
        // deactivates the bridge before the native window owner is dropped.
        let frame =
            unsafe { ffi::float_vst3_editor_frame_create(self.raw, context, Some(callback)) };
        if frame.is_null() {
            return Err(Vst3Error::Runtime {
                reason: "failed to create native editor frame".to_owned(),
            });
        }
        // SAFETY: raw is a live IPlugView and frame is owned by this wrapper.
        if unsafe { ffi::float_vst3_view_set_frame(self.raw, frame) } == 1 {
            self.frame.set(frame);
            Ok(())
        } else {
            // SAFETY: the plug-in rejected the frame, so the host-owned reference
            // is the only one to release; deactivation also clears the context.
            unsafe {
                ffi::float_vst3_editor_frame_deactivate(frame);
                ffi::float_vst3_editor_frame_release(frame);
            }
            Err(Vst3Error::Runtime {
                reason: "plug-in rejected native editor frame".to_owned(),
            })
        }
    }

    /// Clears the host frame after an attachment attempt that never succeeded.
    ///
    /// Unlike [`Self::removed`], this does not tell the plug-in that an attached
    /// view was removed. Hosts should use it when platform negotiation rejects
    /// a view before `IPlugView::attached` is called.
    pub fn clear_native_frame(&self) -> Result<(), Vst3Error> {
        if self.clear_native_frame_inner() {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to clear native editor frame".to_owned(),
            })
        }
    }

    fn clear_native_frame_inner(&self) -> bool {
        let frame = self.frame.replace(std::ptr::null_mut());
        if frame.is_null() {
            return true;
        }
        // SAFETY: frame was created by the bridge and is owned by this wrapper.
        unsafe {
            ffi::float_vst3_editor_frame_deactivate(frame);
        }
        // Keep the frame object alive for the call in case the plug-in releases
        // its reference from `setFrame(nullptr)`.
        // SAFETY: raw is the live IPlugView owned by this wrapper.
        let cleared =
            unsafe { ffi::float_vst3_view_set_frame(self.raw, std::ptr::null_mut()) } == 1;
        // SAFETY: release the host's reference after the plug-in has detached it.
        unsafe { ffi::float_vst3_editor_frame_release(frame) };
        cleared
    }

    fn attached(&self, parent_handle: usize, platform_type: &str) -> Result<(), Vst3Error> {
        let c_platform = std::ffi::CString::new(platform_type).map_err(|_| Vst3Error::Runtime {
            reason: "platform type contained NUL".to_owned(),
        })?;
        // SAFETY: raw is a valid IPlugView, parent can be null or a window handle, c_platform is valid.
        let ok = unsafe {
            ffi::float_vst3_view_attached_native(
                self.raw,
                parent_handle as *mut std::ffi::c_void,
                c_platform.as_ptr(),
            )
        };
        if ok == 1 {
            Ok(())
        } else if ok == 2 {
            Err(Vst3Error::UnsupportedEditorPlatform {
                platform: platform_type.to_owned(),
            })
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to attach view".to_owned(),
            })
        }
    }

    /// Detaches the view from its parent window.
    pub fn removed(&self) -> Result<(), Vst3Error> {
        // SAFETY: raw is a valid IPlugView.
        let ok = unsafe { ffi::float_vst3_view_removed(self.raw) };
        let frame_cleared = self.clear_native_frame_inner();
        if ok == 1 && frame_cleared {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "failed to remove view".to_owned(),
            })
        }
    }
}

impl Drop for Vst3View {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            let _ = self.clear_native_frame_inner();
            // SAFETY: raw was returned by float_vst3_view_create and is owned by this wrapper.
            unsafe { ffi::float_vst3_view_destroy(self.raw) };
        }
    }
}

impl Drop for Vst3Processor {
    fn drop(&mut self) {}
}

/// VST3 adapter errors surfaced as unavailable/degraded graph warnings.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum Vst3Error {
    /// The SDK checkout or built example plug-in is not available.
    #[error("VST3 SDK unavailable: {reason}")]
    SdkUnavailable {
        /// Human-readable reason suitable for non-RT logs.
        reason: String,
    },
    /// Runtime loading or ABI invocation failed.
    #[error("VST3 runtime failed: {reason}")]
    Runtime {
        /// Human-readable failure reason.
        reason: String,
    },
    /// A caller supplied a malformed process buffer or bus list.
    #[error("invalid VST3 process buffer: {reason}")]
    InvalidBuffer {
        /// Human-readable validation reason.
        reason: &'static str,
    },
    /// The component exposes a bus layout the adapter cannot represent.
    #[error("unsupported VST3 bus layout: {reason}")]
    UnsupportedBusLayout {
        /// Human-readable layout reason.
        reason: &'static str,
    },
    /// The plug-in editor does not support the host's native embedding type.
    #[error("VST3 editor does not support the {platform} platform view")]
    UnsupportedEditorPlatform {
        /// Native platform view type requested by the host.
        platform: String,
    },
}

/// Ends the current process after a plug-in has been used, skipping vendor teardown.
///
/// Call this only from a child process that has already written its result
/// and torn down every processor. On Windows `ExitProcess` (and so
/// `std::process::exit`) still runs each loaded DLL's `DLL_PROCESS_DETACH`,
/// where vendor code can crash after the host is done with it — Massive X
/// asserts in its bundled ZeroMQ — turning a complete scan into an apparent
/// crash. Elsewhere this is the ordinary exit path.
pub fn terminate_without_teardown(code: i32) -> ! {
    #[cfg(all(windows, float_vst3_sdk_bridge))]
    {
        unsafe extern "C" {
            fn float_vst3_terminate_process(code: i32);
        }
        // SAFETY: the bridge function only calls TerminateProcess on the
        // current-process pseudo-handle and takes no pointers.
        unsafe { float_vst3_terminate_process(code) };
    }
    std::process::exit(code)
}

#[cfg(float_vst3_sdk_bridge)]
mod ffi {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_double, c_int, c_uchar, c_uint, c_ulonglong, c_void};
    use std::path::Path;
    use std::ptr;

    use super::{Vst3Error, Vst3ProcessMode};

    #[repr(C)]
    pub struct FloatVst3Handle {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct FloatVst3StateBytes {
        ptr: *mut c_uchar,
        len: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct FloatVst3ParameterInfo {
        pub id: u32,
        pub name: [c_char; 128],
        pub title: [c_char; 128],
        pub units: [c_char; 128],
        pub step_count: c_int,
        pub default_value: c_double,
        pub flags: c_int,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FloatVst3BusInfo {
        index: c_int,
        name: [c_char; 128],
        channels: c_int,
        role: c_int,
        is_main: c_int,
        is_sidechain: c_int,
        active: c_int,
        supports_mono: c_int,
        supports_stereo: c_int,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FloatVst3InputBus {
        channels: c_int,
        left: *const f32,
        right: *const f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FloatVst3OutputBus {
        channels: c_int,
        left: *mut f32,
        right: *mut f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FloatVst3ClassInfo {
        cid: [c_char; 33],
        name: [c_char; 128],
        vendor: [c_char; 128],
        subcategories: [c_char; 128],
    }

    unsafe extern "C" {
        #[cfg(test)]
        fn float_vst3_state_stream_contract() -> c_int;
        #[cfg(test)]
        fn float_vst3_editor_frame_contract() -> c_int;
        #[cfg(test)]
        fn float_vst3_test_process_mode_contract() -> c_int;
        fn float_vst3_scan_bundle(
            bundle_path: *const c_char,
            out: *mut FloatVst3ClassInfo,
            capacity: c_int,
            error: *mut c_char,
            error_len: usize,
        ) -> c_int;
        fn float_vst3_create_class(
            bundle_path: *const c_char,
            class_id: *const c_char,
            sample_rate: c_double,
            max_block: c_int,
            restart_flags: *mut u32,
            process_mode: c_int,
            error: *mut c_char,
            error_len: usize,
        ) -> *mut FloatVst3Handle;
        fn float_vst3_audio_input_bus_count(handle: *mut FloatVst3Handle) -> c_int;
        fn float_vst3_event_input_bus_count(handle: *mut FloatVst3Handle) -> c_int;
        fn float_vst3_get_audio_bus_info(
            handle: *mut FloatVst3Handle,
            inputs: *mut FloatVst3BusInfo,
            input_capacity: c_int,
            outputs: *mut FloatVst3BusInfo,
            output_capacity: c_int,
        ) -> c_int;
        fn float_vst3_negotiate_bus_layout(
            handle: *mut FloatVst3Handle,
            input_channels: *const c_int,
            input_count: c_int,
            output_channels: *const c_int,
            output_count: c_int,
        ) -> c_int;
        fn float_vst3_destroy(handle: *mut FloatVst3Handle);
        fn float_vst3_latency_samples(handle: *mut FloatVst3Handle) -> c_uint;
        fn float_vst3_drain_processor_parameter_changes(handle: *mut FloatVst3Handle) -> c_int;
        fn float_vst3_output_parameter_change_overflow_count(
            handle: *mut FloatVst3Handle,
        ) -> c_ulonglong;
        fn float_vst3_restart_component(handle: *mut FloatVst3Handle) -> c_int;
        fn float_vst3_set_param(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            normalized: c_double,
        ) -> c_int;
        fn float_vst3_restore_param(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            normalized: c_double,
        ) -> c_int;
        fn float_vst3_restore_controller_param(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            normalized: c_double,
        ) -> c_int;
        fn float_vst3_clear_parameter_changes(handle: *mut FloatVst3Handle);
        fn float_vst3_add_parameter_change(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            sample_offset: c_int,
            value: c_double,
        );
        fn float_vst3_set_editor_event_sink(
            handle: *mut FloatVst3Handle,
            context: *mut c_void,
            callback: Option<super::EditorEventCallback>,
        );
        fn float_vst3_clear_note_events(handle: *mut FloatVst3Handle);
        fn float_vst3_add_midi_event(
            handle: *mut FloatVst3Handle,
            sample_offset: c_int,
            status: c_uchar,
            data1: c_uchar,
            data2: c_uchar,
        ) -> c_int;
        fn float_vst3_set_transport_context(
            handle: *mut FloatVst3Handle,
            context: *const super::Vst3TransportContext,
        ) -> c_int;
        #[cfg(test)]
        fn float_vst3_decode_midi_controller(
            status: c_uchar,
            data1: c_uchar,
            data2: c_uchar,
            controller: *mut i16,
            normalized: *mut c_double,
        ) -> c_int;
        fn float_vst3_get_parameter_count(handle: *mut FloatVst3Handle) -> c_int;
        fn float_vst3_get_parameter_info(
            handle: *mut FloatVst3Handle,
            index: c_int,
            info: *mut FloatVst3ParameterInfo,
        ) -> c_int;
        fn float_vst3_plain_to_normalized(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            plain: c_double,
        ) -> c_double;
        fn float_vst3_normalized_to_plain(
            handle: *mut FloatVst3Handle,
            parameter_id: c_uint,
            normalized: c_double,
        ) -> c_double;
        fn float_vst3_process(
            handle: *mut FloatVst3Handle,
            in_l: *const f32,
            in_r: *const f32,
            out_l: *mut f32,
            out_r: *mut f32,
            frames: c_int,
        ) -> c_int;
        fn float_vst3_process_buses(
            handle: *mut FloatVst3Handle,
            inputs: *const FloatVst3InputBus,
            input_count: c_int,
            outputs: *const FloatVst3OutputBus,
            output_count: c_int,
            frames: c_int,
        ) -> c_int;
        fn float_vst3_get_state(handle: *mut FloatVst3Handle) -> FloatVst3StateBytes;
        fn float_vst3_set_state(
            handle: *mut FloatVst3Handle,
            bytes: *const c_uchar,
            len: usize,
        ) -> c_int;
        fn float_vst3_set_component_state(
            handle: *mut FloatVst3Handle,
            bytes: *const c_uchar,
            len: usize,
        ) -> c_int;
        fn float_vst3_set_controller_state(
            handle: *mut FloatVst3Handle,
            bytes: *const c_uchar,
            len: usize,
        ) -> c_int;
        fn float_vst3_free_bytes(ptr: *mut c_uchar);
        pub fn float_vst3_view_create(handle: *mut FloatVst3Handle) -> *mut c_void;
        pub fn float_vst3_view_destroy(view: *mut c_void);
        pub fn float_vst3_view_get_size(
            view: *mut c_void,
            width: *mut c_int,
            height: *mut c_int,
        ) -> c_int;
        pub fn float_vst3_view_on_size(view: *mut c_void, width: c_int, height: c_int) -> c_int;
        pub fn float_vst3_view_can_resize(view: *mut c_void) -> c_int;
        pub fn float_vst3_view_check_size_constraint(
            view: *mut c_void,
            width: *mut c_int,
            height: *mut c_int,
        ) -> c_int;
        pub fn float_vst3_view_set_content_scale_factor(view: *mut c_void, factor: f32) -> c_int;
        pub fn float_vst3_view_attached_native(
            view: *mut c_void,
            parent: *mut c_void,
            platform_type: *const c_char,
        ) -> c_int;
        pub fn float_vst3_view_removed(view: *mut c_void) -> c_int;
        pub fn float_vst3_editor_frame_create(
            view: *mut c_void,
            context: *mut c_void,
            callback: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int>,
        ) -> *mut c_void;
        pub fn float_vst3_editor_frame_deactivate(frame: *mut c_void);
        pub fn float_vst3_editor_frame_release(frame: *mut c_void);
        pub fn float_vst3_view_set_frame(view: *mut c_void, frame: *mut c_void) -> c_int;
    }

    fn module_path(path: &Path) -> Result<CString, Vst3Error> {
        #[cfg(target_os = "linux")]
        let bytes = super::linux_module_path(path)
            .into_os_string()
            .into_encoded_bytes();
        #[cfg(not(target_os = "linux"))]
        let bytes = path.to_string_lossy().into_owned().into_bytes();
        CString::new(bytes).map_err(|_| Vst3Error::Runtime {
            reason: "bundle path contained NUL".to_owned(),
        })
    }

    /// Upper bound on classes read from one bundle in a single scan call.
    const MAX_SCANNED_CLASSES: usize = 64;

    pub fn scan_bundle(path: &Path) -> Result<Vec<super::Vst3ClassInfo>, Vst3Error> {
        let c_path = module_path(path)?;
        let mut entries = vec![
            FloatVst3ClassInfo {
                cid: [0; 33],
                name: [0; 128],
                vendor: [0; 128],
                subcategories: [0; 128],
            };
            MAX_SCANNED_CLASSES
        ];
        let mut error = vec![c_char::default(); 1024];
        // SAFETY: entries is a live array of `capacity` records and error is a live buffer.
        let found = unsafe {
            float_vst3_scan_bundle(
                c_path.as_ptr(),
                entries.as_mut_ptr(),
                MAX_SCANNED_CLASSES as c_int,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if found < 0 {
            // SAFETY: the bridge always NUL-terminates the error buffer.
            let reason = unsafe { CStr::from_ptr(error.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(Vst3Error::Runtime { reason });
        }
        Ok(entries
            .into_iter()
            .take(found as usize)
            .map(|entry| super::Vst3ClassInfo {
                class_id: c_array_to_string(&entry.cid),
                name: c_array_to_string(&entry.name),
                vendor: c_array_to_string(&entry.vendor),
                subcategories: c_array_to_string(&entry.subcategories),
            })
            .collect())
    }

    fn c_array_to_string(value: &[c_char]) -> String {
        // SAFETY: the bridge zero-fills every record before writing snprintf output.
        unsafe { CStr::from_ptr(value.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn audio_input_bus_count(raw: *mut FloatVst3Handle) -> i32 {
        if raw.is_null() {
            0
        } else {
            // SAFETY: raw is a live processor handle while Vst3Processor is alive.
            unsafe { float_vst3_audio_input_bus_count(raw) }
        }
    }

    pub fn event_input_bus_count(raw: *mut FloatVst3Handle) -> i32 {
        if raw.is_null() {
            0
        } else {
            // SAFETY: raw is a live processor handle while Vst3Processor is alive.
            unsafe { float_vst3_event_input_bus_count(raw) }
        }
    }

    pub fn audio_bus_descriptor(raw: *mut FloatVst3Handle) -> super::Vst3BusDescriptor {
        let mut inputs = [FloatVst3BusInfo {
            index: 0,
            name: [0; 128],
            channels: 0,
            role: 0,
            is_main: 0,
            is_sidechain: 0,
            active: 0,
            supports_mono: 0,
            supports_stereo: 0,
        }; super::MAX_AUDIO_BUSES];
        let mut outputs = inputs;
        let input_count = unsafe {
            float_vst3_get_audio_bus_info(
                raw,
                inputs.as_mut_ptr(),
                super::MAX_AUDIO_BUSES as c_int,
                outputs.as_mut_ptr(),
                super::MAX_AUDIO_BUSES as c_int,
            )
        };
        if input_count < 0 {
            return super::Vst3BusDescriptor::default();
        }
        let output_count = input_count >> 16;
        let input_count = input_count & 0xffff;
        let to_descriptor = |entry: FloatVst3BusInfo| super::Vst3AudioBusDescriptor {
            index: entry.index.max(0) as u32,
            name: c_array_to_string(&entry.name),
            channels: entry.channels.max(0) as u32,
            role: match entry.role {
                1 => super::Vst3BusRole::Sidechain,
                2 => super::Vst3BusRole::Auxiliary,
                _ => super::Vst3BusRole::Main,
            },
            is_main: entry.is_main != 0,
            is_sidechain: entry.is_sidechain != 0,
            active: entry.active != 0,
            supports_mono: entry.supports_mono != 0,
            supports_stereo: entry.supports_stereo != 0,
        };
        super::Vst3BusDescriptor {
            inputs: inputs[..input_count as usize]
                .iter()
                .copied()
                .map(to_descriptor)
                .collect(),
            outputs: outputs[..output_count as usize]
                .iter()
                .copied()
                .map(to_descriptor)
                .collect(),
        }
    }

    pub fn negotiate_bus_layout(
        raw: *mut FloatVst3Handle,
        input_channels: &[u32],
        output_channels: &[u32],
    ) -> Result<(), Vst3Error> {
        if input_channels.len() > super::MAX_AUDIO_BUSES
            || output_channels.len() > super::MAX_AUDIO_BUSES
            || input_channels
                .iter()
                .chain(output_channels)
                .any(|channels| !matches!(channels, 1 | 2))
        {
            return Err(Vst3Error::UnsupportedBusLayout {
                reason: "only mono and stereo buses are supported",
            });
        }
        let input_channels: Vec<c_int> = input_channels.iter().map(|&v| v as c_int).collect();
        let output_channels: Vec<c_int> = output_channels.iter().map(|&v| v as c_int).collect();
        let ok = unsafe {
            float_vst3_negotiate_bus_layout(
                raw,
                input_channels.as_ptr(),
                input_channels.len() as c_int,
                output_channels.as_ptr(),
                output_channels.len() as c_int,
            )
        };
        if ok == 1 {
            Ok(())
        } else {
            Err(Vst3Error::UnsupportedBusLayout {
                reason: "VST3 rejected the requested bus arrangement",
            })
        }
    }

    pub fn create(
        path: &Path,
        class_id: Option<&str>,
        sample_rate: f64,
        max_block: i32,
        restart_flags: *mut u32,
        process_mode: Vst3ProcessMode,
    ) -> Result<*mut FloatVst3Handle, Vst3Error> {
        let path = module_path(path)?;
        let class_id = class_id
            .map(|id| {
                CString::new(id).map_err(|_| Vst3Error::Runtime {
                    reason: "class id contained NUL".to_owned(),
                })
            })
            .transpose()?;
        let mut error = vec![c_char::default(); 1024];
        // SAFETY: C ABI receives NUL-terminated strings and a valid error buffer.
        let raw = unsafe {
            float_vst3_create_class(
                path.as_ptr(),
                class_id.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                sample_rate,
                max_block,
                restart_flags,
                process_mode as c_int,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if raw.is_null() {
            let reason = unsafe { CStr::from_ptr(error.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            Err(Vst3Error::Runtime { reason })
        } else {
            Ok(raw)
        }
    }

    pub fn destroy(raw: *mut FloatVst3Handle) {
        if !raw.is_null() {
            // SAFETY: raw was returned by float_vst3_create and is owned by this wrapper.
            unsafe { float_vst3_destroy(raw) };
        }
    }

    pub fn latency_samples(raw: *mut FloatVst3Handle) -> u32 {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        unsafe { float_vst3_latency_samples(raw) }
    }

    pub fn drain_processor_parameter_changes(raw: *mut FloatVst3Handle) -> Result<u32, Vst3Error> {
        let count = unsafe { float_vst3_drain_processor_parameter_changes(raw) };
        if count < 0 {
            Err(Vst3Error::Runtime {
                reason: "processor parameter change drain failed".to_owned(),
            })
        } else {
            Ok(count as u32)
        }
    }

    pub fn output_parameter_change_overflow_count(raw: *mut FloatVst3Handle) -> u64 {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        unsafe { float_vst3_output_parameter_change_overflow_count(raw) }
    }

    pub fn restart_component_result(raw: *mut FloatVst3Handle) -> bool {
        !raw.is_null() && unsafe { float_vst3_restart_component(raw) } == 1
    }

    pub fn clear_parameter_changes(raw: *mut FloatVst3Handle) {
        if !raw.is_null() {
            unsafe { float_vst3_clear_parameter_changes(raw) };
        }
    }

    pub fn add_parameter_change(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        sample_offset: i32,
        value: f64,
    ) {
        if !raw.is_null() {
            unsafe { float_vst3_add_parameter_change(raw, parameter_id, sample_offset, value) };
        }
    }

    pub fn clear_note_events(raw: *mut FloatVst3Handle) {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        unsafe { float_vst3_clear_note_events(raw) }
    }

    pub fn add_midi_event(
        raw: *mut FloatVst3Handle,
        sample_offset: i32,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> bool {
        // SAFETY: raw is live and the bridge copies this value into fixed storage.
        unsafe { float_vst3_add_midi_event(raw, sample_offset, status, data1, data2) != 0 }
    }

    pub fn set_transport_context(
        raw: *mut FloatVst3Handle,
        context: &super::Vst3TransportContext,
    ) -> bool {
        // SAFETY: raw is live and context is a valid borrowed pointer for the duration of the call.
        unsafe { float_vst3_set_transport_context(raw, context as *const _) != 0 }
    }

    #[cfg(test)]
    pub fn state_stream_contract() -> bool {
        // SAFETY: the bridge probe owns all data and exposes no pointers.
        unsafe { float_vst3_state_stream_contract() == 1 }
    }

    #[cfg(test)]
    pub fn editor_frame_contract() -> bool {
        // SAFETY: the bridge probe owns its callback context and frame lifetime.
        unsafe { float_vst3_editor_frame_contract() == 1 }
    }

    #[cfg(test)]
    pub fn process_mode_contract() -> bool {
        // SAFETY: the bridge probe uses only stack-allocated SDK POD structs.
        unsafe { float_vst3_test_process_mode_contract() == 1 }
    }

    #[cfg(test)]
    pub fn decode_midi_controller(status: u8, data1: u8, data2: u8) -> Option<(i16, f64)> {
        let mut controller = 0_i16;
        let mut normalized = 0.0_f64;
        // SAFETY: both output pointers reference live stack values for this call.
        let decoded = unsafe {
            float_vst3_decode_midi_controller(
                status,
                data1,
                data2,
                &mut controller,
                &mut normalized,
            )
        };
        (decoded != 0).then_some((controller, normalized))
    }

    pub fn get_parameter_count(raw: *mut FloatVst3Handle) -> i32 {
        if raw.is_null() {
            0
        } else {
            unsafe { float_vst3_get_parameter_count(raw) }
        }
    }

    pub fn get_parameter_info(
        raw: *mut FloatVst3Handle,
        index: i32,
    ) -> Option<FloatVst3ParameterInfo> {
        if raw.is_null() {
            return None;
        }
        let mut info = std::mem::MaybeUninit::<FloatVst3ParameterInfo>::uninit();
        let res = unsafe { float_vst3_get_parameter_info(raw, index, info.as_mut_ptr()) };
        if res == 1 {
            Some(unsafe { info.assume_init() })
        } else {
            None
        }
    }

    pub fn plain_to_normalized(raw: *mut FloatVst3Handle, parameter_id: u32, plain: f64) -> f64 {
        if raw.is_null() {
            plain
        } else {
            unsafe { float_vst3_plain_to_normalized(raw, parameter_id, plain) }
        }
    }

    pub fn normalized_to_plain(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        normalized: f64,
    ) -> f64 {
        if raw.is_null() {
            normalized
        } else {
            unsafe { float_vst3_normalized_to_plain(raw, parameter_id, normalized) }
        }
    }

    pub fn set_parameter_normalized(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        if unsafe { float_vst3_set_param(raw, parameter_id, value) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "set parameter failed".to_owned(),
            })
        }
    }

    pub fn restore_parameter_normalized(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        if unsafe { float_vst3_restore_param(raw, parameter_id, value) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "restore parameter failed".to_owned(),
            })
        }
    }

    pub fn restore_controller_parameter(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        // SAFETY: raw is a live processor handle while the owning processor exists.
        if unsafe { float_vst3_restore_controller_param(raw, parameter_id, value) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "restore controller parameter failed".to_owned(),
            })
        }
    }

    pub fn set_editor_event_sink(
        raw: *mut FloatVst3Handle,
        context: *mut c_void,
        callback: Option<super::EditorEventCallback>,
    ) {
        unsafe { float_vst3_set_editor_event_sink(raw, context, callback) }
    }

    pub fn process(
        raw: *mut FloatVst3Handle,
        input_left: &[f32],
        input_right: &[f32],
        output_left: &mut [f32],
        output_right: &mut [f32],
    ) -> Result<(), Vst3Error> {
        let frames = i32::try_from(input_left.len()).map_err(|_| Vst3Error::Runtime {
            reason: "block too large".to_owned(),
        })?;
        // SAFETY: slices are at least frames long and non-overlap requirements are owned by caller.
        if unsafe {
            float_vst3_process(
                raw,
                input_left.as_ptr(),
                input_right.as_ptr(),
                output_left.as_mut_ptr(),
                output_right.as_mut_ptr(),
                frames,
            )
        } == 1
        {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "process failed".to_owned(),
            })
        }
    }

    pub fn process_buses(
        raw: *mut FloatVst3Handle,
        inputs: &[super::Vst3InputBus<'_>],
        outputs: &mut [super::Vst3OutputBus<'_>],
    ) -> Result<(), Vst3Error> {
        if inputs.len() > super::MAX_AUDIO_BUSES || outputs.len() > super::MAX_AUDIO_BUSES {
            return Err(Vst3Error::UnsupportedBusLayout {
                reason: "too many audio buses",
            });
        }
        let mut frames = None;
        let mut native_inputs = [FloatVst3InputBus {
            channels: 0,
            left: ptr::null(),
            right: ptr::null(),
        }; super::MAX_AUDIO_BUSES];
        for (index, bus) in inputs.iter().enumerate() {
            if !matches!(bus.channels, 1 | 2) {
                return Err(Vst3Error::UnsupportedBusLayout {
                    reason: "only mono and stereo buses are supported",
                });
            }
            let bus_frames = bus.left.or(bus.right).map_or(0, |slice| slice.len());
            if bus.left.is_some_and(|slice| slice.len() != bus_frames)
                || bus.right.is_some_and(|slice| slice.len() != bus_frames)
            {
                return Err(Vst3Error::InvalidBuffer {
                    reason: "input channels have different frame counts",
                });
            }
            if let Some(expected) = frames {
                if expected != bus_frames {
                    return Err(Vst3Error::InvalidBuffer {
                        reason: "buses have different frame counts",
                    });
                }
            } else {
                frames = Some(bus_frames);
            }
            native_inputs[index] = FloatVst3InputBus {
                channels: bus.channels as c_int,
                left: bus.left.map_or(ptr::null(), |slice| slice.as_ptr()),
                right: bus.right.map_or(ptr::null(), |slice| slice.as_ptr()),
            };
        }
        let mut native_outputs = [FloatVst3OutputBus {
            channels: 0,
            left: ptr::null_mut(),
            right: ptr::null_mut(),
        }; super::MAX_AUDIO_BUSES];
        for (index, bus) in outputs.iter_mut().enumerate() {
            if !matches!(bus.channels, 1 | 2) {
                return Err(Vst3Error::UnsupportedBusLayout {
                    reason: "only mono and stereo buses are supported",
                });
            }
            let bus_frames = bus.left.len();
            if (bus.channels == 2 && bus.right.len() != bus_frames)
                || (bus.channels == 1 && !bus.right.is_empty())
            {
                return Err(Vst3Error::InvalidBuffer {
                    reason: "output channels have different frame counts",
                });
            }
            if let Some(expected) = frames {
                if expected != bus_frames {
                    return Err(Vst3Error::InvalidBuffer {
                        reason: "buses have different frame counts",
                    });
                }
            } else {
                frames = Some(bus_frames);
            }
            native_outputs[index] = FloatVst3OutputBus {
                channels: bus.channels as c_int,
                left: bus.left.as_mut_ptr(),
                right: if bus.channels == 2 {
                    bus.right.as_mut_ptr()
                } else {
                    ptr::null_mut()
                },
            };
        }
        let frames = i32::try_from(frames.unwrap_or(0)).map_err(|_| Vst3Error::InvalidBuffer {
            reason: "block too large",
        })?;
        let ok = unsafe {
            float_vst3_process_buses(
                raw,
                native_inputs.as_ptr(),
                inputs.len() as c_int,
                native_outputs.as_ptr(),
                outputs.len() as c_int,
                frames,
            )
        };
        if ok == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "process failed".to_owned(),
            })
        }
    }

    pub fn get_state(raw: *mut FloatVst3Handle) -> Result<Vec<u8>, Vst3Error> {
        // SAFETY: raw is a live processor handle while Vst3Processor is alive.
        let bytes = unsafe { float_vst3_get_state(raw) };
        if bytes.ptr.is_null() && bytes.len != 0 {
            return Err(Vst3Error::Runtime {
                reason: "getState allocation failed".to_owned(),
            });
        }
        let state = if bytes.len == 0 {
            Vec::new()
        } else {
            // SAFETY: the bridge returns an owned allocation with len bytes.
            unsafe { std::slice::from_raw_parts(bytes.ptr.cast::<u8>(), bytes.len) }.to_vec()
        };
        if !bytes.ptr.is_null() {
            // SAFETY: pointer was allocated by bridge and must be released through bridge.
            unsafe { float_vst3_free_bytes(bytes.ptr) };
        }
        Ok(state)
    }

    pub fn set_state(raw: *mut FloatVst3Handle, state: &[u8]) -> Result<(), Vst3Error> {
        let ptr = if state.is_empty() {
            ptr::null::<c_void>().cast::<c_uchar>()
        } else {
            state.as_ptr()
        };
        // SAFETY: state pointer is valid for len bytes for the duration of the call.
        if unsafe { float_vst3_set_state(raw, ptr, state.len()) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "setState failed".to_owned(),
            })
        }
    }

    fn state_ptr(state: &[u8]) -> *const c_uchar {
        if state.is_empty() {
            ptr::null()
        } else {
            state.as_ptr()
        }
    }

    pub fn set_component_state(raw: *mut FloatVst3Handle, state: &[u8]) -> Result<(), Vst3Error> {
        // SAFETY: state remains live for the duration of the synchronous ABI call.
        if unsafe { float_vst3_set_component_state(raw, state_ptr(state), state.len()) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "set component state failed".to_owned(),
            })
        }
    }

    pub fn set_controller_state(raw: *mut FloatVst3Handle, state: &[u8]) -> Result<(), Vst3Error> {
        // SAFETY: state remains live for the duration of the synchronous ABI call.
        if unsafe { float_vst3_set_controller_state(raw, state_ptr(state), state.len()) } == 1 {
            Ok(())
        } else {
            Err(Vst3Error::Runtime {
                reason: "set controller state failed".to_owned(),
            })
        }
    }

    pub fn create_view(raw: *mut FloatVst3Handle) -> *mut std::ffi::c_void {
        if raw.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { float_vst3_view_create(raw) }
        }
    }
}

#[cfg(not(float_vst3_sdk_bridge))]
mod ffi {
    use std::path::Path;

    use super::Vst3Error;

    #[cfg(not(test))]
    pub enum FloatVst3Handle {}

    #[cfg(test)]
    pub struct FloatVst3Handle {
        parameters: Vec<(u32, i32, f64)>,
        notes: Vec<(i32, u8, u8, u8)>,
        calls: Vec<&'static str>,
        ffi_calls: usize,
        dropped: usize,
        observed_admission: Vec<u8>,
        admission: *const super::PreparedAutomationAdmission,
        fail_next_process: bool,
        fail_next_process_buses: bool,
        fail_next_write: bool,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct FloatVst3ParameterInfo {
        pub id: u32,
        pub name: [std::os::raw::c_char; 128],
        pub title: [std::os::raw::c_char; 128],
        pub units: [std::os::raw::c_char; 128],
        pub step_count: std::os::raw::c_int,
        pub default_value: std::os::raw::c_double,
        pub flags: std::os::raw::c_int,
    }

    pub fn create(
        _path: &Path,
        _class_id: Option<&str>,
        _sample_rate: f64,
        _max_block: i32,
        _restart_flags: *mut u32,
        _process_mode: super::Vst3ProcessMode,
    ) -> Result<*mut FloatVst3Handle, Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn scan_bundle(_path: &Path) -> Result<Vec<super::Vst3ClassInfo>, Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn audio_input_bus_count(_raw: *mut FloatVst3Handle) -> i32 {
        0
    }

    pub fn event_input_bus_count(_raw: *mut FloatVst3Handle) -> i32 {
        0
    }

    pub fn audio_bus_descriptor(_raw: *mut FloatVst3Handle) -> super::Vst3BusDescriptor {
        super::Vst3BusDescriptor::default()
    }

    pub fn negotiate_bus_layout(
        _raw: *mut FloatVst3Handle,
        _input_channels: &[u32],
        _output_channels: &[u32],
    ) -> Result<(), Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn destroy(raw: *mut FloatVst3Handle) {
        #[cfg(test)]
        if !raw.is_null() {
            // SAFETY: test handles are allocated by `test_support::processor`.
            unsafe { drop(Box::from_raw(raw)) };
        }
        #[cfg(not(test))]
        let _ = raw;
    }

    pub fn latency_samples(_raw: *mut FloatVst3Handle) -> u32 {
        0
    }

    pub fn drain_processor_parameter_changes(_raw: *mut FloatVst3Handle) -> Result<u32, Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn output_parameter_change_overflow_count(_raw: *mut FloatVst3Handle) -> u64 {
        0
    }

    pub fn restart_component_result(raw: *mut FloatVst3Handle) -> bool {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("restart");
                record_test_write(handle);
                push_test_parameter(handle, 4, 0, 0.3);
            });
            true
        }
        #[cfg(not(test))]
        {
            let _ = raw;
            false
        }
    }

    pub fn set_editor_event_sink(
        _raw: *mut FloatVst3Handle,
        _context: *mut std::ffi::c_void,
        _callback: Option<super::EditorEventCallback>,
    ) {
    }

    pub fn set_parameter_normalized(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            let failed = with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("set_parameter");
                record_test_write(handle);
                push_test_parameter(handle, parameter_id, -1, value);
                std::mem::take(&mut handle.fail_next_write)
            });
            if failed {
                return Err(Vst3Error::Runtime {
                    reason: "injected fallback write failure".to_owned(),
                });
            }
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = (raw, parameter_id, value);
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn restore_parameter_normalized(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("restore_parameter");
                record_test_write(handle);
                push_test_parameter(handle, parameter_id, -2, value);
            });
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = (raw, parameter_id, value);
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn restore_controller_parameter(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("restore_controller");
                record_test_write(handle);
                push_test_parameter(handle, parameter_id, -3, value);
            });
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = (raw, parameter_id, value);
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn clear_parameter_changes(raw: *mut FloatVst3Handle) {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("clear_parameters");
                handle.parameters.clear();
            });
        }
        #[cfg(not(test))]
        let _ = raw;
    }
    pub fn add_parameter_change(
        raw: *mut FloatVst3Handle,
        parameter_id: u32,
        sample_offset: i32,
        value: f64,
    ) {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("add_parameter");
                record_test_write(handle);
                push_test_parameter(handle, parameter_id, sample_offset, value);
            });
        }
        #[cfg(not(test))]
        let _ = (raw, parameter_id, sample_offset, value);
    }
    pub fn clear_note_events(raw: *mut FloatVst3Handle) {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("clear_notes");
                handle.notes.clear();
            });
        }
        #[cfg(not(test))]
        let _ = raw;
    }
    pub fn add_midi_event(
        raw: *mut FloatVst3Handle,
        sample_offset: i32,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> bool {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("add_midi");
                record_test_write(handle);
                if status & 0xf0 == 0xb0 {
                    push_test_parameter(handle, 1, sample_offset, f64::from(data2 & 0x7f) / 127.0);
                } else {
                    handle.notes.push((sample_offset, status, data1, data2));
                }
            });
            true
        }
        #[cfg(not(test))]
        {
            let _ = (raw, sample_offset, status, data1, data2);
            false
        }
    }
    pub fn set_transport_context(
        _raw: *mut FloatVst3Handle,
        _context: &super::Vst3TransportContext,
    ) -> bool {
        false
    }
    #[cfg(test)]
    pub fn decode_midi_controller(status: u8, data1: u8, data2: u8) -> Option<(i16, f64)> {
        match status & 0xf0 {
            0xb0 => Some((i16::from(data1 & 0x7f), f64::from(data2 & 0x7f) / 127.0)),
            0xc0 => Some((130, f64::from(data1 & 0x7f) / 127.0)),
            0xd0 => Some((128, f64::from(data1 & 0x7f) / 127.0)),
            0xe0 => Some((
                129,
                f64::from(u16::from(data1 & 0x7f) | (u16::from(data2 & 0x7f) << 7)) / 16_383.0,
            )),
            _ => None,
        }
    }
    pub fn get_parameter_count(_raw: *mut FloatVst3Handle) -> i32 {
        0
    }
    pub fn get_parameter_info(
        _raw: *mut FloatVst3Handle,
        _index: i32,
    ) -> Option<FloatVst3ParameterInfo> {
        None
    }
    pub fn plain_to_normalized(_raw: *mut FloatVst3Handle, _parameter_id: u32, plain: f64) -> f64 {
        plain
    }
    pub fn normalized_to_plain(
        _raw: *mut FloatVst3Handle,
        _parameter_id: u32,
        normalized: f64,
    ) -> f64 {
        normalized
    }

    pub fn process(
        raw: *mut FloatVst3Handle,
        _input_left: &[f32],
        _input_right: &[f32],
        _output_left: &mut [f32],
        _output_right: &mut [f32],
    ) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            let failed = with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("process");
                handle.parameters.clear();
                handle.notes.clear();
                std::mem::take(&mut handle.fail_next_process)
            });
            if failed {
                return Err(Vst3Error::Runtime {
                    reason: "injected fallback process failure".to_owned(),
                });
            }
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = raw;
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn process_buses(
        raw: *mut FloatVst3Handle,
        _inputs: &[super::Vst3InputBus<'_>],
        _outputs: &mut [super::Vst3OutputBus<'_>],
    ) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            let failed = with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("process_buses");
                handle.parameters.clear();
                handle.notes.clear();
                std::mem::take(&mut handle.fail_next_process_buses)
            });
            if failed {
                return Err(Vst3Error::Runtime {
                    reason: "injected fallback bus process failure".to_owned(),
                });
            }
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = raw;
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn get_state(_raw: *mut FloatVst3Handle) -> Result<Vec<u8>, Vst3Error> {
        Err(Vst3Error::SdkUnavailable {
            reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
        })
    }

    pub fn set_state(raw: *mut FloatVst3Handle, _state: &[u8]) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("set_state");
                record_test_write(handle);
                push_test_parameter(handle, 4, 0, 0.3);
            });
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = raw;
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn set_component_state(raw: *mut FloatVst3Handle, _state: &[u8]) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("set_component_state");
                record_test_write(handle);
                push_test_parameter(handle, 4, 0, 0.3);
            });
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = raw;
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn set_controller_state(raw: *mut FloatVst3Handle, _state: &[u8]) -> Result<(), Vst3Error> {
        #[cfg(test)]
        {
            with_test_handle(raw, |handle| {
                handle.ffi_calls += 1;
                handle.calls.push("set_controller_state");
                record_test_write(handle);
                push_test_parameter(handle, 4, 0, 0.3);
            });
            Ok(())
        }
        #[cfg(not(test))]
        {
            let _ = raw;
            Err(Vst3Error::SdkUnavailable {
                reason: "float-vst3 was built without STEINBERG_VST3_SDK_DIR".to_owned(),
            })
        }
    }

    pub fn create_view(_raw: *mut FloatVst3Handle) -> *mut std::ffi::c_void {
        #[cfg(test)]
        return Box::into_raw(Box::new(0_u8)).cast();
        #[cfg(not(test))]
        std::ptr::null_mut()
    }

    pub unsafe fn float_vst3_view_destroy(view: *mut std::ffi::c_void) {
        #[cfg(test)]
        if !view.is_null() {
            // SAFETY: allocated by the fallback test create_view function.
            unsafe { drop(Box::from_raw(view.cast::<u8>())) };
        }
        #[cfg(not(test))]
        let _ = view;
    }
    pub unsafe fn float_vst3_view_get_size(
        _view: *mut std::ffi::c_void,
        _width: *mut std::os::raw::c_int,
        _height: *mut std::os::raw::c_int,
    ) -> std::os::raw::c_int {
        0
    }
    pub unsafe fn float_vst3_view_on_size(
        _view: *mut std::ffi::c_void,
        _width: std::os::raw::c_int,
        _height: std::os::raw::c_int,
    ) -> std::os::raw::c_int {
        0
    }
    pub unsafe fn float_vst3_view_can_resize(_view: *mut std::ffi::c_void) -> i32 {
        0
    }
    pub unsafe fn float_vst3_view_check_size_constraint(
        _view: *mut std::ffi::c_void,
        _width: *mut std::os::raw::c_int,
        _height: *mut std::os::raw::c_int,
    ) -> i32 {
        0
    }
    pub unsafe fn float_vst3_view_set_content_scale_factor(
        _view: *mut std::ffi::c_void,
        _factor: f32,
    ) -> i32 {
        0
    }
    pub unsafe fn float_vst3_view_attached_native(
        _view: *mut std::ffi::c_void,
        _parent: *mut std::ffi::c_void,
        _platform_type: *const std::os::raw::c_char,
    ) -> std::os::raw::c_int {
        0
    }
    pub unsafe fn float_vst3_view_removed(_view: *mut std::ffi::c_void) -> std::os::raw::c_int {
        0
    }
    pub unsafe fn float_vst3_editor_frame_create(
        _view: *mut std::ffi::c_void,
        _context: *mut std::ffi::c_void,
        _callback: Option<unsafe extern "C" fn(*mut std::ffi::c_void, i32, i32) -> i32>,
    ) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }
    pub unsafe fn float_vst3_editor_frame_deactivate(_frame: *mut std::ffi::c_void) {}
    pub unsafe fn float_vst3_editor_frame_release(_frame: *mut std::ffi::c_void) {}
    pub unsafe fn float_vst3_view_set_frame(
        _view: *mut std::ffi::c_void,
        _frame: *mut std::ffi::c_void,
    ) -> i32 {
        0
    }

    #[cfg(test)]
    fn with_test_handle<T>(
        raw: *mut FloatVst3Handle,
        f: impl FnOnce(&mut FloatVst3Handle) -> T,
    ) -> T {
        // SAFETY: test_support constructs this live handle, and each fallback test uses it serially.
        f(unsafe { &mut *raw })
    }

    #[cfg(test)]
    fn record_test_write(handle: &mut FloatVst3Handle) {
        if !handle.admission.is_null() {
            // SAFETY: test_support points to the processor owner's live admission atomic.
            handle.observed_admission.push(unsafe {
                (*handle.admission)
                    .0
                    .load(std::sync::atomic::Ordering::Acquire)
            });
        }
    }

    #[cfg(test)]
    fn push_test_parameter(handle: &mut FloatVst3Handle, id: u32, offset: i32, value: f64) {
        let id_count = handle
            .parameters
            .iter()
            .filter(|point| point.0 == id)
            .count();
        let unique_ids = handle
            .parameters
            .iter()
            .map(|point| point.0)
            .collect::<std::collections::BTreeSet<_>>();
        if id_count >= 256 || (id_count == 0 && unique_ids.len() >= 256) {
            handle.dropped += 1;
        } else {
            handle.parameters.push((id, offset, value));
        }
    }

    #[cfg(test)]
    pub mod test_support {
        use super::FloatVst3Handle;
        use super::with_test_handle;
        use crate::{PreparedAutomationAdmission, Vst3Processor, Vst3ProcessorOwner};
        use std::sync::Arc;

        pub fn processor() -> Vst3Processor {
            let admission = PreparedAutomationAdmission::new();
            let raw = Box::into_raw(Box::new(FloatVst3Handle {
                parameters: Vec::new(),
                notes: Vec::new(),
                calls: Vec::new(),
                ffi_calls: 0,
                dropped: 0,
                observed_admission: Vec::new(),
                admission: std::ptr::null(),
                fail_next_process: false,
                fail_next_process_buses: false,
                fail_next_write: false,
            }));
            let owner = Arc::new(Vst3ProcessorOwner {
                raw,
                automation_admission: admission,
            });
            with_test_handle(raw, |handle| handle.admission = &owner.automation_admission);
            Vst3Processor { owner }
        }

        #[derive(Debug, Clone, PartialEq)]
        pub struct Snapshot {
            pub parameters: Vec<(u32, i32, f64)>,
            pub notes: Vec<(i32, u8, u8, u8)>,
            pub calls: Vec<&'static str>,
            pub ffi_calls: usize,
            pub dropped: usize,
            pub observed_admission: Vec<u8>,
            pub admission: u8,
        }

        pub fn snapshot(processor: &Vst3Processor) -> Snapshot {
            // SAFETY: the processor retains its live test handle; this test reads it serially.
            unsafe {
                let handle = &*processor.owner.raw;
                Snapshot {
                    parameters: handle.parameters.clone(),
                    notes: handle.notes.clone(),
                    calls: handle.calls.clone(),
                    ffi_calls: handle.ffi_calls,
                    dropped: handle.dropped,
                    observed_admission: handle.observed_admission.clone(),
                    admission: processor
                        .owner
                        .automation_admission
                        .0
                        .load(std::sync::atomic::Ordering::Acquire),
                }
            }
        }

        pub fn fail_next_process(processor: &mut Vst3Processor, buses: bool) {
            // SAFETY: tests use each handle from one thread at a time.
            unsafe {
                if buses {
                    (*processor.owner.raw).fail_next_process_buses = true;
                } else {
                    (*processor.owner.raw).fail_next_process = true;
                }
            }
        }

        pub fn fail_next_write(processor: &mut Vst3Processor) {
            // SAFETY: tests use each handle from one thread at a time.
            unsafe { (*processor.owner.raw).fail_next_write = true };
        }

        pub fn owner_count(processor: &Vst3Processor) -> usize {
            Arc::strong_count(&processor.owner)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_module_path_selects_native_bundle_and_preserves_files() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("My.Delay.vst3");
        std::fs::create_dir(&bundle).unwrap();
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x86_64-linux",
            "aarch64" => "aarch64-linux",
            "x86" => "i386-linux",
            _ => return,
        };
        assert_eq!(
            linux_module_path(&bundle),
            bundle.join("Contents").join(arch).join("My.Delay.so")
        );
        for name in ["Legacy.vst3", "Delay.so"] {
            let file = dir.path().join(name);
            std::fs::write(&file, []).unwrap();
            assert_eq!(linux_module_path(&file), file);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_module_scans_and_creates_adelay() {
        let Some(bundle) = sdk_bundle_or_skip("ADelay", discover_adelay_bundle()) else {
            return;
        };
        let classes = scan_bundle(&bundle).unwrap();
        let delay = classes.iter().find(|c| c.name == "ADelay").unwrap();
        assert_eq!(delay.capability(), Vst3Capability::Effect);
        Vst3Processor::load(&bundle, 48_000.0, 128, std::ptr::null_mut()).unwrap();
    }

    #[cfg(float_vst3_sdk_bridge)]
    fn connection_proxy_contract(scenario: i32) {
        unsafe extern "C" {
            fn float_vst3_test_connection_proxy(scenario: i32) -> i32;
        }
        // SAFETY: the probe owns its endpoints/messages, joins its worker, and
        // releases all proxy references before returning. No pointers escape.
        assert_eq!(unsafe { float_vst3_test_connection_proxy(scenario) }, 1);
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn connection_proxy_delivers_ui_messages_synchronously_in_order() {
        connection_proxy_contract(0);
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn connection_proxy_rejects_worker_notify_without_touching_message() {
        connection_proxy_contract(1);
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn connection_proxy_disconnect_disables_both_directions_and_releases_references() {
        connection_proxy_contract(2);
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn connection_proxy_failed_connect_rolls_back_retained_reference() {
        connection_proxy_contract(3);
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn state_stream_preserves_short_final_chunk_and_eof() {
        assert!(ffi::state_stream_contract());
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn editor_frame_deactivation_releases_resize_context() {
        assert!(ffi::editor_frame_contract());
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn editor_platform_is_checked_before_native_attach() {
        unsafe extern "C" {
            fn float_vst3_test_platform_support_precedes_attach() -> std::os::raw::c_int;
        }
        // SAFETY: the bridge probe uses a local mock view and balances its interface references.
        assert_eq!(
            unsafe { float_vst3_test_platform_support_precedes_attach() },
            1
        );
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn process_setup_and_process_data_use_the_selected_mode() {
        assert!(ffi::process_mode_contract());
        assert_eq!(Vst3ProcessMode::Realtime as i32, 0);
        assert_eq!(Vst3ProcessMode::Offline as i32, 2);
    }

    #[cfg(not(float_vst3_sdk_bridge))]
    #[test]
    fn absent_compiled_bridge_reports_unavailable_even_with_bundle_path() {
        let temp = tempfile::tempdir().unwrap();
        assert!(matches!(
            scan_bundle(temp.path()),
            Err(Vst3Error::SdkUnavailable { .. })
        ));
        assert!(matches!(
            Vst3Processor::load(temp.path(), 48000.0, 128, std::ptr::null_mut()),
            Err(Vst3Error::SdkUnavailable { .. })
        ));
        for mode in [Vst3ProcessMode::Realtime, Vst3ProcessMode::Offline] {
            assert!(matches!(
                Vst3Processor::load_class_with_process_mode(
                    temp.path(),
                    None,
                    48000.0,
                    128,
                    std::ptr::null_mut(),
                    mode,
                ),
                Err(Vst3Error::SdkUnavailable { .. })
            ));
        }
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn activation_midi_mapping_reaches_realtime_and_offline_processors() {
        unsafe extern "C" {
            fn float_vst3_test_activation_midi_mapping() -> std::os::raw::c_int;
        }
        // SAFETY: The probe owns its instrument and handle for the entire call.
        assert_eq!(unsafe { float_vst3_test_activation_midi_mapping() }, 1);
    }

    #[cfg(float_vst3_sdk_bridge)]
    #[test]
    fn sdk_output_parameter_queue_preserves_pairs_and_reports_overflow() {
        unsafe extern "C" {
            fn float_vst3_test_output_parameter_queue() -> std::os::raw::c_int;
        }
        // The C++ probe uses the production publisher and atomic cursors with
        // concurrent producer/consumer threads, then fills the queue once to
        // verify that unread entries are preserved and overflow is observable.
        let result = unsafe { float_vst3_test_output_parameter_queue() };
        assert_eq!(result, 1);
    }

    #[test]
    fn rejects_non_sdk_directory() {
        let temp = tempfile::tempdir().unwrap();
        let error = Vst3Sdk::from_root(temp.path()).unwrap_err();
        assert!(matches!(error, Vst3Error::SdkUnavailable { .. }));
    }

    #[test]
    fn subcategories_classify_effects_and_instruments() {
        assert_eq!(
            Vst3Capability::from_subcategories("Fx|Delay"),
            Vst3Capability::Effect
        );
        assert_eq!(
            Vst3Capability::from_subcategories("Instrument|Synth"),
            Vst3Capability::Instrument
        );
        assert_eq!(
            Vst3Capability::from_subcategories("Fx|Instrument"),
            Vst3Capability::Instrument
        );
        assert_eq!(
            Vst3Capability::from_subcategories("Fx|MIDI"),
            Vst3Capability::MidiEffect
        );
        // A class with no sub-categories at all is still hostable as an effect.
        assert_eq!(
            Vst3Capability::from_subcategories(""),
            Vst3Capability::Effect
        );
    }

    #[test]
    fn scanning_a_bundle_reports_stable_class_ids_when_the_sdk_is_configured() {
        let Some(bundle) = sdk_bundle_or_skip("AGain", discover_again_bundle()) else {
            return;
        };
        let classes = scan_bundle(&bundle).unwrap();
        assert!(!classes.is_empty(), "AGain exports no Audio Module Class");
        for class in &classes {
            assert_eq!(class.class_id.len(), 32, "class id must be 32 hex digits");
            assert!(class.class_id.chars().all(|c| c.is_ascii_hexdigit()));
            assert!(!class.name.is_empty());
        }
        // Scanning is pure metadata: repeating it yields the same identifiers,
        // which is what makes a scanned id usable as a persisted plug-in id.
        assert_eq!(scan_bundle(&bundle).unwrap(), classes);

        let class_id = classes[0].class_id.clone();
        let processor = Vst3Processor::load_class(
            &bundle,
            Some(&class_id),
            48_000.0,
            128,
            std::ptr::null_mut(),
        )
        .unwrap();
        assert!(processor.audio_input_bus_count() > 0, "AGain is an effect");
        assert!(
            Vst3Processor::load_class(
                &bundle,
                Some("00000000000000000000000000000000"),
                48_000.0,
                128,
                std::ptr::null_mut(),
            )
            .is_err(),
            "an unknown class id must not silently load another class"
        );
    }

    #[test]
    fn instrument_retriggers_on_same_frame_release_at_each_wrap() {
        let Some(bundle) = sdk_bundle_or_skip(
            "NoteExpressionSynth",
            discover_note_expression_synth_bundle(),
        ) else {
            return;
        };
        let instrument = scan_bundle(&bundle)
            .unwrap()
            .into_iter()
            .find(|class| class.capability() == Vst3Capability::Instrument)
            .unwrap();
        let mut processor = Vst3Processor::load_class(
            &bundle,
            Some(&instrument.class_id),
            48_000.0,
            128,
            std::ptr::null_mut(),
        )
        .unwrap();
        let silence = [0.; 128];
        let mut render = |release, attack, blocks| {
            if release {
                assert!(processor.add_note_event(0, 60, 0, false).unwrap());
            }
            if attack {
                assert!(processor.add_note_event(0, 60, 110, true).unwrap());
            }
            let mut left = [0.; 128];
            let mut right = [0.; 128];
            for _ in 0..blocks {
                processor
                    .process(&silence, &silence, &mut left, &mut right)
                    .unwrap();
            }
            left.iter()
                .chain(&right)
                .fold(0.0_f32, |p, x| p.max(x.abs()))
        };
        assert!(render(false, true, 24) > 0.001);
        for lap in 1..=4 {
            assert!(render(true, true, 24) > 0.001, "silent lap {lap}");
        }
        assert_eq!(render(true, false, 512), 0.0, "stuck voice");
    }

    #[test]
    fn instrument_class_loads_without_an_audio_input_and_renders_notes() {
        let Some(bundle) = sdk_bundle_or_skip(
            "NoteExpressionSynth",
            discover_note_expression_synth_bundle(),
        ) else {
            return;
        };
        let classes = scan_bundle(&bundle).unwrap();
        let instrument = classes
            .iter()
            .find(|class| class.capability() == Vst3Capability::Instrument)
            .expect("the SDK synth example declares an Instrument sub-category");

        let mut processor = Vst3Processor::load_class(
            &bundle,
            Some(&instrument.class_id),
            48_000.0,
            128,
            std::ptr::null_mut(),
        )
        .unwrap();
        assert_eq!(
            processor.audio_input_bus_count(),
            0,
            "an instrument must load with no audio input bus"
        );

        let silence = [0.0_f32; 128];
        let mut left = [0.0_f32; 128];
        let mut right = [0.0_f32; 128];
        assert!(processor.add_note_event(0, 69, 100, true).unwrap());
        let mut audible = false;
        for _ in 0..8 {
            processor
                .process(&silence, &silence, &mut left, &mut right)
                .unwrap();
            audible |= left.iter().chain(&right).any(|sample| *sample != 0.0);
        }
        assert!(audible, "a held note produced silence");
        assert!(left.iter().chain(&right).all(|sample| sample.is_finite()));
    }

    #[test]
    fn scanning_degrades_with_a_structured_error_for_a_non_bundle_path() {
        let temp = tempfile::tempdir().unwrap();
        let error = scan_bundle(temp.path().join("missing.vst3")).unwrap_err();
        assert!(matches!(
            error,
            Vst3Error::Runtime { .. } | Vst3Error::SdkUnavailable { .. }
        ));
    }

    #[test]
    fn pitch_bend_and_cc_decode_to_vst3_midi_mapping_parameters() {
        let (pitch_controller, pitch_value) =
            ffi::decode_midi_controller(0xE0, 0x7f, 0x7f).unwrap();
        assert_eq!(pitch_controller, 129);
        assert_eq!(pitch_value, 1.0);

        let (cc_controller, cc_value) = ffi::decode_midi_controller(0xB0, 64, 127).unwrap();
        assert_eq!(cc_controller, 64);
        assert_eq!(cc_value, 1.0);

        let (pc_controller, pc_value) = ffi::decode_midi_controller(0xC0, 42, 0).unwrap();
        assert_eq!(pc_controller, 130);
        assert!((pc_value - 42.0 / 127.0).abs() < f64::EPSILON);

        let (pressure_controller, pressure_value) =
            ffi::decode_midi_controller(0xD0, 99, 0).unwrap();
        assert_eq!(pressure_controller, 128);
        assert!((pressure_value - 99.0 / 127.0).abs() < f64::EPSILON);
    }

    #[test]
    fn transport_context_defaults_and_flags() {
        let transport = Vst3TransportContext::default();
        assert_eq!(transport.tempo, 120.0);
        assert_eq!(transport.sample_rate, 48_000.0);
        assert_eq!(transport.time_sig_numerator, 4);
        assert_eq!(transport.time_sig_denominator, 4);
        assert_eq!(transport.flags, Vst3TransportContext::FLAG_VALID);
    }

    #[test]
    fn sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured() {
        let Some(bundle) = sdk_bundle_or_skip("AGain", discover_again_bundle()) else {
            return;
        };
        let mut first = Vst3Processor::load(&bundle, 48_000.0, 128, std::ptr::null_mut()).unwrap();
        first.set_parameter_normalized(0, 0.25).unwrap();
        let input = [0.5_f32; 128];
        let mut first_left = [0.0_f32; 128];
        let mut first_right = [0.0_f32; 128];
        first
            .process(&input, &input, &mut first_left, &mut first_right)
            .unwrap();
        assert!(
            first_left
                .iter()
                .all(|sample| (*sample - 0.125).abs() < 1.0e-6)
        );

        let state = first.state().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let state_ref = float_persist::store_plugin_state(temp.path(), &state).unwrap();
        let loaded = float_persist::load_plugin_state(temp.path(), &state_ref).unwrap();
        assert_eq!(loaded, state);

        let mut second = Vst3Processor::load(&bundle, 48_000.0, 128, std::ptr::null_mut()).unwrap();
        second.set_state(&loaded).unwrap();
        let mut second_left = [0.0_f32; 128];
        let mut second_right = [0.0_f32; 128];
        second.editor_host().restart_component().unwrap();
        second
            .process(&input, &input, &mut second_left, &mut second_right)
            .unwrap();
        assert_eq!(first_left, second_left);
        assert_eq!(first_right, second_right);
        second.editor_host().restart_component().unwrap();
        second
            .process(&input, &input, &mut second_left, &mut second_right)
            .unwrap();
        assert_eq!(first_left, second_left);
        assert_eq!(first_right, second_right);
    }

    #[test]
    fn sdk_backed_again_process_buses_keeps_descriptor_and_rejects_widths() {
        let Some(bundle) = sdk_bundle_or_skip("AGain", discover_again_bundle()) else {
            return;
        };
        let mut processor =
            Vst3Processor::load(&bundle, 48_000.0, 128, std::ptr::null_mut()).unwrap();
        let descriptor = processor.audio_bus_descriptor();
        assert_eq!(descriptor.inputs.len(), 1);
        assert_eq!(descriptor.outputs.len(), 1);
        assert!(descriptor.inputs[0].is_main);
        assert!(descriptor.outputs[0].is_main);
        assert!(descriptor.inputs[0].active);
        assert!(matches!(
            processor.negotiate_bus_layout(&[4], &[2]),
            Err(Vst3Error::UnsupportedBusLayout { .. })
        ));
        let input = [0.5_f32; 128];
        let mut left = [0.0_f32; 128];
        let mut right = [0.0_f32; 128];
        let input_bus = Vst3InputBus {
            channels: 2,
            left: Some(&input),
            right: Some(&input),
        };
        let output_bus = Vst3OutputBus {
            channels: 2,
            left: &mut left,
            right: &mut right,
        };
        processor
            .process_buses(std::slice::from_ref(&input_bus), &mut [output_bus])
            .unwrap();
        assert!(left.iter().chain(&right).all(|sample| sample.is_finite()));
        let latency_before_reset = processor.latency_samples();
        processor.editor_host().restart_component().unwrap();
        assert_eq!(processor.latency_samples(), latency_before_reset);
        let descriptor = processor.audio_bus_descriptor();
        assert!(descriptor.inputs[0].active);
        let output_bus = Vst3OutputBus {
            channels: 2,
            left: &mut left,
            right: &mut right,
        };
        processor
            .process_buses(std::slice::from_ref(&input_bus), &mut [output_bus])
            .unwrap();
        assert!(left.iter().chain(&right).all(|sample| sample.is_finite()));
    }

    #[test]
    fn sdk_latency_query_uses_real_get_latency_samples_when_bundle_is_configured() {
        let Some(hostchecker) = sdk_bundle_or_skip("host-checker", discover_hostchecker_bundle())
        else {
            return;
        };
        let processor =
            Vst3Processor::load(&hostchecker, 48_000.0, 128, std::ptr::null_mut()).unwrap();
        assert_eq!(processor.latency_samples(), 0);

        if let Some(adelay) = sdk_bundle_or_skip("ADelay", discover_adelay_bundle()) {
            let adelay = Vst3Processor::load(&adelay, 48_000.0, 128, std::ptr::null_mut()).unwrap();
            assert_eq!(adelay.latency_samples(), 0);
        }
    }
}

/// UI-thread scope attributing native Windows input dispatch to VST3 gestures.
///
/// Create only around an actual keyboard/pointer message dispatch, never on an
/// audio/processing thread. The guard cannot move to another thread. A vendor
/// preset restart fences callbacks from its own browser input as external state.
#[cfg(windows)]
pub struct Vst3EditorInputScope {
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(all(windows, float_vst3_sdk_bridge))]
unsafe extern "C" {
    fn float_vst3_editor_input_begin();
    fn float_vst3_editor_input_end();
}

#[cfg(windows)]
impl Vst3EditorInputScope {
    /// Enters one native UI input dispatch until this thread-bound guard drops.
    pub fn enter() -> Self {
        #[cfg(float_vst3_sdk_bridge)]
        // SAFETY: the bridge updates an atomic generation and this thread's
        // bounded dispatch depth. No pointer, allocation or blocking call is used.
        unsafe {
            float_vst3_editor_input_begin();
        }
        Self {
            _thread: std::marker::PhantomData,
        }
    }
}

#[cfg(windows)]
impl Drop for Vst3EditorInputScope {
    fn drop(&mut self) {
        #[cfg(float_vst3_sdk_bridge)]
        // SAFETY: the non-Send guard balances enter on the same UI thread.
        unsafe {
            float_vst3_editor_input_end();
        }
    }
}

#[cfg(all(test, not(float_vst3_sdk_bridge)))]
mod native_callback_degrade_tests {
    #[test]
    fn native_callbacks_reject_without_sdk_and_preserve_dimensions() {
        let (mut width, mut height) = (320, 200);
        // SAFETY: null views are explicitly accepted for rejection; dimensions
        // are valid local values. The SDK-free adapter never dereferences view.
        unsafe {
            assert_eq!(
                super::native_view_on_size(std::ptr::null_mut(), 320, 200),
                0
            );
            assert_eq!(
                super::native_view_constrain_size(std::ptr::null_mut(), &mut width, &mut height),
                0
            );
            assert_eq!(
                super::native_view_set_content_scale(std::ptr::null_mut(), 1.5),
                0
            );
        }
        assert_eq!((width, height), (320, 200));
    }
}

#[cfg(test)]
mod automation_abi_boundary_tests {
    use super::*;
    #[test]
    fn single_point_offset_must_fit_native_signed_sample_offset() {
        let start = i32::MAX as u32 + 1;
        let segment = AutomationSegment {
            parameter_id: 0,
            start,
            end: start + 1,
            from: 0.0,
            to: 1.0,
            curve: AutomationCurve::Linear,
        };
        assert!(
            prepare_automation_bounded(
                &[segment],
                &[],
                start + 1,
                &[],
                DEFAULT_AUTOMATION_CAPACITY
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod automation_alignment_regressions {
    use super::*;
    #[test]
    fn wire_subspans_require_eight_byte_alignment() {
        let mut limits = DEFAULT_AUTOMATION_CAPACITY;
        limits.alignment = 1;
        assert!(prepare_automation_bounded(&[], &[], 1, &[], limits).is_err());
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

// No-SDK wrapper regressions run in the normal Cargo unit-test target.
#[cfg(all(test, not(float_vst3_sdk_bridge)))]
mod event_curve_durability_tests;
