//! Real retained-CLAP fixture coverage for prepared event plans.
use float_clap_host_adapter::{
    EventPlanBudget, ParameterSegment, ParameterSegmentCurve, PreparedSubspan,
    RetainedClapProcessor, RetainedParameterEvent,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct AuditAllocator;
static AUDIT: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
// SAFETY: every request is forwarded unchanged to System; counters only observe it.
unsafe impl GlobalAlloc for AuditAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if AUDIT.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if AUDIT.load(Ordering::Relaxed) {
            DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: AuditAllocator = AuditAllocator;

fn source_segments() -> [ParameterSegment; 3] {
    [
        ParameterSegment {
            parameter_id: 0,
            start_sample: 0,
            end_sample: 64,
            start_value: 0.0,
            end_value: 1.0,
            curve: ParameterSegmentCurve::Linear,
        },
        ParameterSegment {
            parameter_id: 1,
            start_sample: 0,
            end_sample: 64,
            start_value: -12.0,
            end_value: 12.0,
            curve: ParameterSegmentCurve::Power { exponent: 2.0 },
        },
        ParameterSegment {
            parameter_id: 3,
            start_sample: 16,
            end_sample: 64,
            start_value: -6.0,
            end_value: 6.0,
            curve: ParameterSegmentCurve::Step,
        },
    ]
}

// This reference is intentionally evaluated from source fields and formulas;
// it never reads PreparedParameterEvents::events().
fn reference_points(segments: &[ParameterSegment], cuts: &[usize]) -> Vec<RetainedParameterEvent> {
    let mut result = Vec::new();
    for segment in segments {
        let start = segment.start_sample as usize;
        let end = segment.end_sample as usize;
        match segment.curve {
            ParameterSegmentCurve::Step => {
                if start > 0 {
                    result.push(RetainedParameterEvent {
                        sample_offset: (start - 1) as u32,
                        parameter_id: segment.parameter_id,
                        value: segment.start_value,
                    });
                }
                result.push(RetainedParameterEvent {
                    sample_offset: start as u32,
                    parameter_id: segment.parameter_id,
                    value: segment.end_value,
                });
                for &cut in cuts.iter().filter(|&&cut| cut > start && cut < end) {
                    result.push(RetainedParameterEvent {
                        sample_offset: cut as u32,
                        parameter_id: segment.parameter_id,
                        value: segment.end_value,
                    });
                }
            }
            curve => {
                for sample in start..end {
                    let t = if end - start <= 1 {
                        0.0
                    } else {
                        (sample - start) as f64 / (end - start - 1) as f64
                    };
                    let shaped = match curve {
                        ParameterSegmentCurve::Linear => t,
                        ParameterSegmentCurve::Power { exponent } => t.powf(exponent),
                        ParameterSegmentCurve::Step => unreachable!(),
                    };
                    result.push(RetainedParameterEvent {
                        sample_offset: sample as u32,
                        parameter_id: segment.parameter_id,
                        value: segment.start_value * (1.0 - shaped) + segment.end_value * shaped,
                    });
                }
            }
        }
    }
    result.sort_by_key(|event| event.sample_offset);
    result
}

fn spans(cuts: &[usize]) -> Vec<PreparedSubspan> {
    cuts.windows(2)
        .map(|pair| PreparedSubspan {
            start_sample: pair[0] as u32,
            end_sample: pair[1] as u32,
        })
        .collect()
}

fn budget() -> EventPlanBudget {
    EventPlanBudget {
        max_records: 256,
        max_event_bytes: 256 * std::mem::size_of::<clap_sys::events::clap_event_param_value>(),
        max_subspans: 16,
        max_subspan_bytes: 16 * 64,
        max_extra_bytes: 0,
        max_total_bytes: usize::MAX,
        alignment: 64,
    }
}

#[test]
#[ignore = "requires FLOAT_SELF_CLAP_FIXTURE from this worktree's rebuilt cdylib"]
fn real_prepared_curves_match_independent_points_without_callback_allocations() {
    let path = std::env::var_os("FLOAT_SELF_CLAP_FIXTURE").expect("explicit fixture path required");
    let segments = source_segments();
    let patterns: [&[usize]; 5] = [
        &[0, 64],
        &[0, 24, 64],
        &[0, 7, 16, 24, 41, 64],
        &[0, 1, 24, 25, 49, 64],
        &[0, 63, 64],
    ];
    let input: [f32; 128] = std::array::from_fn(|i| (i as f32 * 0.1).sin() * 0.1);
    let mut cases = Vec::new();

    // Fixture loading, preparation, input copies, and explicit reference points
    // are complete before the allocator audit begins.
    for cuts in patterns {
        let processor =
            RetainedClapProcessor::load(&path, "dev.floatdaw.self-eq", 48_000, 64, 256, None, &[])
                .unwrap();
        let reference_processor =
            RetainedClapProcessor::load(&path, "dev.floatdaw.self-eq", 48_000, 64, 256, None, &[])
                .unwrap();
        let plan = processor
            .prepare_parameter_events(64, &segments, &spans(cuts), &[], budget())
            .unwrap();
        let expected = reference_points(&segments, &cuts[1..cuts.len() - 1]);
        assert_eq!(plan.events(), expected.as_slice());
        for offset in [0_u32, 23, 24, 63] {
            let t = f64::from(offset) / 63.0;
            let power = -12.0 * (1.0 - t.powf(2.0)) + 12.0 * t.powf(2.0);
            assert!(expected.iter().any(|e| e.parameter_id == 0
                && e.sample_offset == offset
                && e.value == f64::from(offset) / 63.0));
            assert!(
                expected
                    .iter()
                    .any(|e| e.parameter_id == 1 && e.sample_offset == offset && e.value == power)
            );
        }
        assert_eq!(
            expected
                .iter()
                .rev()
                .find(|e| e.parameter_id == 3 && e.sample_offset == 0)
                .map(|e| e.value),
            None
        );
        for (offset, value) in [(15, -6.0), (16, 6.0), (23, 6.0), (24, 6.0), (63, 6.0)] {
            let held_value = expected
                .iter()
                .rev()
                .find(|e| e.parameter_id == 3 && e.sample_offset <= offset)
                .map(|e| e.value);
            assert_eq!(held_value, Some(value));
        }
        assert!(processor.start_processing());
        assert!(reference_processor.start_processing());
        let whole = input;
        let whole_reference = input;
        let explicit_buffers = cuts
            .windows(2)
            .map(|pair| {
                let start = pair[0];
                let end = pair[1];
                let audio = input[start * 2..end * 2].to_vec();
                let events = expected
                    .iter()
                    .filter(|e| (start as u32..end as u32).contains(&e.sample_offset))
                    .map(|e| RetainedParameterEvent {
                        sample_offset: e.sample_offset - start as u32,
                        parameter_id: e.parameter_id,
                        value: e.value,
                    })
                    .collect::<Vec<_>>();
                (start, end, audio, events)
            })
            .collect::<Vec<_>>();
        cases.push((
            processor,
            reference_processor,
            plan,
            whole,
            whole_reference,
            explicit_buffers,
        ));
    }

    ALLOCATIONS.store(0, Ordering::Relaxed);
    DEALLOCATIONS.store(0, Ordering::Relaxed);
    AUDIT.store(true, Ordering::SeqCst);
    for (processor, reference_processor, plan, whole, whole_reference, explicit_buffers) in
        &mut cases
    {
        assert!(processor.process_prepared(whole, plan, &[]).unwrap());
        for (start, end, audio, events) in explicit_buffers {
            assert!(
                reference_processor
                    .process_stereo_in_place_checked(audio, events, &[])
                    .unwrap()
            );
            whole_reference[*start * 2..*end * 2].copy_from_slice(audio);
        }
    }
    AUDIT.store(false, Ordering::SeqCst);
    assert_eq!(ALLOCATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(DEALLOCATIONS.load(Ordering::Relaxed), 0);
    for (_, _, _, whole, whole_reference, _) in cases {
        assert_eq!(whole, whole_reference);
        assert!(whole.iter().all(|sample| sample.is_finite()));
        assert!(whole.iter().any(|sample| *sample != 0.0));
    }
}
