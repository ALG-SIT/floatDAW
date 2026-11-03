//! Master output channel routing regression tests.

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

use float_engine::{MasterOutputMapping, MasterOutputMode, map_master_output};

#[test]
fn maps_stereo_and_silences_other_channels() {
    let mut output = [9.0; 8];
    map_master_output(
        &[1.0, 2.0, 3.0, 4.0],
        &mut output,
        4,
        MasterOutputMapping {
            mode: MasterOutputMode::Stereo,
            first_channel: 2,
        },
    );
    assert_eq!(output, [0.0, 1.0, 2.0, 0.0, 0.0, 3.0, 4.0, 0.0]);
}

#[test]
fn mono_averages_and_invalid_mapping_is_silent() {
    let mut output = [9.0; 6];
    map_master_output(
        &[1.0, 3.0, -1.0, 1.0],
        &mut output,
        3,
        MasterOutputMapping {
            mode: MasterOutputMode::Mono,
            first_channel: 3,
        },
    );
    assert_eq!(output, [0.0, 0.0, 2.0, 0.0, 0.0, 0.0]);
    map_master_output(
        &[1.0, 2.0, 3.0, 4.0],
        &mut output,
        3,
        MasterOutputMapping {
            mode: MasterOutputMode::Stereo,
            first_channel: 3,
        },
    );
    assert_eq!(output, [0.0; 6]);
}

#[test]
fn invalid_channels_and_short_input_leave_silence() {
    let mut output = [9.0; 6];
    map_master_output(
        &[1.0, 2.0],
        &mut output,
        3,
        MasterOutputMapping {
            mode: MasterOutputMode::Mono,
            first_channel: 0,
        },
    );
    assert_eq!(output, [0.0; 6]);
    map_master_output(
        &[1.0, 2.0],
        &mut output,
        3,
        MasterOutputMapping {
            mode: MasterOutputMode::Mono,
            first_channel: 2,
        },
    );
    assert_eq!(output, [0.0, 1.5, 0.0, 0.0, 0.0, 0.0]);
    assert_eq!(
        MasterOutputMapping {
            mode: MasterOutputMode::Stereo,
            first_channel: u16::MAX
        }
        .required_channels(),
        None
    );
}

#[test]
fn mapping_does_not_allocate() {
    let mut output = [0.0; 8];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        map_master_output(
            &[1.0, 2.0, 3.0, 4.0],
            &mut output,
            4,
            MasterOutputMapping::default(),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
}
