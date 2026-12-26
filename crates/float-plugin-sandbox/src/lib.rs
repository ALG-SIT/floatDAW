//! Process-isolated foreign plug-in sandbox control and RT bridge primitives.
//!
//! The Phase 4 deterministic test tenant is a stereo gain plus fixed-delay
//! processor running in a child process. Host and child exchange fixed-size
//! audio blocks through a locked memory mapping.

#![deny(missing_docs)]

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(any(feature = "vst3-child", feature = "au-child"))]
use std::pin::Pin;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod audio_wait;
mod clap_child;
#[cfg(feature = "clap-child")]
pub use clap_child::run_clap_audio_child_with_options;
#[cfg(all(test, feature = "clap-child"))]
#[path = "../../float-clap-host-adapter/tests/fixtures/support.rs"]
mod clap_fixture;
mod editor_stacking;
#[cfg(test)]
mod offline_reset_tests;
pub mod protocol_v2;
#[cfg(test)]
mod protocol_v2_tests;
#[cfg(test)]
#[path = "recovery_acceptance_tests.rs"]
mod recovery_acceptance_tests;
#[cfg(test)]
mod wait_tests;
mod wake_fanout;

/// Flushes pending sandbox notifications once after a host audio callback.
///
/// Publication itself never wakes a child. This nonblocking, allocation-free
/// boundary makes at most one process-local wake, independent of child count.
/// Hosts without an explicit boundary retain the fan-out timer backstop.
pub fn flush_audio_wakes() {
    wake_fanout::flush();
}

/// Whether this platform provides scoped native editor capture and input.
/// Other hosting, parameter editing and VST3 preset operations remain independent.
pub fn editor_computer_use_supported() -> bool {
    native_editor::NativeEditor::computer_use_supported()
}

mod editor_bar;
pub use editor_bar::{BarAction, BarPreset, BarRequest, EditorBar};
mod native_computer;
mod native_editor;
pub use native_computer::PluginEditorInput;
pub mod process_activity;
mod stale_transport;

#[cfg(windows)]
struct AudioWorkerScheduling {
    mmcss_handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl AudioWorkerScheduling {
    fn enter_pro_audio(_transport: &SandboxTransport) -> Option<Self> {
        Self::enter_mmcss()
    }

    fn enter_mmcss() -> Option<Self> {
        use windows_sys::Win32::System::Threading::{
            AVRT_PRIORITY_HIGH, AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
            AvSetMmThreadPriority,
        };

        const PRO_AUDIO: [u16; 10] = [80, 114, 111, 32, 65, 117, 100, 105, 111, 0];
        let mut task_index = 0_u32;
        // SAFETY: `PRO_AUDIO` is a static NUL-terminated UTF-16 string and
        // `task_index` is a valid out pointer. The returned handle belongs to
        // this worker thread and is released by `Drop` on the same thread.
        let handle = unsafe {
            AvSetMmThreadCharacteristicsW(PRO_AUDIO.as_ptr(), std::ptr::addr_of_mut!(task_index))
        };
        if handle.is_null() {
            return None;
        }
        // SAFETY: `handle` was returned for the current thread immediately
        // above and remains valid until it is reverted.
        if unsafe { AvSetMmThreadPriority(handle, AVRT_PRIORITY_HIGH) } == 0 {
            // SAFETY: the unsuccessful priority request does not consume the
            // characteristics handle, so this balances the successful opt-in.
            let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
            return None;
        }
        Some(Self {
            mmcss_handle: handle,
        })
    }
}

#[cfg(windows)]
impl Drop for AudioWorkerScheduling {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::AvRevertMmThreadCharacteristics;

        // SAFETY: this guard is created, held, and dropped by one processing
        // worker; the handle is non-null and has not previously been reverted.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.mmcss_handle) };
    }
}

#[cfg(target_os = "macos")]
struct AudioWorkerScheduling {
    _guard: MacTimeConstraintGuard,
}

#[cfg(not(any(windows, target_os = "macos")))]
struct AudioWorkerScheduling;

#[cfg(target_os = "macos")]
impl AudioWorkerScheduling {
    fn enter_pro_audio(transport: &SandboxTransport) -> Option<Self> {
        let period = transport.worker_period_ns();
        // Reserve only 1/8 period (at least the kernel's 50 us minimum),
        // rather than claiming half a callback for every one of many children.
        // Completion may use the whole period; preemptible=true in the adapter.
        let policy = MacTimeConstraint {
            period_ns: period,
            computation_ns: (period / 8).max(50_000),
            constraint_ns: period,
        };
        let application = request_macos_worker_time_constraint(policy);
        if application.status != MacTimeConstraintStatus::Applied {
            // Dropping a successful-but-unverified guard restores standard policy.
            return None;
        }
        application.guard.map(|guard| Self { _guard: guard })
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
impl AudioWorkerScheduling {
    fn enter_pro_audio(_transport: &SandboxTransport) -> Option<Self> {
        None
    }
}

/// Initializes the helper's AppKit policy before a vendor plug-in is loaded.
///
/// The child binary calls this at process entry so plug-in code never makes the
/// sandbox appear as a regular Dock application.
pub fn initialize_plugin_host_app() {
    native_editor::NativeEditor::prepare_appkit();
}

/// Thread-bound macOS pthread QoS adapter and native diagnostics.
#[cfg(target_os = "macos")]
#[path = "platform_scheduling/macos.rs"]
pub mod platform_scheduling_macos;

#[cfg(target_os = "macos")]
pub use platform_scheduling_macos::{
    ApiStatus as MacQosApiStatus, FailureReason as MacQosFailureReason, MacQosGuard,
    QosApplication as MacQosApplication, QosReadback as MacQosReadback, QosReport as MacQosReport,
    RequestedQos as MacRequestedQos, RestoreFailure as MacQosRestoreFailure,
    RestoreStatus as MacQosRestoreStatus, read_current_thread as read_macos_thread_qos,
    request_current_thread as request_macos_worker_qos,
};

/// Thread-bound macOS Mach time-constraint (real-time) policy for DSP workers.
#[cfg(target_os = "macos")]
#[path = "platform_scheduling/macos_time_constraint.rs"]
pub mod platform_scheduling_macos_time_constraint;

#[cfg(target_os = "macos")]
pub use platform_scheduling_macos_time_constraint::{
    MacTimeConstraintGuard, TimeConstraint as MacTimeConstraint,
    TimeConstraintApplication as MacTimeConstraintApplication,
    TimeConstraintRestoreFailure as MacTimeConstraintRestoreFailure,
    TimeConstraintStatus as MacTimeConstraintStatus,
    current_thread_is_time_constrained as macos_thread_is_time_constrained,
    request_current_thread as request_macos_worker_time_constraint,
};

use memmap2::{MmapMut, MmapOptions};
use thiserror::Error;

/// Fixed processing quantum used by the sandbox bridge.
pub const DEFAULT_SANDBOX_BLOCK_FRAMES: usize = 128;
/// Maximum block size supported by the sandbox shared-memory transport.
pub const MAX_SANDBOX_BLOCK_FRAMES: usize = 1024;
/// Number of fixed blocks in the shared-memory ring.
pub const SANDBOX_RING_BLOCKS: usize = 8;
const QUIESCE_WATERMARK_UNSET: u64 = u64::MAX;
/// Fixed cross-process transport latency used to make jitter PDC deterministic.
pub const SANDBOX_TRANSPORT_LATENCY_BLOCKS: u32 = 1;

const CHANNELS: usize = 2;
/// Maximum number of fixed audio buses carried by one sandbox mapping.
pub const MAX_AUDIO_BUSES: usize = 16;
const MAX_BUS_CHANNELS: usize = 2;
const BLOCK_SAMPLES: usize = MAX_SANDBOX_BLOCK_FRAMES * CHANNELS;
const MAX_SANDBOX_LATENCY_SAMPLES: usize = 4_096;
const HEADER_U64: usize = 8;
const INPUT_BASE: usize = 64;
const RING_SAMPLES: usize = SANDBOX_RING_BLOCKS * BLOCK_SAMPLES;
const OUTPUT_BASE: usize = INPUT_BASE + RING_SAMPLES * std::mem::size_of::<AtomicU32>();
const AUDIO_MAP_LEN: usize = OUTPUT_BASE + RING_SAMPLES * std::mem::size_of::<AtomicU32>();

const RESTART_COMPONENT_FLAGS: usize = 48;
// Component-handler restart requests are raised by the VST3 worker-side SDK
// callback. The worker acknowledges `RESTART_PAUSE_REQUEST` before the child
// main thread invokes the SDK lifecycle cycle, then clears it to resume audio.
//
// The same word carries the plug-in's `Vst::RestartFlags`, which occupy the low
// bits (kParamTitlesChanged = 1 << 4, kMidiCCAssignmentChanged = 1 << 5, ...).
// Host control bits therefore live in the top bits; the SDK callback masks the
// plug-in's value to `VST3_RESTART_PLUGIN_MASK` so it can never raise them.
// Sharing bits 4 and 5 used to park the worker forever whenever Kontakt 8
// renamed its parameters after loading an instrument.
const RESTART_PAUSE_REQUEST: u32 = 1 << 30;
const RESTART_PAUSED: u32 = 1 << 31;
/// Bits a plug-in may set through `IComponentHandler::restartComponent`.
const VST3_RESTART_PLUGIN_MASK: u32 = 0xffff;
const _: () = assert!(RESTART_PAUSE_REQUEST & VST3_RESTART_PLUGIN_MASK == 0);
const _: () = assert!(RESTART_PAUSED & VST3_RESTART_PLUGIN_MASK == 0);
static SANDBOX_DIAGNOSTICS_ENABLED: OnceLock<bool> = OnceLock::new();
static NEXT_SANDBOX_DIAGNOSTIC_ID: AtomicU64 = AtomicU64::new(1);
const LATENCY_CLAMPED: usize = 52;
const RAW_LATENCY_SAMPLES: usize = 56;

/// Maximum parameter changes recorded per block.
pub const MAX_BLOCK_PARAM_EVENTS: usize = 256;
const PARAM_EVENT_SIZE: usize = 16; // parameter_id (4) + sample_offset (4) + value (8)
const PARAM_EVENTS_COUNT_BASE: usize = AUDIO_MAP_LEN;
const PARAM_EVENTS_DATA_BASE: usize =
    PARAM_EVENTS_COUNT_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU32>();
const NOTE_EVENTS_COUNT_BASE: usize =
    PARAM_EVENTS_DATA_BASE + SANDBOX_RING_BLOCKS * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE;
const NOTE_EVENT_SIZE: usize = 12;

/// Generated MIDI routing capability of the isolated plugin host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GeneratedMidiRouting {
    /// Plugin output events are not routed to downstream plugin inputs.
    Unsupported,
}
const NOTE_EVENTS_DATA_BASE: usize =
    NOTE_EVENTS_COUNT_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU32>();
/// Fixed-capacity event ring for native editor callbacks.
pub const MAX_EDITOR_EVENTS: usize = 128;
const EDITOR_EVENT_SEQUENCE: usize =
    NOTE_EVENTS_DATA_BASE + SANDBOX_RING_BLOCKS * MAX_BLOCK_PARAM_EVENTS * NOTE_EVENT_SIZE;
const EDITOR_EVENT_SIZE: usize = 32; // sequence + kind/id + value + gesture id
const EDITOR_EVENTS_DATA_BASE: usize = EDITOR_EVENT_SEQUENCE + std::mem::size_of::<AtomicU64>();
const LEGACY_MAP_LEN: usize = EDITOR_EVENTS_DATA_BASE + MAX_EDITOR_EVENTS * EDITOR_EVENT_SIZE;
const BUS_HEADER_BASE: usize = LEGACY_MAP_LEN;
const BUS_FRAME_COUNTS_BASE: usize = BUS_HEADER_BASE + 16;
const BUS_DESCRIPTOR_BASE: usize =
    BUS_FRAME_COUNTS_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU32>();
const BUS_DESCRIPTOR_SIZE: usize = 32;
const BUS_RING_SAMPLES: usize = SANDBOX_RING_BLOCKS * MAX_SANDBOX_BLOCK_FRAMES * MAX_BUS_CHANNELS;
// Both descriptor directions precede every audio plane.
const BUS_INPUT_BASE: usize = BUS_DESCRIPTOR_BASE + 2 * MAX_AUDIO_BUSES * BUS_DESCRIPTOR_SIZE;
const BUS_OUTPUT_BASE: usize = BUS_INPUT_BASE + MAX_AUDIO_BUSES * BUS_RING_SAMPLES * 4;
/// Size in bytes of one transport info block.
pub const TRANSPORT_INFO_SIZE: usize = 88;
const TRANSPORT_DATA_BASE: usize = BUS_OUTPUT_BASE + MAX_AUDIO_BUSES * BUS_RING_SAMPLES * 4;
// Per-slot input generation tags. Zero means "being rewritten"; otherwise the
// slot holds the parameter/note events of exactly that input sequence. Children
// validate the tag before and after copying events, like the output ring.
const INPUT_GENERATION_BASE: usize =
    TRANSPORT_DATA_BASE + SANDBOX_RING_BLOCKS * TRANSPORT_INFO_SIZE;
const INPUT_CONTEXT_BASE: usize =
    INPUT_GENERATION_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU64>();
const INPUT_STREAM_EPOCH_BASE: usize = INPUT_CONTEXT_BASE;
const INPUT_RENDER_START_BASE: usize =
    INPUT_STREAM_EPOCH_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU64>();
const INPUT_TRANSPORT_EPOCH_BASE: usize = INPUT_RENDER_START_BASE + SANDBOX_RING_BLOCKS * 8;
const INPUT_PLAN_REVISION_BASE: usize = INPUT_TRANSPORT_EPOCH_BASE + SANDBOX_RING_BLOCKS * 8;
const INPUT_STATE_EPOCH_BASE: usize = INPUT_PLAN_REVISION_BASE + SANDBOX_RING_BLOCKS * 8;
const INPUT_DELIVERY_RENDER_BASE: usize = INPUT_STATE_EPOCH_BASE + SANDBOX_RING_BLOCKS * 8;
const INPUT_EVENT_STATS_BASE: usize = INPUT_DELIVERY_RENDER_BASE + SANDBOX_RING_BLOCKS * 8;
const INPUT_STAT_RECOVERED_BLOCKS: usize = 0;
const INPUT_STAT_LOST_BLOCKS: usize = 1;
const INPUT_STAT_DROPPED_EVENTS: usize = 2;
const INPUT_STAT_FORCED_RELEASES: usize = 3;
const INPUT_EVENT_STAT_COUNT: usize = 4;
const EDITOR_PROTECTED_SEQUENCE: usize =
    INPUT_EVENT_STATS_BASE + INPUT_EVENT_STAT_COUNT * std::mem::size_of::<AtomicU64>();
const EDITOR_VENDOR_SEQUENCE: usize = EDITOR_PROTECTED_SEQUENCE + 8;
const EDITOR_ACTIVE_GESTURES: usize = EDITOR_VENDOR_SEQUENCE + 8;
/// Space presses captured by the native editor window (child adds, host takes a bounded amount).
/// Deliberately outside the gesture ring: it carries no parameter state and must never make a
/// capture uncertain or look like an unrecognized event.
const EDITOR_TRANSPORT_TOGGLES: usize = EDITOR_ACTIVE_GESTURES + 8;
const EPOCH_BARRIER_SEQUENCE: usize = EDITOR_TRANSPORT_TOGGLES + 8;
// One CAS word combines the barrier bit and active publication count. This
// avoids the two-atomic Dekker protocol, which is not safe with Acquire/Release
// on weakly ordered targets such as AArch64.
const EPOCH_GATE: usize = EPOCH_BARRIER_SEQUENCE + 8;
const EPOCH_GATE_BARRIER: u32 = 1 << 31;
const EPOCH_GATE_USERS: u32 = !EPOCH_GATE_BARRIER;
const INPUT_SLOT_OWNERS_BASE: usize = EPOCH_GATE + 4;
const EPOCH_RESET_REQUEST: usize = (INPUT_SLOT_OWNERS_BASE + SANDBOX_RING_BLOCKS * 4 + 7) & !7;
const EPOCH_ACCEPTED_VALID: usize = EPOCH_RESET_REQUEST + 4;
const EPOCH_RESET_TARGET: usize = EPOCH_RESET_REQUEST + 8;
const EPOCH_ACCEPTED_TARGET: usize = EPOCH_RESET_REQUEST + 16;
const INPUT_RELEASE_ALL_PENDING: usize = EPOCH_RESET_REQUEST + 24;
const PARAMETER_DOMAIN_KIND: usize = INPUT_RELEASE_ALL_PENDING + 4;
const AU_PARAMETER_DOMAIN_COUNT: usize = PARAMETER_DOMAIN_KIND + 4;
const AU_PARAMETER_DOMAINS_BASE: usize = (AU_PARAMETER_DOMAIN_COUNT + 4 + 7) & !7;
const AU_PARAMETER_DOMAIN_CAPACITY: usize = 4096;
// Sticky, mapping/session-bound evidence that accepted parameter controls were
// retired without a DSP receipt. Included in the negotiated control envelope.
const UNCERTAIN_PARAMETER_SEQUENCE: usize =
    AU_PARAMETER_DOMAINS_BASE + AU_PARAMETER_DOMAIN_CAPACITY * 24;
// Per-slot provenance: 1 = replayable generated lane, 2 = manual control.
// Zero (including old/direct test writes) remains conservatively manual.
const PARAMETER_ORIGINS_BASE: usize = UNCERTAIN_PARAMETER_SEQUENCE + 8;
const MAP_LEN: usize = PARAMETER_ORIGINS_BASE + SANDBOX_RING_BLOCKS * 4;
const OUTPUT_HEADERS_BASE: usize = (MAP_LEN + 127) & !127;
const OUTPUT_HEADERS_BYTES: usize = SANDBOX_RING_BLOCKS * protocol_v2::HEADER_BYTES;
const V2_HEADERS_BASE: usize = OUTPUT_HEADERS_BASE + OUTPUT_HEADERS_BYTES;
const V2_HEADER_BYTES: usize = protocol_v2::HEADER_BYTES;
const V2_BUS_RECORDS_BASE: usize = V2_HEADERS_BASE + SANDBOX_RING_BLOCKS * V2_HEADER_BYTES;
const V2_BUS_RECORD_BYTES: usize = MAX_AUDIO_BUSES * 2 * 32;
const V2_EVENT_RECORDS_BASE: usize =
    V2_BUS_RECORDS_BASE + SANDBOX_RING_BLOCKS * V2_BUS_RECORD_BYTES;
const V2_EVENT_CAPACITY: usize = MAX_BLOCK_PARAM_EVENTS * 2;
const V2_EVENT_RECORD_BYTES: usize = V2_EVENT_CAPACITY * 40;
const V2_EVENT_EXTRA_BYTES: usize = V2_EVENT_CAPACITY * 4;
const V2_EVENT_EXTRA_BASE: usize =
    V2_EVENT_RECORDS_BASE + SANDBOX_RING_BLOCKS * V2_EVENT_RECORD_BYTES;
const V2_SUBSPAN_BASE: usize = V2_EVENT_EXTRA_BASE + SANDBOX_RING_BLOCKS * V2_EVENT_EXTRA_BYTES;
const V2_SUBSPAN_CAPACITY: usize = 16;
const V2_SUBSPAN_RECORD_BYTES: usize = 64;
const V2_SUBSPAN_BYTES: usize = V2_SUBSPAN_CAPACITY * V2_SUBSPAN_RECORD_BYTES;
const V2_AUDIO_BASE: usize = V2_SUBSPAN_BASE + SANDBOX_RING_BLOCKS * V2_SUBSPAN_BYTES;
const V2_BUS_AUDIO_BYTES: usize = MAX_SANDBOX_BLOCK_FRAMES * MAX_BUS_CHANNELS * 4;
const V2_AUDIO_SLOT_BYTES: usize = MAX_AUDIO_BUSES * V2_BUS_AUDIO_BYTES * 2;
// Dedicated cache-line-aligned doorbell region; no legacy offsets change.
const DOORBELL_BASE: usize = (V2_AUDIO_BASE + SANDBOX_RING_BLOCKS * V2_AUDIO_SLOT_BYTES + 63) & !63;
const WAITER_OFFSET: usize = DOORBELL_BASE + 4;
// Reserved doorbell word, initially zero. Either primary mapping can report failure.
#[cfg(target_os = "linux")]
const UNLOCKED_OFFSET: usize = DOORBELL_BASE + 40;
const MAPPED_LEN: usize = DOORBELL_BASE + 64;

fn v2_header_offset(block: usize) -> usize {
    V2_HEADERS_BASE + block * V2_HEADER_BYTES
}
fn v2_bus_record_offset(block: usize, output: bool, bus: usize) -> usize {
    V2_BUS_RECORDS_BASE
        + block * V2_BUS_RECORD_BYTES
        + (usize::from(output) * MAX_AUDIO_BUSES + bus) * 32
}
fn v2_event_record_offset(block: usize, index: usize) -> usize {
    V2_EVENT_RECORDS_BASE + block * V2_EVENT_RECORD_BYTES + index * 40
}
fn v2_event_extra_offset(block: usize) -> usize {
    V2_EVENT_EXTRA_BASE + block * V2_EVENT_EXTRA_BYTES
}
fn v2_subspan_offset(block: usize) -> usize {
    V2_SUBSPAN_BASE + block * V2_SUBSPAN_BYTES
}
fn v2_subspan_record_offset(block: usize, index: usize) -> usize {
    v2_subspan_offset(block) + index * V2_SUBSPAN_RECORD_BYTES
}

fn valid_subspan_packet(frames: usize, records: &[protocol_v2::SubspanRecord]) -> bool {
    let Ok(total_frames) = u32::try_from(frames) else {
        return false;
    };
    if total_frames == 0 || records.is_empty() || records.len() > V2_SUBSPAN_CAPACITY {
        return false;
    }
    let mut cursor = 0_u32;
    for record in records {
        if record.frame_offset != cursor
            || record.frames == 0
            || record.context_validity != 1
            || record.signature_numerator == 0
            || record.signature_denominator == 0
            || record.signature_numerator > i32::MAX as u32
            || record.signature_denominator > i32::MAX as u32
            || record.transport_flags
                & !(TRANSPORT_FLAG_PLAYING
                    | TRANSPORT_FLAG_RECORDING
                    | TRANSPORT_FLAG_CYCLING
                    | TRANSPORT_FLAG_VALID)
                != 0
            || !f64::from_bits(record.beat_f64_bits).is_finite()
            || !f64::from_bits(record.tempo_f64_bits).is_finite()
            || f64::from_bits(record.tempo_f64_bits) <= 0.0
            || record
                .content_start
                .checked_add(i64::from(record.frames))
                .is_none()
        {
            return false;
        }
        let Some(end) = cursor.checked_add(record.frames) else {
            return false;
        };
        cursor = end;
    }
    cursor == total_frames
}

fn deterministic_subspan_gain(span: protocol_v2::SubspanRecord) -> f32 {
    let tempo = f64::from_bits(span.tempo_f64_bits) / 120.0;
    let signature =
        f64::from(span.signature_numerator) / 4.0 * 4.0 / f64::from(span.signature_denominator);
    let loop_factor = 1.0 + span.loop_iteration as f64 * 0.1;
    let playing_factor = if span.transport_flags & TRANSPORT_FLAG_PLAYING != 0 {
        1.0
    } else {
        0.5
    };
    let cycle_factor = if span.transport_flags & TRANSPORT_FLAG_CYCLING != 0 {
        0.75
    } else {
        1.0
    };
    (tempo * signature * loop_factor * playing_factor * cycle_factor) as f32
}

fn valid_header_delivery(header: &protocol_v2::Header) -> bool {
    u64::from(header.frames)
        .checked_mul(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS))
        .and_then(|latency| header.input_render_start.checked_add(latency))
        == Some(header.delivery_render_start)
}

fn valid_output_header(header: &protocol_v2::Header, sequence: u64, session_id: u64) -> bool {
    header.layout_id == 1
        && header.flags == 0
        && header.event_count == 0
        && header.bus_count <= MAX_AUDIO_BUSES as u32
        && header.subspan_count > 0
        && header.subspan_count as usize <= V2_SUBSPAN_CAPACITY
        && header.payload_bytes as usize <= V2_AUDIO_SLOT_BYTES / 2
        && header.request_id == sequence
        && header.session_id == session_id
        && header.stream_epoch != 0
        && header.frames > 0
        && header.frames <= MAX_SANDBOX_BLOCK_FRAMES as u32
        && matches!(header.status, 0 | 2)
        && valid_header_delivery(header)
}

fn rebased_subspan_event_offset(
    sample_offset: usize,
    span: protocol_v2::SubspanRecord,
) -> Option<usize> {
    let start = span.frame_offset as usize;
    let end = start.checked_add(span.frames as usize)?;
    if (start..end).contains(&sample_offset) {
        sample_offset.checked_sub(start)
    } else {
        None
    }
}

#[cfg(any(test, feature = "vst3-child", feature = "au-child"))]
fn native_span_channel(samples: &[f32], start: usize, end: usize) -> &[f32] {
    if samples.is_empty() {
        samples
    } else {
        &samples[start..end]
    }
}

#[cfg(any(test, feature = "vst3-child", feature = "au-child"))]
fn native_span_channel_mut(samples: &mut [f32], start: usize, end: usize) -> &mut [f32] {
    if samples.is_empty() {
        samples
    } else {
        &mut samples[start..end]
    }
}
fn v2_bus_audio_offset(block: usize, output: bool, bus: usize) -> usize {
    V2_AUDIO_BASE
        + block * V2_AUDIO_SLOT_BYTES
        + (usize::from(output) * MAX_AUDIO_BUSES + bus) * V2_BUS_AUDIO_BYTES
}
const _: () = assert!(INPUT_GENERATION_BASE.is_multiple_of(std::mem::align_of::<AtomicU64>()));
/// Oldest skipped input generation a child can still recover, relative to the
/// latest one. Publishing sequence `s` invalidates the slot of `s - 7` (the
/// slot `s + 1` reuses), so `latest - 6` is the oldest slot that can be intact.
const INPUT_CATCH_UP_WINDOW: u64 = SANDBOX_RING_BLOCKS as u64 - 2;

// The transport-info seqlock occupies bytes 52..56 of each transport-info slot. The
// final aligned u64 (bytes 56..64) tags the audio payload generation written
// for that ring slot. Transport-info writes intentionally leave it untouched.
const OUTPUT_BLOCK_SEQUENCE_OFFSET: usize = 56;
const _: () = assert!(
    (TRANSPORT_DATA_BASE + OUTPUT_BLOCK_SEQUENCE_OFFSET)
        .is_multiple_of(std::mem::align_of::<AtomicU64>())
);

fn bus_descriptor_offset(direction: SandboxBusDirection, index: usize) -> usize {
    BUS_DESCRIPTOR_BASE + ((direction as usize - 1) * MAX_AUDIO_BUSES + index) * BUS_DESCRIPTOR_SIZE
}
const fn output_header_offset(block: usize) -> usize {
    OUTPUT_HEADERS_BASE + block * protocol_v2::HEADER_BYTES
}

unsafe extern "C" {
    fn float_audio_ipc_v2_owner_load(word: *const u32) -> u32;
    fn float_audio_ipc_v2_owner_cas(word: *mut u32, expected: u32, desired: u32) -> bool;
    fn float_audio_ipc_v2_owner_store(word: *mut u32, value: u32);
}

fn mmap_owner_load(mapping: &MmapMut) -> u32 {
    // SAFETY: the mapping contains an aligned, four-byte owner word and remains
    // alive for the duration of the acquire load.
    unsafe { float_audio_ipc_v2_owner_load(mapping.as_ptr().cast()) }
}

fn mmap_owner_store(mapping: &MmapMut, owner: protocol_v2::SlotOwner) {
    // SAFETY: the mapping contains an aligned, four-byte owner word. The gate
    // mapping is separate from the audio transport and has one coordinator.
    unsafe { float_audio_ipc_v2_owner_store(mapping.as_ptr().cast_mut().cast(), owner as u32) }
}

const INPUT_SEQUENCE: usize = 0;
const OUTPUT_SEQUENCE: usize = 8;
const INPUT_FRAMES: usize = 16;
const HEALTH: usize = 20;
const CHILD_DELAY_SAMPLES: usize = 24;
const HEARTBEAT_SEQUENCE: usize = 32;
const RECOVERY_RUNNING: usize = 0;
const RECOVERY_REQUESTED: usize = 1;
const RECOVERY_DRAINING: usize = 2;
const RECOVERY_AWAITING_ACK: usize = 3;
const RECOVERY_ARMED: usize = 4;
const RECOVERY_AWAITING_RECEIPT: usize = 5;
const RECOVERY_FAILED: usize = 6;
const ACTIVATION_CLOSED: usize = 1;
const RECOVERY_CLOSED: usize = 2;
const ADMITTED_SHIFT: usize = 2;
const ADMITTED_ONE: usize = 1 << ADMITTED_SHIFT;

struct StrictReceiptCertificate {
    sequence: AtomicU64,
    session: AtomicU64,
    stream: AtomicU64,
    transport: AtomicU64,
    plan: AtomicU64,
    state: AtomicU64,
    render_start: AtomicU64,
    delivery_start: AtomicU64,
    frames: AtomicU64,
    status: AtomicU64,
    layout: AtomicU64,
}

impl StrictReceiptCertificate {
    fn new() -> Self {
        Self {
            sequence: AtomicU64::new(0),
            session: AtomicU64::new(0),
            stream: AtomicU64::new(0),
            transport: AtomicU64::new(0),
            plan: AtomicU64::new(0),
            state: AtomicU64::new(0),
            render_start: AtomicU64::new(0),
            delivery_start: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            status: AtomicU64::new(0),
            layout: AtomicU64::new(0),
        }
    }

    fn store(&self, header: &protocol_v2::Header) {
        self.session.store(header.session_id, Ordering::Relaxed);
        self.stream.store(header.stream_epoch, Ordering::Relaxed);
        self.transport
            .store(header.transport_epoch, Ordering::Relaxed);
        self.plan.store(header.plan_revision, Ordering::Relaxed);
        self.state.store(header.state_epoch, Ordering::Relaxed);
        self.render_start
            .store(header.input_render_start, Ordering::Relaxed);
        self.delivery_start
            .store(header.delivery_render_start, Ordering::Relaxed);
        self.frames
            .store(u64::from(header.frames), Ordering::Relaxed);
        self.status
            .store(u64::from(header.status), Ordering::Relaxed);
        self.layout.store(header.layout_id, Ordering::Relaxed);
        self.sequence.store(header.request_id, Ordering::Release);
    }

    fn matches(&self, sequence: u64, input: &protocol_v2::Header) -> bool {
        self.sequence.load(Ordering::Acquire) == sequence
            && self.session.load(Ordering::Relaxed) == input.session_id
            && self.stream.load(Ordering::Relaxed) == input.stream_epoch
            && self.transport.load(Ordering::Relaxed) == input.transport_epoch
            && self.plan.load(Ordering::Relaxed) == input.plan_revision
            && self.state.load(Ordering::Relaxed) == input.state_epoch
            && self.render_start.load(Ordering::Relaxed) == input.input_render_start
            && self.delivery_start.load(Ordering::Relaxed) == input.delivery_render_start
            && self.frames.load(Ordering::Relaxed) == u64::from(input.frames)
            && matches!(self.status.load(Ordering::Relaxed), 0 | 2)
            && self.layout.load(Ordering::Relaxed) == input.layout_id
    }
}
static NEXT_TRANSPORT_ID: AtomicUsize = AtomicUsize::new(1);
#[cfg(windows)]
static WINDOWS_WORKING_SET_LOCK: Mutex<()> = Mutex::new(());
const GAIN_BITS: usize = 40;
const DETERMINISTIC_GAIN_TENANT: &str = "builtin-test:dev.floatdaw.sandbox-gain";
const DETERMINISTIC_MULTIBUS_TENANT: &str = "builtin-test:dev.floatdaw.sandbox-multibus";
static QUIESCENCE_TEST_GATE_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static QUIESCENCE_TEST_GATE_PATHS: OnceLock<Mutex<std::collections::VecDeque<PathBuf>>> =
    OnceLock::new();
const VST3_TENANT: &str = "vst3:bundle";
const AU_TENANT: &str = "au:audio-component-effect";
/// Child heartbeat cadence used by sandbox audio loops.
pub const SANDBOX_HEARTBEAT_PERIOD: Duration = Duration::from_millis(100);
/// Service-side heartbeat deadline after which a live child is bypassed as unhealthy.
///
/// A stale heartbeat alone is not proof of a hang: sample players stall their
/// processing thread for seconds while loading an instrument. Past this
/// deadline the processor is bypassed but the child and its state are kept.
pub const SANDBOX_HEARTBEAT_DEADLINE: Duration = Duration::from_millis(500);
/// Heartbeat staleness after which a live child is treated as hung and crashed.
///
/// Kontakt 8 loading Studio Drummer's full kit keeps both its processing and
/// main threads busy for well over ten seconds, so this is deliberately long;
/// shorter stalls only bypass the processor.
pub const SANDBOX_HANG_DEADLINE: Duration = Duration::from_secs(90);
/// Maximum time allowed for a foreign plug-in child to report its ready message.
///
/// Large sample players (for example Kontakt 8 AU, ~3.9 s cold open measured by
/// `auval`) routinely exceed a few seconds before their first READY line.
pub const SANDBOX_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

const HEALTH_AVAILABLE: u32 = 1;
const HEALTH_BYPASSED_UNHEALTHY: u32 = 2;
const HEALTH_CRASHED: u32 = 3;
const HEALTH_UNAVAILABLE: u32 = 4;
const HEALTH_INTENTIONALLY_CLOSED: u32 = 5;

/// A transient parent-side underrun bypass must not terminate the child. The
/// supervisor may restore availability on its next health poll.
const fn child_process_health_allows_work(value: u32) -> bool {
    value == HEALTH_AVAILABLE || value == HEALTH_BYPASSED_UNHEALTHY
}

fn mark_crashed_unless_intentionally_closed(health: &AtomicU32) {
    let mut current = health.load(Ordering::Acquire);
    while current != HEALTH_INTENTIONALLY_CLOSED {
        match health.compare_exchange(current, HEALTH_CRASHED, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return,
            Err(actual) => current = actual,
        }
    }
}

#[cfg(any(feature = "vst3-child", feature = "au-child", test))]
fn finish_processor_worker<T>(result: &Result<T, SandboxError>, health: &AtomicU32) {
    if result.is_err() {
        mark_crashed_unless_intentionally_closed(health);
    }
}

#[cfg(any(feature = "vst3-child", feature = "au-child", test))]
fn enqueue_result<T>(
    result: Result<T, impl std::fmt::Display>,
    transport: &SandboxTransport,
    sequence: u64,
) -> Result<T, SandboxError> {
    result.map_err(|error| {
        transport.abort_output_block(sequence);
        SandboxError::SharedMemory(error.to_string())
    })
}

#[cfg(any(feature = "vst3-child", test))]
fn enqueue_vst3_midi_result(
    result: Result<bool, impl std::fmt::Display>,
    transport: &SandboxTransport,
    sequence: u64,
) -> Result<(), SandboxError> {
    match enqueue_result(result, transport, sequence)? {
        true => Ok(()),
        false => {
            transport.abort_output_block(sequence);
            Err(SandboxError::SharedMemory(
                "VST3 MIDI queue rejected an event".to_owned(),
            ))
        }
    }
}

#[cfg(test)]
mod child_shutdown_health_tests {
    use super::{HEALTH_AVAILABLE, HEALTH_CRASHED, HEALTH_INTENTIONALLY_CLOSED};
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn expected_shutdown_race_does_not_overwrite_intentionally_closed_health() {
        let health = AtomicU32::new(HEALTH_INTENTIONALLY_CLOSED);
        super::mark_crashed_unless_intentionally_closed(&health);
        assert_eq!(health.load(Ordering::Acquire), HEALTH_INTENTIONALLY_CLOSED);
    }

    #[test]
    fn unexpected_control_failure_marks_a_live_child_crashed() {
        let health = AtomicU32::new(HEALTH_AVAILABLE);
        super::mark_crashed_unless_intentionally_closed(&health);
        assert_eq!(health.load(Ordering::Acquire), HEALTH_CRASHED);
    }
}

/// Sandbox lifecycle, shared-memory, and IPC failures.
#[derive(Debug, Error)]
pub enum SandboxError {
    /// The CLAP child explicitly reported that clap.state is absent.
    #[error("CLAP state unavailable")]
    NoClapState,
    /// Child process I/O failed.
    #[error("sandbox process I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// Shared-memory mapping failed.
    #[error("sandbox shared memory failed: {0}")]
    SharedMemory(String),
    /// The child exited or did not report readiness.
    #[error("sandbox process is not healthy")]
    Unhealthy,
    /// The owning offline pass cancelled a control operation.
    #[error("offline sandbox operation cancelled")]
    OfflineCancelled,
    /// Capture cannot prove application of parameter controls retired from this session.
    #[error("sandbox capture incomplete: parameter controls retired at input {sequence}")]
    RetiredParameterControls {
        /// Input publication retired before the processor consumed its controls.
        sequence: u64,
    },
    /// A native processor worker unwound before returning a typed result.
    #[error("native processor worker panicked")]
    WorkerPanicked,
    /// A parameter was not known by the tenant.
    #[error("unknown sandbox parameter {0}")]
    UnknownParameter(String),
}

/// Leading text of the error for a child that exited on its own before `ready`.
const STARTUP_EXIT_BEFORE_READY: &str = "sandbox exited before ready";

impl SandboxError {
    /// Whether the child process itself exited before reporting readiness.
    ///
    /// That is the plug-in (or the host build) refusing to load, as opposed to a
    /// startup timeout or a spawn failure, which depend on machine load and may
    /// succeed when tried again.
    pub fn is_child_startup_exit(&self) -> bool {
        matches!(self, Self::SharedMemory(message) if message.starts_with(STARTUP_EXIT_BEFORE_READY))
    }
}

#[cfg(any(feature = "vst3-child", feature = "au-child", test))]
fn finish_native_worker(
    join_result: std::thread::Result<Result<(), SandboxError>>,
    cleanup: impl FnOnce(),
    protocol_error: Option<SandboxError>,
) -> Result<(), SandboxError> {
    let worker_result = match join_result {
        Ok(result) => result,
        Err(_) => Err(SandboxError::WorkerPanicked),
    };
    cleanup();
    if let Some(error) = protocol_error {
        if let Err(worker_error) = &worker_result {
            eprintln!("float-plugin-host: secondary processor worker failure: {worker_error}");
        }
        Err(error)
    } else {
        worker_result
    }
}

#[cfg(test)]
#[path = "native_worker_outcome_tests.rs"]
mod native_worker_outcome_tests;

/// VST3 process mode selected when an SDK-backed child starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vst3ProcessMode {
    /// Device-paced processing. This remains the default for live graphs.
    #[default]
    Realtime,
    /// Non-realtime processing used by offline file renders.
    Offline,
}

impl Vst3ProcessMode {
    /// Returns the child-process argument spelling for this mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Offline => "offline",
        }
    }

    /// Parses a command-line spelling supported by the VST3 child.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "realtime" => Some(Self::Realtime),
            "offline" => Some(Self::Offline),
            _ => None,
        }
    }
}

/// Preparation values used when starting an SDK-backed child.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SandboxPrepareOptions {
    /// Project sample rate passed to the plug-in instance.
    pub sample_rate: f64,
    /// Maximum processing block in frames.
    pub max_block_frames: usize,
    /// VST3 processing mode for this child.
    pub vst3_process_mode: Vst3ProcessMode,
    /// Request Audio Unit's `kAudioUnitProperty_OfflineRender` before initialize.
    pub offline_rendering: bool,
    /// Bounded child startup wait.
    pub startup_timeout: Duration,
}

/// Cross-process gate used only by deterministic sandbox quiescence tests.
///
/// The gate lives in a separate file mapping and does not alter the audio IPC layout.
#[doc(hidden)]
pub struct SandboxQuiescenceTestGate {
    path: PathBuf,
    _file: File,
    mmap: MmapMut,
}

#[doc(hidden)]
impl SandboxQuiescenceTestGate {
    /// Creates a closed deterministic-tenant gate.
    pub fn new() -> Result<Self, SandboxError> {
        let path = std::env::temp_dir().join(format!(
            "float-quiescence-gate-{}-{}.bin",
            std::process::id(),
            NEXT_TRANSPORT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        file.set_len(MAPPED_LEN as u64)?;
        let mmap = map_file_mut(&file)?;
        mmap_owner_store(&mmap, protocol_v2::SlotOwner::Empty);
        Ok(Self {
            path,
            _file: file,
            mmap,
        })
    }

    /// Returns the mapped control path passed to the deterministic child.
    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    /// Returns whether the child owns its input and output slots and reached the gate.
    pub fn entered(&self) -> bool {
        mmap_owner_load(&self.mmap) == protocol_v2::SlotOwner::Ready as u32
    }

    /// Rearms only after the previous submission has completed.
    #[cfg(any(feature = "test-activation-publisher", feature = "test-control-reset"))]
    pub fn rearm_for_test(&self) {
        mmap_owner_store(&self.mmap, protocol_v2::SlotOwner::Empty);
    }

    /// Releases the child processor after the test has observed entry.
    pub fn release(&self) {
        mmap_owner_store(&self.mmap, protocol_v2::SlotOwner::Writing);
    }

    /// Makes the next gated child receipt report a stale stream epoch.
    pub fn corrupt_next_output_stream_epoch_for_test(&self) {
        // SAFETY: the gate mapping is page aligned and this private control word
        // is outside the owner word; both processes access it atomically.
        unsafe {
            (&*(self.mmap.as_ptr().add(4).cast::<AtomicU32>())).store(1, Ordering::Release);
        }
    }
}

impl Drop for SandboxQuiescenceTestGate {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Default for SandboxPrepareOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            max_block_frames: DEFAULT_SANDBOX_BLOCK_FRAMES,
            vst3_process_mode: Vst3ProcessMode::Realtime,
            offline_rendering: false,
            startup_timeout: SANDBOX_STARTUP_TIMEOUT,
        }
    }
}

impl SandboxPrepareOptions {
    fn validated(self) -> Result<Self, SandboxError> {
        if !self.sample_rate.is_finite()
            || self.sample_rate <= 0.0
            || self.max_block_frames == 0
            || self.max_block_frames > MAX_SANDBOX_BLOCK_FRAMES
            || self.startup_timeout.is_zero()
        {
            return Err(SandboxError::SharedMemory(
                "invalid sandbox preparation options".to_owned(),
            ));
        }
        Ok(self)
    }
}

/// Coarse health state surfaced to UI and AI layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginHealth {
    /// Child process heartbeat is fresh.
    Available,
    /// RT has bypassed the child after deadline misses, but a later poll may recover.
    BypassedUnhealthy,
    /// Child process exited unexpectedly or stopped heartbeating while still alive.
    Crashed,
    /// The plug-in could not be instantiated or is missing from the host environment.
    Unavailable,
    /// The engine deliberately closed the instance, for example during graph teardown.
    IntentionallyClosed,
}

/// Outcome of restoring state into a sandboxed plug-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginStateRestoreOutcome {
    /// The processor and any available controller accepted the state.
    Complete,
    /// The processor accepted its state, but the controller rejected the same
    /// component-state stream. Audio processing remains restored; editor state
    /// may not reflect the processor until the plug-in synchronizes it.
    ControllerStateRejected,
}

fn parse_state_restore_response(response: &str) -> Result<PluginStateRestoreOutcome, SandboxError> {
    match response {
        "ok" => Ok(PluginStateRestoreOutcome::Complete),
        "ok controller_state_rejected" => Ok(PluginStateRestoreOutcome::ControllerStateRejected),
        _ => Err(SandboxError::SharedMemory(format!(
            "load state failed: {response}"
        ))),
    }
}

impl PluginHealth {
    fn from_code(value: u32) -> Self {
        match value {
            HEALTH_AVAILABLE => Self::Available,
            HEALTH_BYPASSED_UNHEALTHY => Self::BypassedUnhealthy,
            HEALTH_CRASHED => Self::Crashed,
            HEALTH_INTENTIONALLY_CLOSED => Self::IntentionallyClosed,
            _ => Self::Unavailable,
        }
    }

    const fn code(self) -> u32 {
        match self {
            Self::Available => HEALTH_AVAILABLE,
            Self::BypassedUnhealthy => HEALTH_BYPASSED_UNHEALTHY,
            Self::Crashed => HEALTH_CRASHED,
            Self::Unavailable => HEALTH_UNAVAILABLE,
            Self::IntentionallyClosed => HEALTH_INTENTIONALLY_CLOSED,
        }
    }
}

/// Non-RT supervisor for one foreign plug-in sandbox process.
pub struct SandboxSupervisor {
    child: Child,
    stdin: Option<ChildStdin>,
    last_heartbeat: Instant,
    heartbeat_timeout: Duration,
    health: PluginHealth,
    intentional_shutdown: bool,
}

/// Waits for the next control line while keeping the child's main thread responsive.
///
/// On Windows the wait wakes for Win32 messages too, in 1 ms slices, so plug-in
/// threads that `SendMessage` to main-thread windows are serviced immediately
/// instead of once per command-poll period.
#[cfg(feature = "vst3-child")]
fn recv_vst3_command(
    commands: &std::sync::mpsc::Receiver<String>,
    timeout: Duration,
) -> Result<String, std::sync::mpsc::RecvTimeoutError> {
    #[cfg(windows)]
    {
        let deadline = Instant::now() + timeout;
        loop {
            match commands.try_recv() {
                Ok(command) => return Ok(command),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(std::sync::mpsc::RecvTimeoutError::Disconnected);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(std::sync::mpsc::RecvTimeoutError::Timeout);
            }
            native_editor::NativeEditor::wait_for_main_thread_messages(
                (deadline - now).min(Duration::from_millis(1)),
            );
        }
    }
    #[cfg(not(windows))]
    commands.recv_timeout(timeout)
}

/// Ties a sandbox child's lifetime to this process on Windows.
///
/// Unix children notice reparenting (`ParentWatch`), but a Windows process
/// keeps running when its parent dies. Every child is placed in one
/// process-wide Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; the job
/// handle is intentionally never closed, so the OS kills the remaining plug-in
/// hosts exactly when the DAW process ends, including on a crash or kill.
#[cfg(windows)]
fn contain_child(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    // The raw job handle is stored as an integer so the static is Send + Sync.
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    let job = JOB.get_or_init(|| {
        // SAFETY: CreateJobObjectW accepts null security attributes and name.
        // The limit struct is plain data, zero-initialised before use, and is
        // passed with its exact size. The handle is owned by this static.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            (configured != 0).then_some(job as isize)
        }
    });
    if let Some(job) = *job {
        // SAFETY: `job` is the live job handle above and the child handle is
        // valid for the lifetime of `child`. Failure (e.g. the child already
        // exited) leaves the child uncontained, which is the previous behaviour.
        unsafe {
            AssignProcessToJobObject(job as _, child.as_raw_handle() as _);
        }
    }
}

/// Unix children watch their parent themselves; see `ParentWatch`.
#[cfg(not(windows))]
fn contain_child(_child: &Child) {}

/// Creates the command for a sandbox host process. On Windows the host is spawned with
/// `CREATE_NO_WINDOW` so a GUI-subsystem DAW does not pop up a console per plug-in host.
fn sandbox_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    // The child floats its native editor windows while this (host) process is
    // foreground; see `editor_stacking`.
    command.env(
        editor_stacking::HOST_PID_ENV,
        std::process::id().to_string(),
    );
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x0800_0000);
        command
    };
    command
}

impl SandboxSupervisor {
    /// Spawns one sandbox process for one plug-in tenant.
    pub fn spawn(
        executable: impl AsRef<Path>,
        tenant: &str,
        heartbeat_timeout: Duration,
    ) -> Result<Self, SandboxError> {
        let mut child = sandbox_command(executable.as_ref())
            .arg("--tenant")
            .arg(tenant)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        contain_child(&child);
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim() != "ready" {
            return Err(SandboxError::Unhealthy);
        }
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            last_heartbeat: Instant::now(),
            heartbeat_timeout,
            health: PluginHealth::Available,
            intentional_shutdown: false,
        })
    }

    /// Polls process state. This is a Service-side operation and is not RT safe.
    pub fn poll_health(&mut self) -> PluginHealth {
        self.health = match self.child.try_wait() {
            Ok(Some(_)) | Err(_) if self.intentional_shutdown => PluginHealth::IntentionallyClosed,
            Ok(Some(_)) | Err(_) => PluginHealth::Crashed,
            Ok(None) if self.last_heartbeat.elapsed() <= self.heartbeat_timeout => {
                PluginHealth::Available
            }
            Ok(None) => PluginHealth::Crashed,
        };
        self.health
    }

    /// Sends a shutdown request and waits for child teardown.
    pub fn shutdown(mut self) -> Result<(), SandboxError> {
        self.intentional_shutdown = true;
        self.health = PluginHealth::IntentionallyClosed;
        if let Some(stdin) = &mut self.stdin {
            stdin.write_all(b"quit\n")?;
        }
        let _status = self.child.wait()?;
        Ok(())
    }
}

impl Drop for SandboxSupervisor {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// One sample-accurate parameter event delivered across the sandbox bridge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SandboxParameterEvent {
    /// Block-local sample offset.
    pub sample_offset: u32,
    /// Stable numeric parameter identifier.
    pub parameter_id: u32,
    /// Display-domain value.
    pub value: f64,
}

/// Flag indicating transport playback is running.
pub const TRANSPORT_FLAG_PLAYING: u32 = 1 << 0;
/// Flag indicating transport recording is active.
pub const TRANSPORT_FLAG_RECORDING: u32 = 1 << 1;
/// Flag indicating transport loop / cycle is active.
pub const TRANSPORT_FLAG_CYCLING: u32 = 1 << 2;
/// Flag indicating transport musical and tempo data is valid.
pub const TRANSPORT_FLAG_VALID: u32 = 1 << 3;

/// Immutable identity and render coordinates for one published audio block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SandboxBlockContext {
    /// Session identifier assigned to the shared-memory transport.
    pub session_id: u64,
    /// Monotonic stream generation, independent of the ring request sequence.
    pub stream_epoch: u64,
    /// Engine timeline relocation epoch.
    pub transport_epoch: u64,
    /// Render plan revision; zero is the known legacy identity.
    pub plan_revision: u64,
    /// Processor state epoch; zero is the known legacy identity.
    pub state_epoch: u64,
    /// Monotonic render position for this input block.
    pub render_start: u64,
    /// Monotonic position at which its output is scheduled for delivery.
    pub delivery_render_start: u64,
}

/// Result of polling a retained helper's frozen activation barrier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxActivationQuiesceStatus {
    /// The frozen input watermark has not completed yet.
    Pending,
    /// The final output receipt proves the frozen state is safe to retain.
    Ready,
    /// The helper's state continuity or final receipt is invalid; recreate it.
    RecreateRequired,
}

/// Real-time transport context transferred to plug-in child processes.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SandboxTransportInfo {
    /// Sample rate in Hz.
    pub sample_rate: f64,
    /// Musical tempo in BPM.
    pub tempo: f64,
    /// Project timeline position in audio frames/samples.
    pub project_time_samples: i64,
    /// Musical position in quarter-note beats.
    pub project_time_music: f64,
    /// Musical position of the start of the current measure/bar in quarter-note beats.
    pub bar_position_music: f64,
    /// Time signature numerator (e.g. 4 for 4/4).
    pub time_sig_numerator: i32,
    /// Time signature denominator (e.g. 4 for 4/4).
    pub time_sig_denominator: i32,
    /// Transport state bitflags (`TRANSPORT_FLAG_PLAYING`, `TRANSPORT_FLAG_RECORDING`, etc.).
    pub flags: u32,
    /// Reserved for alignment.
    pub _reserved: [u32; 3],
    /// Cycle start in quarter-note beats, valid when CYCLING is set.
    pub cycle_start_music: f64,
    /// Cycle end in quarter-note beats, valid when CYCLING is set.
    pub cycle_end_music: f64,
    /// Engine timeline relocation epoch, independent of skipped child blocks.
    pub timeline_epoch: u64,
}

const _: () = assert!(std::mem::size_of::<SandboxTransportInfo>() == TRANSPORT_INFO_SIZE);

impl Default for SandboxTransportInfo {
    fn default() -> Self {
        Self {
            sample_rate: 44100.0,
            tempo: 120.0,
            project_time_samples: 0,
            project_time_music: 0.0,
            bar_position_music: 0.0,
            time_sig_numerator: 4,
            time_sig_denominator: 4,
            flags: TRANSPORT_FLAG_VALID,
            _reserved: [0; 3],
            cycle_start_music: 0.0,
            cycle_end_music: 0.0,
            timeline_epoch: 0,
        }
    }
}

/// One sample-accurate MIDI note event delivered across the sandbox bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxNoteEvent {
    /// Zero-based MIDI channel index (0..=15).
    pub channel: u8,
    /// Block-local sample offset.
    pub sample_offset: u32,
    /// MIDI key number.
    pub key: u8,
    /// MIDI velocity; ignored for note-off.
    pub velocity: u8,
    /// True for note-on and false for note-off.
    pub note_on: bool,
}

/// One sample-accurate raw MIDI 1.0 event delivered across the sandbox bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxMidiEvent {
    /// Block-local sample offset.
    pub sample_offset: u32,
    /// Complete channel-message bytes.
    pub data: [u8; 3],
}

/// Direction of an audio bus in the fixed sandbox transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[repr(u32)]
pub enum SandboxBusDirection {
    /// Audio entering the plug-in.
    Input = 1,
    /// Audio leaving the plug-in.
    Output = 2,
}

/// Role of an audio bus in the fixed sandbox transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[repr(u32)]
pub enum SandboxBusRole {
    /// Primary program input or output.
    Main = 1,
    /// Auxiliary input, conventionally a sidechain.
    Sidechain = 2,
    /// Auxiliary output.
    Auxiliary = 3,
}

/// One preallocated audio bus described in the child ready message.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct SandboxBusDescriptor {
    /// Zero-based bus index in its direction.
    pub index: u32,
    /// Input or output direction.
    pub direction: SandboxBusDirection,
    /// Main, sidechain, or auxiliary role.
    pub role: SandboxBusRole,
    /// Number of interleaved channels on this bus. Only one and two are valid.
    pub channels: u32,
    /// Whether the bus is active in the current negotiated layout.
    pub active: bool,
    /// Host-visible bus name.
    pub name: String,
}

/// Borrowed input bus copied into the next sandbox block without allocation.
#[derive(Clone, Copy)]
pub struct SandboxInputBus<'a> {
    /// Direction-local bus index.
    pub index: u32,
    /// Number of channels, one or two.
    pub channels: u32,
    /// First channel samples, or `None` for a disconnected input.
    pub left: Option<&'a [f32]>,
    /// Second channel samples, or `None` for mono/disconnected input.
    pub right: Option<&'a [f32]>,
}

/// Borrowed output bus read from the previous fixed-latency sandbox block.
pub struct SandboxOutputBus<'a> {
    /// Direction-local bus index.
    pub index: u32,
    /// Number of channels, one or two.
    pub channels: u32,
    /// First channel destination.
    pub left: &'a mut [f32],
    /// Second channel destination; it must be empty for mono.
    pub right: &'a mut [f32],
}

/// Result of one multi-bus sandbox transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxBusBlock {
    /// Number of frames written to `outputs`, taken from the preceding call.
    pub output_frames: usize,
    /// Whether those frames came from a healthy child output.
    pub ready: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SandboxBlockStatus {
    Ready,
    Priming,
    Failed,
}

/// Result of a checked non-RT sandbox block transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxOfflineBlockOutcome {
    /// The preceding child block was copied into the output buses.
    Ready(SandboxBusBlock),
    /// The offline sequence is still inside the reset/rebase latency prefix.
    Priming(SandboxBusBlock),
}

/// An offline sandbox block failed validation, health checks, or its bounded wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxOfflineBlockError {
    output_frames: usize,
}

/// Engine-owned bus buffer that can cross the sandbox boundary from `&self`.
///
/// A compiled graph is shared immutably with the audio callback, so it cannot
/// lend `&mut [f32]` without interior mutability. These atomic channels are
/// allocated once and then only stored and loaded, so passing them to
/// [`SandboxGainChain::process_bus_buffers_rt_block`] neither allocates nor locks.
pub struct SandboxBusBuffer {
    index: u32,
    channels: u32,
    left: Vec<AtomicU32>,
    right: Vec<AtomicU32>,
}

impl SandboxBusBuffer {
    /// Allocates a silent buffer for bus `index` with `channels` (1 or 2).
    ///
    /// A mono buffer has an empty right channel.
    pub fn new(index: u32, channels: u32, frames: usize) -> Self {
        let channel = || (0..frames).map(|_| AtomicU32::new(0)).collect::<Vec<_>>();
        Self {
            index,
            channels,
            left: channel(),
            right: if channels == 2 { channel() } else { Vec::new() },
        }
    }

    /// Direction-local bus index.
    pub const fn index(&self) -> u32 {
        self.index
    }

    /// Number of channels, one or two.
    pub const fn channels(&self) -> u32 {
        self.channels
    }

    /// Capacity in frames.
    pub fn frames(&self) -> usize {
        self.left.len()
    }

    /// First channel samples as `f32` bits.
    pub fn left(&self) -> &[AtomicU32] {
        &self.left
    }

    /// Second channel samples as `f32` bits; empty for mono.
    pub fn right(&self) -> &[AtomicU32] {
        &self.right
    }
}

/// Input buses as seen by the shared validation and publication code.
trait BusSources {
    fn count(&self) -> usize;
    fn index(&self, bus: usize) -> u32;
    fn channels(&self, bus: usize) -> u32;
    fn valid(&self, bus: usize, frames: usize) -> bool;
    fn left(&self, bus: usize, frame: usize) -> f32;
    fn right(&self, bus: usize, frame: usize) -> f32;
}

/// Output buses as seen by the shared validation and read code.
trait BusSinks {
    fn count(&self) -> usize;
    fn index(&self, bus: usize) -> u32;
    fn channels(&self, bus: usize) -> u32;
    fn valid(&self, bus: usize, block_frames: usize) -> bool;
    fn copy_bus(&mut self, bus: usize, frames: usize, left: &[u8], right: &[u8]);
    fn zero(&mut self, frames: usize);
}

impl BusSources for [SandboxInputBus<'_>] {
    fn count(&self) -> usize {
        self.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self[bus].channels
    }
    fn valid(&self, bus: usize, frames: usize) -> bool {
        let bus = &self[bus];
        valid_bus_buffer(bus.index, bus.channels, bus.left, bus.right, frames)
    }
    fn left(&self, bus: usize, frame: usize) -> f32 {
        self[bus].left.map_or(0.0, |samples| samples[frame])
    }
    fn right(&self, bus: usize, frame: usize) -> f32 {
        self[bus].right.map_or(0.0, |samples| samples[frame])
    }
}

impl BusSinks for [SandboxOutputBus<'_>] {
    fn count(&self) -> usize {
        self.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self[bus].channels
    }
    fn valid(&self, bus: usize, block_frames: usize) -> bool {
        let bus = &self[bus];
        (bus.channels == 1 || bus.channels == 2)
            && bus.left.len() >= block_frames
            && (bus.channels != 2 || bus.right.len() >= block_frames)
            && (bus.channels != 1 || bus.right.is_empty())
    }
    fn copy_bus(&mut self, bus: usize, frames: usize, left: &[u8], right: &[u8]) {
        fn copy_plane(destination: &mut [f32], source: &[u8]) {
            let copied = source.len() / 4;
            for (sample, bytes) in destination[..copied].iter_mut().zip(source.chunks_exact(4)) {
                *sample = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            }
            destination[copied..].fill(0.0);
        }
        let bus = &mut self[bus];
        copy_plane(&mut bus.left[..frames], left);
        if bus.channels == 2 {
            copy_plane(&mut bus.right[..frames], right);
        }
    }
    fn zero(&mut self, frames: usize) {
        zero_sandbox_outputs(self, frames);
    }
}

impl BusSources for [SandboxBusBuffer] {
    fn count(&self) -> usize {
        self.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self[bus].channels
    }
    fn valid(&self, bus: usize, frames: usize) -> bool {
        let bus = &self[bus];
        (bus.channels == 1 || bus.channels == 2)
            && bus.left.len() >= frames
            && (bus.channels != 2 || bus.right.len() >= frames)
            && (bus.channels != 1 || bus.right.is_empty())
    }
    fn left(&self, bus: usize, frame: usize) -> f32 {
        f32::from_bits(self[bus].left[frame].load(Ordering::Relaxed))
    }
    fn right(&self, bus: usize, frame: usize) -> f32 {
        self[bus]
            .right
            .get(frame)
            .map_or(0.0, |sample| f32::from_bits(sample.load(Ordering::Relaxed)))
    }
}

/// Mutable view used to write into shared atomic output buffers.
struct AtomicSinks<'a>(&'a [SandboxBusBuffer]);

impl BusSinks for AtomicSinks<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self.0[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self.0[bus].channels
    }
    fn valid(&self, bus: usize, block_frames: usize) -> bool {
        <[SandboxBusBuffer] as BusSources>::valid(self.0, bus, block_frames)
    }
    fn copy_bus(&mut self, bus: usize, frames: usize, left: &[u8], right: &[u8]) {
        fn copy_plane(destination: &[AtomicU32], source: &[u8]) {
            let copied = source.len() / 4;
            for (sample, bytes) in destination[..copied].iter().zip(source.chunks_exact(4)) {
                sample.store(
                    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                    Ordering::Relaxed,
                );
            }
            for sample in &destination[copied..] {
                sample.store(0, Ordering::Relaxed);
            }
        }
        let bus = &self.0[bus];
        copy_plane(&bus.left[..frames], left);
        if bus.channels == 2 {
            copy_plane(&bus.right[..frames], right);
        }
    }
    fn zero(&mut self, frames: usize) {
        for bus in self.0 {
            for sample in bus.left.iter().take(frames) {
                sample.store(0, Ordering::Relaxed);
            }
            for sample in bus.right.iter().take(frames) {
                sample.store(0, Ordering::Relaxed);
            }
        }
    }
}

fn valid_bus_buffer(
    _index: u32,
    channels: u32,
    left: Option<&[f32]>,
    right: Option<&[f32]>,
    frames: usize,
) -> bool {
    if channels != 1 && channels != 2 {
        return false;
    }
    if left.is_some_and(|samples| samples.len() < frames)
        || right.is_some_and(|samples| samples.len() < frames)
    {
        return false;
    }
    if left.is_none() && right.is_none() {
        return true;
    }
    (channels == 1 && left.is_some() && right.is_none())
        || (channels == 2 && left.is_some() && right.is_some())
}

fn zero_sandbox_outputs(outputs: &mut [SandboxOutputBus<'_>], frames: usize) {
    for bus in outputs {
        for sample in bus.left.iter_mut().take(frames) {
            *sample = 0.0;
        }
        for sample in bus.right.iter_mut().take(frames) {
            *sample = 0.0;
        }
    }
}

/// Kind of a parameter event emitted by a native plug-in editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SandboxEditorEventKind {
    /// The user began a parameter gesture.
    BeginEdit = 1,
    /// The user moved a parameter control.
    PerformEdit = 2,
    /// The user ended a parameter gesture.
    EndEdit = 3,
    /// The native editor window was closed by its title-bar close action.
    WindowClosed = 4,
    /// A parameter gesture synthesized for one bare value callback began.
    SyntheticBeginEdit = 5,
    /// A parameter gesture synthesized for one bare value callback changed.
    SyntheticPerformEdit = 6,
    /// A parameter gesture synthesized for one bare value callback ended.
    SyntheticEndEdit = 7,
    /// Vendor state notification without a host-observed user input gesture.
    ExternalState = 8,
}

impl SandboxEditorEventKind {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::BeginEdit),
            2 => Some(Self::PerformEdit),
            3 => Some(Self::EndEdit),
            4 => Some(Self::WindowClosed),
            5 => Some(Self::SyntheticBeginEdit),
            6 => Some(Self::SyntheticPerformEdit),
            7 => Some(Self::SyntheticEndEdit),
            8 => Some(Self::ExternalState),
            _ => None,
        }
    }

    fn is_perform(self) -> bool {
        matches!(self, Self::PerformEdit | Self::SyntheticPerformEdit)
    }

    /// Returns whether the callback phase belongs to a synthesized bare-value gesture.
    pub const fn is_synthetic(self) -> bool {
        matches!(
            self,
            Self::SyntheticBeginEdit | Self::SyntheticPerformEdit | Self::SyntheticEndEdit
        )
    }
}

/// One bounded event emitted by a child-owned native editor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SandboxEditorEvent {
    /// Event kind.
    pub kind: SandboxEditorEventKind,
    /// Plug-in parameter identifier in the backend's native numeric domain.
    pub parameter_id: u32,
    /// Parameter value in the backend's native domain: normalized for VST3
    /// controller callbacks and display/plain for AUv2 callbacks.
    pub value: f64,
    /// Gesture identifier shared by Begin/Perform/End events.
    pub gesture_id: u64,
}

/// Result of draining the fixed-capacity native editor event ring.
#[derive(Clone, Debug, PartialEq)]
pub struct SandboxEditorEventBatch {
    /// Events in producer order.
    pub events: Vec<SandboxEditorEvent>,
    /// Number of events overwritten before the host drained them.
    pub dropped: u64,
    /// Published event sequence included in this batch. Consumers acknowledge
    /// it only after applying or rolling back every event through CommandBus.
    pub publication_sequence: u64,
    /// A malformed or dropped event left native state uncertain.
    pub capture_uncertain: bool,
}

/// Identifies a stable native-editor state boundary for an external-state capture.
///
/// A token requires drained, acknowledged user events and no active user
/// gesture. Later protected events or host restores invalidate it. Vendor-only
/// notifications can continue while the authoritative blob is sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxEditorCaptureToken {
    event_sequence: u64,
    read_sequence: u64,
    restore_revision: u64,
    uncertainty_revision: u64,
    native_restore_pending: bool,
    authoritative_capture_required: bool,
    protected_sequence: u64,
    vendor_sequence: u64,
    recovery_generation: u64,
    control_input_sequence: u64,
    midi_input_revision: u64,
}

impl SandboxEditorCaptureToken {
    /// Sampled under callback exclusion, before reading the vendor blob.
    pub const fn native_restore_pending(self) -> bool {
        self.native_restore_pending
    }
    /// Whether this boundary needs an authoritative full-state commit before
    /// editor uncertainty can be cleared.
    pub const fn requires_authoritative_commit(self) -> bool {
        self.authoritative_capture_required
    }
}

#[derive(Default)]
struct SandboxEditorGestureState {
    active: HashSet<u64>,
    uncertain: bool,
    authoritative_capture_required: bool,
    consumer_pending: bool,
    captured_vendor_sequence: u64,
    close_boundary_pending: bool,
    consumer_attached: bool,
}

struct SandboxEditorRestoreGuard<'a> {
    active_restores: &'a AtomicUsize,
    restore_revision: &'a AtomicU64,
}

impl Drop for SandboxEditorRestoreGuard<'_> {
    fn drop(&mut self) {
        self.restore_revision.fetch_add(1, Ordering::AcqRel);
        self.active_restores.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Numeric domain actually consumed by the native process API.
#[derive(serde::Deserialize, serde::Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SandboxParameterDomain {
    /// Legacy or unavailable capability; never admit automation.
    #[default]
    Unknown,
    /// VST3 normalized values, including the endpoints zero and one.
    Normalized,
    /// Audio Unit or CLAP native plain values.
    Plain,
}

fn parameter_read_only_default() -> bool {
    true
}

/// Parameter metadata exposed from a plugin instance.
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, PartialEq)]
pub struct SandboxParameterInfo {
    /// Actual native value domain; absent old READY metadata fails closed.
    #[serde(default)]
    pub value_domain: SandboxParameterDomain,
    /// Original backend parameter flags, absent when the native query failed.
    #[serde(default)]
    pub native_flags: Option<u32>,
    /// Explicit backend permission for realtime automation.
    #[serde(default)]
    pub automatable: bool,
    /// Whether realtime writes are forbidden or unknown.
    #[serde(default = "parameter_read_only_default")]
    pub read_only: bool,
    /// AU native ramp capability; false is not a claim of ramp support.
    #[serde(default)]
    pub can_ramp: bool,
    /// Numeric parameter ID.
    pub id: u32,
    /// Human-readable name.
    pub name: String,
    /// Step count (0 for continuous).
    pub step_count: i32,
    /// Default normalized value.
    pub default_value: f64,
    /// Default plain/display value.
    #[serde(default)]
    pub default_plain: f64,
    /// Parameter unit.
    pub unit: String,
    /// Minimum plain value.
    pub min_plain: f64,
    /// Maximum plain value.
    pub max_plain: f64,
}

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
struct ReadyMessage {
    latency: u32,
    parameters: Vec<SandboxParameterInfo>,
    #[serde(default)]
    bus_inputs: Vec<SandboxBusDescriptor>,
    #[serde(default)]
    bus_outputs: Vec<SandboxBusDescriptor>,
    /// Whether the hosted plug-in has somewhere to put note events.
    ///
    /// Reported by the child from the plug-in's own bus counts or component
    /// type, so the host routes MIDI by what the instance accepts rather than
    /// by what a scan once said. Older tenants omit it and route no MIDI.
    #[serde(default)]
    accepts_midi: bool,
    /// Whether the plug-in generates audio instead of processing an input.
    ///
    /// Reported from the instance's own audio input bus count or component
    /// type. An effect that merely listens to MIDI controllers is not an
    /// instrument, so this is deliberately narrower than `accepts_midi`.
    #[serde(default)]
    is_instrument: bool,
    /// Whether the child confirmed its requested non-realtime rendering mode.
    #[serde(default)]
    offline_rendering_enabled: Option<bool>,
    /// Audio IPC v2 handshake acknowledged by the helper.
    #[serde(default)]
    ipc_v2: Option<protocol_v2::IpcHandshake>,
    /// Host-owned profile for deterministic fixtures; native adapters stay unqualified.
    #[serde(default)]
    subspan_qualification: SubspanQualification,
}

#[derive(serde::Deserialize, serde::Serialize, Clone, Copy, Debug, Default, Eq, PartialEq)]
/// Host-visible qualification negotiated for one immutable helper instance.
pub struct SubspanQualification {
    /// Largest block size prepared for this immutable helper instance.
    pub prepared_frames: u32,
    /// Smallest block size accepted by the prepared processor.
    pub min_frames: u32,
    /// Whether preparation explicitly supports variable-size process calls.
    pub variable_frames: bool,
    /// Whether each call preserves the supplied strict transport context.
    pub strict_context: bool,
}

impl SubspanQualification {
    const DETERMINISTIC_VARIABLE: Self = Self {
        prepared_frames: DEFAULT_SANDBOX_BLOCK_FRAMES as u32,
        min_frames: 1,
        variable_frames: true,
        strict_context: true,
    };

    fn admits(self, records: &[protocol_v2::SubspanRecord]) -> bool {
        self.min_frames > 0
            && self.strict_context
            && records.iter().all(|span| {
                span.frames >= self.min_frames
                    && span.frames <= self.prepared_frames
                    && (self.variable_frames || span.frames == self.prepared_frames)
            })
    }
}

fn valid_context_subspan_packet(
    frames: usize,
    block_frames: usize,
    session_id: u64,
    qualification: SubspanQualification,
    context: SandboxBlockContext,
    subspans: &[protocol_v2::SubspanRecord],
) -> bool {
    valid_subspan_packet(frames, subspans)
        && qualification.prepared_frames as usize == block_frames
        && qualification.admits(subspans)
        && subspans
            .iter()
            .all(|span| span.transport_flags & TRANSPORT_FLAG_VALID != 0)
        && context.session_id == session_id
        && context.stream_epoch != 0
        && u64::try_from(frames)
            .ok()
            .and_then(|frames| frames.checked_mul(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS)))
            .and_then(|latency| context.render_start.checked_add(latency))
            == Some(context.delivery_render_start)
}

// Reuse the existing atomic admission fence while a guarded capture rebases
// the producer. A prior publisher makes acquisition fail; no RT caller waits.
struct CaptureSubmissionFence<'a>(&'a AtomicUsize);
impl Drop for CaptureSubmissionFence<'_> {
    fn drop(&mut self) {
        self.0.fetch_and(!ACTIVATION_CLOSED, Ordering::Release);
    }
}

/// Wait-free host-side bridge for one stereo sandbox tenant.
pub struct SandboxGainChain {
    latency_samples: u32,
    block_frames: usize,
    subspan_qualification: SubspanQualification,
    transport: Arc<SandboxTransport>,
    child: Mutex<Option<Child>>,
    host_executable: Option<PathBuf>,
    // None: missing-key Undo. Some: generation of the lane release.
    clap_restoring: Mutex<std::collections::HashMap<u32, Option<u32>>>,
    clap_initial: std::sync::OnceLock<ClapInitialValues>,
    clap_child: bool,
    // Control -> RT. A graph activation may have closed the submission gate;
    // carry committed edits across it, including intervening replans.
    clap_pending: Vec<(AtomicU64, AtomicU64)>,
    native_restore_pending: AtomicBool,
    native_restores: std::sync::OnceLock<Vec<(AtomicU64, AtomicU64)>>,
    clap_delivery_failed: std::sync::atomic::AtomicBool,

    cross_process: bool,
    reset_requires_control_thread: bool,
    // Only private offline tenants get a stop flag. The RT paths never read it.
    offline_cancelled: Mutex<Option<Arc<AtomicBool>>>,
    retired_after_offline_cancel: AtomicBool,
    monitor: Mutex<SandboxHealthMonitor>,
    input_sequence: Arc<AtomicU64>,
    submission_gate: Arc<AtomicUsize>,
    recovery_phase: Arc<AtomicUsize>,
    recovery_generation: Arc<AtomicU64>,
    recovery_watermark: Arc<AtomicU64>,
    recovery_render_minimum: Arc<AtomicU64>,
    recovery_ack_generation: Arc<AtomicU64>,
    strict_receipt_certificate: Arc<StrictReceiptCertificate>,
    activation_receipt_certificate: StrictReceiptCertificate,
    activation_certificate_writer: std::sync::atomic::AtomicBool,
    #[cfg(any(test, feature = "test-activation-publisher"))]
    submission_test_barrier: SubmissionTestBarrier,
    quiesce_watermark: AtomicU64,
    quiesce_complete: std::sync::atomic::AtomicBool,
    #[cfg(feature = "test-activation-publisher")]
    validated_watermark_for_test: AtomicU64,
    quiesce_recreate_required: std::sync::atomic::AtomicBool,
    capture_gap_latched: std::sync::atomic::AtomicBool,
    midi_input_revision: AtomicU64,
    stream_epoch: AtomicU64,
    render_cursor: AtomicU64,
    output_sequence: AtomicU64,
    offline_render_base: AtomicU64,
    // Parent-only provenance for the single unpublished input. The shared
    // per-block mask cannot distinguish individual points in a mixed packet.
    staged_generated: [AtomicBool; MAX_BLOCK_PARAM_EVENTS],
    staged_base_gain: AtomicU64,
    last_block_frames: AtomicUsize,
    last_block_valid: std::sync::atomic::AtomicBool,
    /// Frames already assembled into the next packet by an accumulating host
    /// quantum. Queued events are relative to the caller's current interval.
    event_offset_base: AtomicU32,
    editor_read_sequence: AtomicU64,
    editor_gesture_state: Mutex<SandboxEditorGestureState>,
    editor_restore_revision: AtomicU64,
    /// Persisted state this child reflects: `Some(None)` for the plug-in's
    /// default, `Some(Some(hash))` for a stored blob, `None` when unknown.
    reflected_state: Mutex<Option<Option<String>>>,
    /// Whether the plug-in's own window was ever opened for this child, the
    /// only way its state can drift from the blob it was restored from.
    editor_opened: std::sync::atomic::AtomicBool,
    editor_uncertainty_revision: AtomicU64,
    active_editor_restores: AtomicUsize,
    last_event_offset: AtomicU32,
    last_event_id: AtomicU32,
    underruns: AtomicU64,
    local_delay_cursor: AtomicUsize,
    local_delay_left: [AtomicU32; MAX_SANDBOX_LATENCY_SAMPLES],
    local_delay_right: [AtomicU32; MAX_SANDBOX_LATENCY_SAMPLES],
    input_block: [AtomicU32; BLOCK_SAMPLES],
    output_block: [AtomicU32; BLOCK_SAMPLES],
    plugin_parameters: Vec<SandboxParameterInfo>,
    bus_inputs: Vec<SandboxBusDescriptor>,
    bus_outputs: Vec<SandboxBusDescriptor>,
    accepts_midi: bool,
    is_instrument: bool,
    offline_rendering_enabled: Option<bool>,
    control_tx: Mutex<Option<std::sync::mpsc::SyncSender<(String, Duration)>>>,
    control_rx: Mutex<Option<std::sync::mpsc::Receiver<String>>>,
    control_request_lock: Mutex<()>,
    #[cfg(feature = "test-control-reset")]
    cancel_when_reset_submitted_for_test: AtomicBool,
    #[cfg(feature = "test-control-reset")]
    offline_receipt_wait_cancelled_for_test: AtomicBool,
    edit_state_tx: Option<std::sync::mpsc::SyncSender<EditStateSaveRequest>>,
    edit_state_in_flight: Arc<AtomicBool>,
}

#[cfg(any(test, feature = "test-activation-publisher"))]
#[derive(Default)]
struct SubmissionTestBarrier {
    enabled: std::sync::atomic::AtomicBool,
    admitted: std::sync::atomic::AtomicBool,
    released: std::sync::atomic::AtomicBool,
}

#[cfg(any(test, feature = "test-activation-publisher"))]
impl SubmissionTestBarrier {
    fn after_admission(&self) {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};

        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        self.admitted.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.released.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::yield_now();
        }
    }
}

fn stop_requested(flag: Option<&AtomicBool>) -> bool {
    flag.is_some_and(|flag| flag.load(Ordering::Acquire))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OfflineReplyError {
    Cancelled,
    Timeout,
    Disconnected,
}

impl From<std::sync::mpsc::RecvTimeoutError> for OfflineReplyError {
    fn from(error: std::sync::mpsc::RecvTimeoutError) -> Self {
        match error {
            std::sync::mpsc::RecvTimeoutError::Timeout => Self::Timeout,
            std::sync::mpsc::RecvTimeoutError::Disconnected => Self::Disconnected,
        }
    }
}

fn recv_offline_reply<T>(
    receiver: &std::sync::mpsc::Receiver<T>,
    timeout: Duration,
    cancelled: Option<&AtomicBool>,
) -> Result<T, OfflineReplyError> {
    use std::sync::mpsc::RecvTimeoutError;
    let Some(flag) = cancelled else {
        return receiver.recv_timeout(timeout).map_err(Into::into);
    };
    let start = Instant::now();
    loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        if flag.load(Ordering::Acquire) {
            return Err(OfflineReplyError::Cancelled);
        }
        if remaining.is_zero() {
            return Err(OfflineReplyError::Timeout);
        }
        match receiver.recv_timeout(remaining.min(Duration::from_millis(20))) {
            Err(RecvTimeoutError::Timeout) => continue,
            reply => return reply.map_err(Into::into),
        }
    }
}

fn read_ready_with_timeout(
    mut child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    timeout: Duration,
    cancelled: Option<&AtomicBool>,
) -> Result<(Child, Option<ChildStdin>, BufReader<ChildStdout>, String), SandboxError> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let result = read_limited_line(&mut reader, MAX_READY_LINE_BYTES)
            .and_then(|line| {
                line.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "sandbox ready message missing",
                    )
                })
            })
            .map(|line| (reader, line));
        let _ = sender.send(result);
    });
    let (reader, line) = match recv_offline_reply(&receiver, timeout, cancelled) {
        Ok(Ok(ready)) => ready,
        Ok(Err(error)) => match wait_for_child_exit(&mut child, SANDBOX_STARTUP_EXIT_GRACE) {
            Ok(Some(status)) => {
                return Err(SandboxError::SharedMemory(format!(
                    "{STARTUP_EXIT_BEFORE_READY} ({}): {error}",
                    describe_exit_status(status)
                )));
            }
            Ok(None) => {
                let _ = child.kill();
                let status = child.wait().ok();
                return Err(SandboxError::SharedMemory(format!(
                    "sandbox closed stdout before ready but remained alive beyond the {} ms exit grace; forced termination ({})",
                    SANDBOX_STARTUP_EXIT_GRACE.as_millis(),
                    status
                        .map(describe_exit_status)
                        .unwrap_or_else(|| "exit status unavailable".to_owned())
                )));
            }
            Err(wait_error) => {
                let _ = child.kill();
                let status = child.wait().ok();
                return Err(SandboxError::SharedMemory(format!(
                    "sandbox closed stdout before ready; could not inspect child exit ({wait_error}); forced termination ({})",
                    status
                        .map(describe_exit_status)
                        .unwrap_or_else(|| "exit status unavailable".to_owned())
                )));
            }
        },
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SandboxError::SharedMemory(if stop_requested(cancelled) {
                "offline sandbox startup cancelled".to_owned()
            } else {
                "sandbox startup timed out".to_owned()
            }));
        }
    };
    if line.is_empty() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SandboxError::Unhealthy);
    }
    Ok((child, stdin, reader, line))
}

fn wait_for_child_exit(
    child: &mut Child,
    grace: Duration,
) -> io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(5).min(remaining));
    }
}

fn describe_exit_status(status: std::process::ExitStatus) -> String {
    status
        .code()
        .map(|code| format!("exit code {code}"))
        .unwrap_or_else(|| format!("signal termination ({status:?})"))
}

const SANDBOX_CONTROL_TIMEOUT: Duration = Duration::from_millis(750);
/// Grace allowed for a child to finish after closing its startup protocol pipe.
const SANDBOX_STARTUP_EXIT_GRACE: Duration = Duration::from_millis(500);
/// Restoring a sample-player state reloads its instrument (Kontakt reads the
/// .nki and its sample headers synchronously), which takes tens of seconds for
/// large libraries.
const SANDBOX_STATE_TIMEOUT: Duration = Duration::from_secs(90);
/// VST3 reset must wait for the processing worker to quiesce before cycling
/// component activation on the child control thread.
const SANDBOX_VST3_RESET_TIMEOUT: Duration = Duration::from_secs(100);
/// Native editor commands run on the child's main thread, which vendor UI
/// toolkits (Qt, JUCE, NI's GUI) can occupy for seconds: Kontakt 8 needs well
/// over a second to create its view and blocks while loading an instrument.
/// Timing out kills the child, so the bound must cover those stalls.
const SANDBOX_EDITOR_TIMEOUT: Duration = SANDBOX_HANG_DEADLINE;
const CLAP_VALUE_PAGE: usize = 576;
struct ClapInitialValues {
    generation: u32,
    state: Option<String>,
    values: std::collections::HashMap<u32, f64>,
}
const MAX_CONTROL_LINE_BYTES: usize = 16 * 1024;
// JSON decimal u64 bits (including NaNs): at most 21 bytes per reply element.
const PARAM_BATCH: usize = 512;
const NO_QUERY: &str = "error unsupported_parameter_query";
type OverrideReadings = std::collections::BTreeMap<u32, Result<Option<f64>, ()>>;
fn override_queries(ids: &[u32], mut send: impl FnMut(&str) -> Option<String>) -> OverrideReadings {
    let mut out: OverrideReadings = ids.iter().map(|&id| (id, Err(()))).collect();
    for (index, group) in ids.chunks(PARAM_BATCH).enumerate() {
        let cmd = format!("params {}\n", serde_json::to_string(group).unwrap());
        let Some(reply) = send(&cmd) else { break };
        if reply.trim() == NO_QUERY && index == 0 {
            return ids.iter().map(|&id| (id, Ok(None))).collect();
        }
        let Ok(values) = serde_json::from_str::<Vec<Option<u64>>>(&reply) else {
            break;
        };
        if values.len() != group.len() {
            break;
        }
        for (&id, v) in group.iter().zip(values) {
            out.insert(id, Ok(v.map(f64::from_bits)));
        }
    }
    out
}
#[cfg(any(test, feature = "au-child", feature = "clap-child"))]
fn params_reply(arg: &str, mut read: impl FnMut(u32) -> Result<Option<f64>, ()>) -> String {
    let Ok(ids) = serde_json::from_str::<Vec<u32>>(arg) else {
        return "error invalid_parameter".into();
    };
    if ids.len() > PARAM_BATCH {
        return "error invalid_parameter".into();
    }
    let mut bits = Vec::with_capacity(ids.len());
    for id in ids {
        let Ok(v) = read(id) else {
            return "error parameter_read".into();
        };
        bits.push(v.map(f64::to_bits));
    }
    serde_json::to_string(&bits).unwrap()
}
const MAX_READY_LINE_BYTES: usize = 4 * 1024 * 1024;

fn sandbox_diagnostics_requested(value: Option<&str>) -> bool {
    value == Some("1")
}

fn sandbox_diagnostics_enabled() -> bool {
    *SANDBOX_DIAGNOSTICS_ENABLED.get_or_init(|| {
        sandbox_diagnostics_requested(std::env::var("FLOAT_SANDBOX_DIAGNOSTICS").ok().as_deref())
    })
}

fn next_sandbox_diagnostic_id() -> u64 {
    NEXT_SANDBOX_DIAGNOSTIC_ID.fetch_add(1, Ordering::Relaxed)
}

fn diagnostic_epoch_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn sandbox_error_diagnostic_category(
    error: &SandboxError,
    command_elapsed: Duration,
) -> &'static str {
    match error {
        SandboxError::Io(_) => "io_error",
        SandboxError::Unhealthy if command_elapsed >= SANDBOX_STATE_TIMEOUT => "timeout",
        SandboxError::Unhealthy => "unavailable",
        SandboxError::OfflineCancelled => "cancelled",
        SandboxError::WorkerPanicked => "worker_panicked",
        SandboxError::NoClapState => "no_clap_state",
        SandboxError::RetiredParameterControls { .. } => "capture_incomplete",
        SandboxError::SharedMemory(_) | SandboxError::UnknownParameter(_) => "sandbox_error",
    }
}

fn plugin_state_response_category(response: &str) -> &'static str {
    if response == "ok" {
        "ok"
    } else {
        "plugin_error"
    }
}

const fn plugin_health_diagnostic_category(health: PluginHealth) -> &'static str {
    match health {
        PluginHealth::Available => "available",
        PluginHealth::BypassedUnhealthy => "bypassed_unhealthy",
        PluginHealth::Crashed => "crashed",
        PluginHealth::Unavailable => "unavailable",
        PluginHealth::IntentionallyClosed => "intentionally_closed",
    }
}

struct StateSaveDiagnostic {
    event_id: u64,
    started_at: Instant,
    started_epoch_ms: u128,
    pid: Option<u32>,
    heartbeat: u64,
    underruns: u64,
    health: &'static str,
}

fn read_limited_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<Option<String>> {
    let mut bytes = Vec::with_capacity(256);
    let count = reader
        .by_ref()
        .take((limit as u64).saturating_add(1))
        .read_until(b'\n', &mut bytes)?;
    if count == 0 {
        return Ok(None);
    }
    if count > limit || bytes.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "sandbox control response exceeds bound",
        ));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn read_bounded_line<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    read_limited_line(reader, MAX_CONTROL_LINE_BYTES)
}

fn continuity_ack_matches(
    line: &str,
    generation: u64,
    sequence: u64,
    header: &protocol_v2::Header,
) -> bool {
    let Ok(ack) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return false;
    };
    ack.get("version").and_then(|v| v.as_u64()) == Some(1)
        && ack.get("generation").and_then(|v| v.as_u64()) == Some(generation)
        && ack.get("sequence").and_then(|v| v.as_u64()) == Some(sequence)
        && ack.get("next_sequence").and_then(|v| v.as_u64()) == sequence.checked_add(1)
        && ack.get("minimum_render_start").and_then(|v| v.as_u64())
            == header
                .input_render_start
                .checked_add(u64::from(header.frames))
        && ack.get("status").and_then(|v| v.as_str()) == Some("armed")
        && ack.get("session").and_then(|v| v.as_u64()) == Some(header.session_id)
        && ack.get("stream").and_then(|v| v.as_u64()) == Some(header.stream_epoch)
        && ack.get("transport").and_then(|v| v.as_u64()) == Some(header.transport_epoch)
        && ack.get("plan").and_then(|v| v.as_u64()) == Some(header.plan_revision)
        && ack.get("state").and_then(|v| v.as_u64()) == Some(header.state_epoch)
}

fn is_replayed_continuity_ack(line: &str, current_generation: u64) -> bool {
    serde_json::from_str::<serde_json::Value>(line.trim()).is_ok_and(|value| {
        value.get("version").and_then(|v| v.as_u64()) == Some(1)
            && value.get("status").and_then(|v| v.as_str()) == Some("armed")
            && value
                .get("generation")
                .and_then(|v| v.as_u64())
                .is_some_and(|generation| generation <= current_generation)
    })
}

fn rebase_pending_parameter_events(transport: &SandboxTransport, sequence: u64) -> bool {
    let block = sequence.saturating_add(1) as usize % SANDBOX_RING_BLOCKS;
    if transport.note_event_count(block).load(Ordering::Acquire) != 0 {
        return false;
    }
    let count = transport
        .param_event_count(block)
        .load(Ordering::Acquire)
        .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
    for index in 0..count {
        transport
            .param_event_offset(block, index)
            .store(0, Ordering::Release);
    }
    true
}

struct EditStateSaveReservation(Arc<AtomicBool>);

impl Drop for EditStateSaveReservation {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct EditStateSaveRequest {
    deadline: Instant,
    result: std::sync::mpsc::SyncSender<Result<Vec<u8>, SandboxError>>,
    reservation: EditStateSaveReservation,
}

// The broker owns the private directory even when the edit times out. A late
// child cannot recreate the directory or satisfy a later control command.
struct EditStateScratch(PathBuf);

impl Drop for EditStateScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// None means pipe synchronization was lost and the broker must stop.
fn broker_save_edit_state(
    stdin: &mut ChildStdin,
    responses: &std::sync::mpsc::Receiver<String>,
    recovery_generation: &AtomicU64,
    deadline: Instant,
) -> Option<Result<Vec<u8>, SandboxError>> {
    if Instant::now() >= deadline {
        return Some(Err(SandboxError::Unhealthy));
    }
    let directory = std::env::temp_dir().join(format!("float-edit-state-{}", uuid::Uuid::new_v4()));
    if let Err(error) = std::fs::create_dir(&directory) {
        return Some(Err(error.into()));
    }
    let scratch = EditStateScratch(directory);
    let path = scratch.0.join("state.bin");
    if Instant::now() >= deadline {
        return Some(Err(SandboxError::Unhealthy));
    }
    writeln!(stdin, "save {}", path.display()).ok()?;
    stdin.flush().ok()?;
    // Drain even after the editing caller stops waiting. Do not reduce the
    // vendor's normal deadline or kill the still-live processor on edit timeout.
    let drain_deadline = Instant::now() + SANDBOX_STATE_TIMEOUT;
    loop {
        let remaining = drain_deadline.checked_duration_since(Instant::now())?;
        let response = responses.recv_timeout(remaining).ok()?;
        if response.is_empty()
            || is_replayed_continuity_ack(&response, recovery_generation.load(Ordering::Acquire))
        {
            continue;
        }
        if Instant::now() >= deadline || plugin_state_response_category(response.trim()) != "ok" {
            return Some(Err(SandboxError::Unhealthy));
        }
        return Some(std::fs::read(&path).map_err(SandboxError::from));
    }
}

struct ControlBrokerContext {
    stdin: ChildStdin,
    responses_from_child: std::sync::mpsc::Receiver<String>,
    requests: std::sync::mpsc::Receiver<(String, Duration)>,
    edit_state_requests: std::sync::mpsc::Receiver<EditStateSaveRequest>,
    responses: std::sync::mpsc::SyncSender<String>,
    transport: Arc<SandboxTransport>,
    submission_gate: Arc<AtomicUsize>,
    recovery_phase: Arc<AtomicUsize>,
    recovery_generation: Arc<AtomicU64>,
    recovery_watermark: Arc<AtomicU64>,
    recovery_render_minimum: Arc<AtomicU64>,
    recovery_ack_generation: Arc<AtomicU64>,
    strict_receipt_certificate: Arc<StrictReceiptCertificate>,
    input_sequence: Arc<AtomicU64>,
}

fn control_broker(context: ControlBrokerContext) {
    let ControlBrokerContext {
        mut stdin,
        responses_from_child,
        requests,
        edit_state_requests,
        responses,
        transport,
        submission_gate,
        recovery_phase,
        recovery_generation,
        recovery_watermark,
        recovery_render_minimum,
        recovery_ack_generation,
        strict_receipt_certificate,
        input_sequence,
    } = context;
    let mut recovery_started = None;
    loop {
        if recovery_phase.load(Ordering::Acquire) == RECOVERY_REQUESTED {
            recovery_started = Some(Instant::now());
            recovery_phase.store(RECOVERY_DRAINING, Ordering::Release);
        }
        if recovery_phase.load(Ordering::Acquire) == RECOVERY_DRAINING {
            if recovery_started
                .is_some_and(|start: Instant| start.elapsed() >= SANDBOX_CONTROL_TIMEOUT)
            {
                recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                continue;
            }
            let gate = submission_gate.load(Ordering::Acquire);
            if gate & RECOVERY_CLOSED == 0 {
                recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
            } else if gate >> ADMITTED_SHIFT == 0 {
                let sequence = transport.input_sequence().load(Ordering::Acquire);
                if input_sequence.load(Ordering::Acquire) != sequence {
                    recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                    continue;
                }
                recovery_watermark.store(sequence, Ordering::Release);
                let completed = transport.output_sequence().load(Ordering::Acquire);
                let final_block = sequence as usize % SANDBOX_RING_BLOCKS;
                let mut old_slots_pending = false;
                for old_block in 0..SANDBOX_RING_BLOCKS {
                    let input_owner = transport.input_owner_load(old_block);
                    let output_owner = transport.output_owner_load(old_block);
                    if input_owner == protocol_v2::SlotOwner::Reading as u32
                        || output_owner == protocol_v2::SlotOwner::Writing as u32
                    {
                        old_slots_pending = true;
                        continue;
                    }
                    if input_owner == protocol_v2::SlotOwner::Ready as u32 {
                        let generation = transport
                            .input_generation(old_block)
                            .load(Ordering::Acquire);
                        if generation <= sequence
                            && completed >= generation
                            && transport.input_owner_cas(
                                old_block,
                                protocol_v2::SlotOwner::Ready,
                                protocol_v2::SlotOwner::Reading,
                            )
                        {
                            let still_same = transport
                                .input_generation(old_block)
                                .load(Ordering::Acquire)
                                == generation
                                && transport.output_owner_load(old_block)
                                    != protocol_v2::SlotOwner::Writing as u32;
                            if still_same {
                                transport.mark_retired_parameter_controls(old_block);
                            }
                            transport.input_owner_store(
                                old_block,
                                if still_same {
                                    protocol_v2::SlotOwner::Empty
                                } else {
                                    protocol_v2::SlotOwner::Ready
                                },
                            );
                            if !still_same {
                                old_slots_pending = true;
                            }
                        } else if generation <= sequence {
                            old_slots_pending = true;
                        }
                    }
                    // Preserve the final S receipt for the exact certificate
                    // check below. Every other completed old output slot is
                    // acquired and retired by its own generation header.
                    if old_block != final_block
                        && transport.output_owner_load(old_block)
                            == protocol_v2::SlotOwner::Ready as u32
                        && transport.output_owner_cas(
                            old_block,
                            protocol_v2::SlotOwner::Ready,
                            protocol_v2::SlotOwner::Reading,
                        )
                    {
                        let disposition =
                            transport.read_output_header(old_block).ok().map(|header| {
                                if header.request_id > sequence {
                                    None
                                } else if header.request_id != 0
                                    && valid_output_header(
                                        &header,
                                        header.request_id,
                                        transport.session_id,
                                    )
                                {
                                    Some(true)
                                } else {
                                    Some(false)
                                }
                            });
                        match disposition {
                            Some(Some(true)) => transport
                                .output_owner_store(old_block, protocol_v2::SlotOwner::Empty),
                            Some(None) => transport
                                .output_owner_store(old_block, protocol_v2::SlotOwner::Ready),
                            _ => {
                                transport
                                    .output_owner_store(old_block, protocol_v2::SlotOwner::Ready);
                                old_slots_pending = true;
                            }
                        }
                    }
                }
                if old_slots_pending {
                    continue;
                }
                if transport.output_sequence().load(Ordering::Acquire) >= sequence {
                    let block = sequence as usize % SANDBOX_RING_BLOCKS;
                    let header_start = v2_header_offset(block);
                    let Ok(header) = protocol_v2::Header::decode(
                        &transport.mmap[header_start..header_start + V2_HEADER_BYTES],
                    ) else {
                        recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                        continue;
                    };
                    let input_owner = transport.input_owner_load(block);
                    let output_owner = transport.output_owner_load(block);
                    if input_owner == protocol_v2::SlotOwner::Reading as u32
                        || output_owner == protocol_v2::SlotOwner::Writing as u32
                    {
                        continue;
                    }
                    if input_owner == protocol_v2::SlotOwner::Ready as u32 {
                        recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                        continue;
                    }
                    let owned_output = output_owner == protocol_v2::SlotOwner::Ready as u32
                        && transport.output_owner_cas(
                            block,
                            protocol_v2::SlotOwner::Ready,
                            protocol_v2::SlotOwner::Reading,
                        );
                    let receipt_matches = if owned_output {
                        transport.read_output_header(block).is_ok_and(|receipt| {
                            valid_output_header(&receipt, sequence, transport.session_id)
                                && receipt.session_id == header.session_id
                                && receipt.stream_epoch == header.stream_epoch
                                && receipt.transport_epoch == header.transport_epoch
                                && receipt.plan_revision == header.plan_revision
                                && receipt.state_epoch == header.state_epoch
                                && receipt.input_render_start == header.input_render_start
                                && receipt.frames == header.frames
                        })
                    } else {
                        output_owner == protocol_v2::SlotOwner::Empty as u32
                            && strict_receipt_certificate.matches(sequence, &header)
                    };
                    if owned_output {
                        transport.output_owner_store(block, protocol_v2::SlotOwner::Empty);
                    } else if output_owner != protocol_v2::SlotOwner::Empty as u32 {
                        recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                        continue;
                    }
                    if !receipt_matches {
                        recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                        continue;
                    }
                    let generation = recovery_generation.fetch_add(1, Ordering::AcqRel) + 1;
                    recovery_phase.store(RECOVERY_AWAITING_ACK, Ordering::Release);
                    let request = serde_json::json!({
                        "version": 1,
                        "action": "continuity_rebase",
                        "generation": generation,
                        "session": transport.session_id,
                        "sequence": sequence,
                        "next_sequence": sequence.checked_add(1),
                        "minimum_render_start": header.input_render_start.checked_add(u64::from(header.frames)),
                        "stream": header.stream_epoch,
                        "transport": header.transport_epoch,
                        "plan": header.plan_revision,
                        "state": header.state_epoch,
                        "render_end": header.input_render_start.checked_add(u64::from(header.frames)),
                    });
                    let command = format!("{}\n", request);
                    if stdin.write_all(command.as_bytes()).is_err() || stdin.flush().is_err() {
                        recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                        break;
                    }
                    match responses_from_child.recv_timeout(SANDBOX_CONTROL_TIMEOUT) {
                        Ok(line) => {
                            if continuity_ack_matches(&line, generation, sequence, &header) {
                                // Parameter controls accepted for the pending
                                // S+1 block must survive a shorter resumed
                                // callback. Rebase their sample offsets while
                                // admission is still closed. MIDI state cannot
                                // be reconstructed safely here, so fail closed.
                                if !rebase_pending_parameter_events(&transport, sequence) {
                                    recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                                    continue;
                                }
                                recovery_ack_generation.store(generation, Ordering::Release);
                                recovery_render_minimum.store(
                                    header
                                        .input_render_start
                                        .saturating_add(u64::from(header.frames)),
                                    Ordering::Release,
                                );
                                recovery_phase.store(RECOVERY_ARMED, Ordering::Release);
                                submission_gate.fetch_and(!RECOVERY_CLOSED, Ordering::Release);
                            } else {
                                recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                            }
                        }
                        Err(_) => {
                            recovery_phase.store(RECOVERY_FAILED, Ordering::Release);
                            break;
                        }
                    }
                }
            }
        }
        if let Ok(request) = edit_state_requests.try_recv() {
            let EditStateSaveRequest {
                deadline,
                result,
                reservation,
            } = request;
            let Some(saved) = broker_save_edit_state(
                &mut stdin,
                &responses_from_child,
                &recovery_generation,
                deadline,
            ) else {
                transport.health().store(HEALTH_CRASHED, Ordering::Release);
                break;
            };
            drop(reservation);
            let _ = result.send(saved);
        }
        let (command, timeout) = match requests.recv_timeout(Duration::from_millis(10)) {
            Ok(command) => command,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if stdin.write_all(command.as_bytes()).is_err() || stdin.flush().is_err() {
            break;
        }
        let response_deadline = Instant::now() + timeout;
        let response = loop {
            let remaining = response_deadline.saturating_duration_since(Instant::now());
            match responses_from_child.recv_timeout(remaining) {
                Ok(response)
                    if !response.is_empty()
                        && !is_replayed_continuity_ack(
                            &response,
                            recovery_generation.load(Ordering::Acquire),
                        ) =>
                {
                    break response;
                }
                Ok(_) => continue,
                Err(_) => break String::new(),
            }
        };
        if response.is_empty() {
            break;
        }
        if responses.send(response.trim().to_owned()).is_err() {
            break;
        }
    }
}

struct SandboxSubmissionGuard<'a>(&'a AtomicUsize);
impl Drop for SandboxSubmissionGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(4, Ordering::Release);
    }
}

const CLAP_RESERVED: u64 = u64::MAX - 2;
struct ClapReservation<'a>(&'a AtomicU64, u64);
impl Drop for ClapReservation<'_> {
    fn drop(&mut self) {
        self.0.store(self.1, Ordering::Release);
    }
}

impl SandboxGainChain {
    /// Publishes the same vendor-only editor event as a preset change in the child.
    #[cfg(feature = "test-activation-publisher")]
    pub fn publish_external_state_for_test(&self) {
        self.transport.publish_editor_event(
            SandboxEditorEventKind::ExternalState as u32,
            0,
            0.0,
            0,
        );
    }

    /// Arms the bounded admission barrier; call only when no submission is in flight.
    #[cfg(feature = "test-activation-publisher")]
    pub fn arm_submission_barrier_for_test(&self) {
        self.submission_test_barrier
            .admitted
            .store(false, Ordering::Release);
        self.submission_test_barrier
            .released
            .store(false, Ordering::Release);
        self.submission_test_barrier
            .enabled
            .store(true, Ordering::Release);
    }

    /// Observes admission before publication.
    #[cfg(feature = "test-activation-publisher")]
    pub fn submission_barrier_admitted_for_test(&self) -> bool {
        self.submission_test_barrier
            .admitted
            .load(Ordering::Acquire)
    }

    /// Releases the bounded barrier and disarms it for later callbacks.
    #[cfg(feature = "test-activation-publisher")]
    pub fn release_submission_barrier_for_test(&self) {
        self.submission_test_barrier
            .enabled
            .store(false, Ordering::Release);
        self.submission_test_barrier
            .released
            .store(true, Ordering::Release);
    }

    /// Reads the actual frozen publication watermark, or None while unset.
    #[cfg(feature = "test-activation-publisher")]
    pub fn quiesce_watermark_for_test(&self) -> Option<u64> {
        let value = self.quiesce_watermark.load(Ordering::Acquire);
        (value != QUIESCE_WATERMARK_UNSET).then_some(value)
    }

    /// Reads the exact watermark validated by the actual receipt branch.
    #[cfg(feature = "test-activation-publisher")]
    pub fn validated_watermark_for_test(&self) -> u64 {
        self.validated_watermark_for_test.load(Ordering::Acquire)
    }

    /// Reads the last submitted legacy transport snapshot without consuming it.
    #[cfg(feature = "test-activation-publisher")]
    pub fn last_transport_for_test(&self) -> Option<SandboxTransportInfo> {
        let sequence = self.transport.input_sequence().load(Ordering::Acquire);
        (sequence != 0)
            .then(|| {
                self.transport
                    .try_read_transport_info(sequence as usize % SANDBOX_RING_BLOCKS)
            })
            .flatten()
    }

    /// Configures the deterministic quiescence-test tenant gate for graph compilation.
    #[doc(hidden)]
    pub fn set_quiescence_test_gate_path_for_test(path: Option<&Path>) {
        let gate = QUIESCENCE_TEST_GATE_PATH.get_or_init(|| Mutex::new(None));
        *gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = path.map(Path::to_path_buf);
        if let Some(gates) = QUIESCENCE_TEST_GATE_PATHS.get() {
            gates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
        }
    }

    /// Queues separate deterministic gates for successive quiescence test tenants.
    #[doc(hidden)]
    pub fn set_quiescence_test_gate_paths_for_test(paths: &[PathBuf]) {
        let gates = QUIESCENCE_TEST_GATE_PATHS.get_or_init(|| Mutex::new(Default::default()));
        *gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = paths.iter().cloned().collect();
    }

    /// Takes the next queued gate, falling back to the single configured gate.
    #[doc(hidden)]
    pub fn take_quiescence_test_gate_path_for_test() -> Option<PathBuf> {
        if let Some(path) = QUIESCENCE_TEST_GATE_PATHS
            .get()
            .and_then(|gates| gates.lock().ok().and_then(|mut gates| gates.pop_front()))
        {
            return Some(path);
        }
        Self::quiescence_test_gate_path_for_test()
    }

    /// Returns the configured deterministic quiescence-test gate path.
    #[doc(hidden)]
    pub fn quiescence_test_gate_path_for_test() -> Option<PathBuf> {
        QUIESCENCE_TEST_GATE_PATH
            .get()
            .and_then(|gate| gate.lock().ok().and_then(|path| path.clone()))
    }

    /// Returns the exact spawned helper PID for tests that own the child.
    #[cfg(any(feature = "test-activation-publisher", feature = "test-control-reset"))]
    #[doc(hidden)]
    pub fn child_pid_for_test(&self) -> u32 {
        self.child.lock().unwrap().as_ref().unwrap().id()
    }

    /// Terminates and reaps the test's child without recording offline cancellation.
    #[cfg(feature = "test-control-reset")]
    #[doc(hidden)]
    pub fn terminate_child_for_test(&self) {
        let mut child = self.child.lock().unwrap();
        let child = child.as_mut().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Starts the deterministic quiescence-test child with its separate gate mapping.
    #[doc(hidden)]
    pub fn spawn_quiescence_test_tenant_with_gate(
        executable: impl AsRef<Path>,
        gate: &SandboxQuiescenceTestGate,
    ) -> Result<Self, SandboxError> {
        Self::spawn_quiescence_test_tenant_at_path(executable, gate.path())
    }

    /// Starts the deterministic quiescence-test child with an existing gate mapping.
    #[doc(hidden)]
    pub fn spawn_quiescence_test_tenant_at_path(
        executable: impl AsRef<Path>,
        gate_path: impl AsRef<Path>,
    ) -> Result<Self, SandboxError> {
        let options = SandboxPrepareOptions::default();
        Self::spawn_tenant_with_options_and_test_gate(
            executable,
            "builtin-test:dev.floatdaw.sandbox-quiescence",
            0,
            options,
            Some(gate_path.as_ref()),
        )
    }

    /// Freezes new submissions and records the last published input sequence.
    /// Called by the serialized RT callback; external publishers fail closed after observing the flag.
    pub fn begin_activation_quiesce(&self) -> u64 {
        let previous = self
            .submission_gate
            .fetch_or(ACTIVATION_CLOSED, Ordering::AcqRel);
        if previous & ACTIVATION_CLOSED != 0 {
            return self.quiesce_watermark.load(Ordering::Acquire);
        }
        self.quiesce_watermark
            .store(QUIESCE_WATERMARK_UNSET, Ordering::Release);
        let watermark = QUIESCE_WATERMARK_UNSET;
        self.quiesce_watermark.store(watermark, Ordering::Release);
        watermark
    }

    /// Returns true only when every child-owned slot through the frozen watermark is complete.
    /// Output headers are inspected only while the host has acquired Read ownership.
    pub fn poll_activation_quiesce(&self) -> bool {
        self.poll_activation_quiesce_status() == SandboxActivationQuiesceStatus::Ready
    }

    /// Polls the bounded frozen barrier and distinguishes an invalid receipt from pending work.
    pub fn poll_activation_quiesce_status(&self) -> SandboxActivationQuiesceStatus {
        let status = self.poll_activation_quiesce_status_with_output(false);
        if status == SandboxActivationQuiesceStatus::Ready {
            self.discard_quiesced_output();
        }
        status
    }

    /// Polls like [`Self::poll_activation_quiesce_status`] but leaves a valid final
    /// output in place. Other children may still refuse the activation. The old
    /// graph then keeps playing and owes that output, and a retry must find it.
    /// Call [`Self::discard_quiesced_output`] once every child is ready.
    pub fn poll_activation_quiesce_deferring_discard(&self) -> SandboxActivationQuiesceStatus {
        self.poll_activation_quiesce_status_with_output(false)
    }

    /// Releases the validated final output that a replacement stream must not play.
    /// Does nothing before the barrier is ready or when no output is left.
    pub fn discard_quiesced_output(&self) {
        if !self.quiesce_complete.load(Ordering::Acquire) {
            return;
        }
        let watermark = self.quiesce_watermark.load(Ordering::Acquire);
        if !self.transport.begin_output_read_for_quiesce(watermark) {
            return;
        }
        // The activation can still be cancelled. Keep the proof for the next one.
        if let Ok(header) = self
            .transport
            .read_output_header(watermark as usize % SANDBOX_RING_BLOCKS)
        {
            self.activation_receipt_certificate.store(&header);
        }
        self.transport.end_output_read(watermark);
    }

    /// Checks the same barrier but retains its final validated READY output for
    /// the next process call. Only a caller retaining the exact streaming FIFO
    /// and render clock across adoption may use this; no new work is admitted.
    pub fn poll_activation_quiesce_preserving_output(&self) -> SandboxActivationQuiesceStatus {
        self.poll_activation_quiesce_status_with_output(true)
    }

    fn poll_activation_quiesce_status_with_output(
        &self,
        retains_stream: bool,
    ) -> SandboxActivationQuiesceStatus {
        if self.quiesce_recreate_required.load(Ordering::Acquire) {
            return SandboxActivationQuiesceStatus::RecreateRequired;
        }
        if self.quiesce_complete.load(Ordering::Acquire) {
            return SandboxActivationQuiesceStatus::Ready;
        }
        let gate = self.submission_gate.load(Ordering::Acquire);
        if gate & ACTIVATION_CLOSED == 0 || gate >> ADMITTED_SHIFT != 0 {
            return SandboxActivationQuiesceStatus::Pending;
        }
        let mut watermark = self.quiesce_watermark.load(Ordering::Acquire);
        if watermark == QUIESCE_WATERMARK_UNSET {
            let published = self.transport.input_sequence().load(Ordering::Acquire);
            let _ = self.quiesce_watermark.compare_exchange(
                QUIESCE_WATERMARK_UNSET,
                published,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            watermark = self.quiesce_watermark.load(Ordering::Acquire);
        }
        if self.transport.input_sequence().load(Ordering::Acquire) != watermark {
            return SandboxActivationQuiesceStatus::Pending;
        }
        let completed = self.transport.output_sequence().load(Ordering::Acquire);
        for block in 0..SANDBOX_RING_BLOCKS {
            let input = self.transport.input_owner_load(block);
            let output = self.transport.output_owner_load(block);
            if input == protocol_v2::SlotOwner::Reading as u32
                || output == protocol_v2::SlotOwner::Writing as u32
            {
                return SandboxActivationQuiesceStatus::Pending;
            }
        }
        for block in 0..SANDBOX_RING_BLOCKS {
            let input = self.transport.input_owner_load(block);
            if input == protocol_v2::SlotOwner::Ready as u32 {
                let generation = self
                    .transport
                    .input_generation(block)
                    .load(Ordering::Acquire);
                if generation <= watermark
                    && completed >= generation
                    && self.transport.input_owner_cas(
                        block,
                        protocol_v2::SlotOwner::Ready,
                        protocol_v2::SlotOwner::Reading,
                    )
                {
                    let still_skipped = self
                        .transport
                        .input_generation(block)
                        .load(Ordering::Acquire)
                        == generation
                        && self.transport.output_owner_load(block)
                            != protocol_v2::SlotOwner::Writing as u32;
                    if still_skipped {
                        self.transport.mark_retired_parameter_controls(block);
                    }
                    self.transport.input_owner_store(
                        block,
                        if still_skipped {
                            protocol_v2::SlotOwner::Empty
                        } else {
                            protocol_v2::SlotOwner::Ready
                        },
                    );
                    if still_skipped {
                        self.quiesce_recreate_required
                            .store(true, Ordering::Release);
                        return SandboxActivationQuiesceStatus::RecreateRequired;
                    }
                }
                return SandboxActivationQuiesceStatus::Pending;
            }
        }
        if watermark == 0 {
            self.quiesce_complete.store(true, Ordering::Release);
            return SandboxActivationQuiesceStatus::Ready;
        }
        if self.transport.output_sequence().load(Ordering::Acquire) < watermark {
            // The CLAP worker deliberately retires the stop/seek packet instead
            // of rendering it. A retained stream needs no output for that packet.
            // Wait for reset completion and certain manual controls. Once set,
            // quiesce_complete also serves later candidates on this closed gate,
            // even without retention. It grants no capture token or output receipt.
            //
            // VST3 and AU workers drop that packet too. They must also have
            // accepted its epoch, which a child that never resets does not do.
            // Their replacement stream discards the prior receipt anyway, so
            // retention is not required.
            let packet_retired_by_reset = if self.clap_child {
                retains_stream
            } else {
                self.transport.pending_epoch_reset().is_none()
                    && self
                        .transport
                        .atomic_u32(EPOCH_ACCEPTED_VALID)
                        .load(Ordering::Acquire)
                        != 0
                    && self
                        .transport
                        .atomic_u64(EPOCH_ACCEPTED_TARGET)
                        .load(Ordering::Acquire)
                        == self
                            .transport
                            .atomic_u64(
                                INPUT_TRANSPORT_EPOCH_BASE
                                    + watermark as usize % SANDBOX_RING_BLOCKS * 8,
                            )
                            .load(Ordering::Acquire)
            };
            if packet_retired_by_reset
                && self
                    .transport
                    .retired_input_sequence()
                    .load(Ordering::Acquire)
                    == watermark
                && self.transport.epoch_gate().load(Ordering::Acquire) & EPOCH_GATE_BARRIER == 0
                && self.transport.require_certain_parameter_controls().is_ok()
            {
                self.quiesce_complete.store(true, Ordering::Release);
                return SandboxActivationQuiesceStatus::Ready;
            }
            return SandboxActivationQuiesceStatus::Pending;
        }
        let block = watermark as usize % SANDBOX_RING_BLOCKS;
        let input_stream = self
            .transport
            .input_stream_epoch(block)
            .load(Ordering::Acquire);
        let input_render = self
            .transport
            .input_render_start(block)
            .load(Ordering::Acquire);
        let input_transport = self
            .transport
            .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
            .load(Ordering::Acquire);
        let input_plan = self
            .transport
            .atomic_u64(INPUT_PLAN_REVISION_BASE + block * 8)
            .load(Ordering::Acquire);
        let input_state = self
            .transport
            .atomic_u64(INPUT_STATE_EPOCH_BASE + block * 8)
            .load(Ordering::Acquire);
        let input_delivery = self
            .transport
            .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
            .load(Ordering::Acquire);
        let expected_render_end = input_render.saturating_add(u64::from(
            self.transport
                .input_frame_count(block)
                .load(Ordering::Acquire),
        ));
        let wrapper_context_matches = input_stream == self.stream_epoch.load(Ordering::Acquire)
            && expected_render_end == self.render_cursor.load(Ordering::Acquire);
        let accepted_native_epoch_matches = !self.reset_requires_control_thread
            || (self
                .transport
                .atomic_u32(EPOCH_ACCEPTED_VALID)
                .load(Ordering::Acquire)
                != 0
                && self
                    .transport
                    .atomic_u64(EPOCH_ACCEPTED_TARGET)
                    .load(Ordering::Acquire)
                    == input_transport
                && self.transport.pending_epoch_reset().is_none()
                && self.transport.epoch_gate().load(Ordering::Acquire) & EPOCH_GATE_BARRIER == 0);
        if !self.transport.begin_output_read_for_quiesce(watermark) {
            if self.transport.output_owner_load(block) == protocol_v2::SlotOwner::Empty as u32 {
                let cert = &self.activation_receipt_certificate;
                let certified = wrapper_context_matches
                    && accepted_native_epoch_matches
                    && self
                        .transport
                        .input_generation(block)
                        .load(Ordering::Acquire)
                        == watermark
                    && cert.sequence.load(Ordering::Acquire) == watermark
                    && cert.session.load(Ordering::Relaxed) == self.transport.session_id
                    && cert.stream.load(Ordering::Relaxed) == input_stream
                    && cert.transport.load(Ordering::Relaxed) == input_transport
                    && cert.plan.load(Ordering::Relaxed) == input_plan
                    && cert.state.load(Ordering::Relaxed) == input_state
                    && cert.render_start.load(Ordering::Relaxed) == input_render
                    && cert.delivery_start.load(Ordering::Relaxed) == input_delivery
                    && cert.frames.load(Ordering::Relaxed)
                        == u64::from(
                            self.transport
                                .input_frame_count(block)
                                .load(Ordering::Acquire),
                        )
                    && cert.layout.load(Ordering::Relaxed) == 1
                    && cert.status.load(Ordering::Relaxed) == 0;
                if certified {
                    #[cfg(feature = "test-activation-publisher")]
                    self.validated_watermark_for_test
                        .store(watermark, Ordering::Release);
                    self.quiesce_complete.store(true, Ordering::Release);
                    return SandboxActivationQuiesceStatus::Ready;
                }
                self.quiesce_recreate_required
                    .store(true, Ordering::Release);
                return SandboxActivationQuiesceStatus::RecreateRequired;
            }
            return SandboxActivationQuiesceStatus::Pending;
        }
        let header = self.transport.read_output_header(block);
        let valid = wrapper_context_matches
            && accepted_native_epoch_matches
            && self
                .transport
                .output_block_sequence(block)
                .load(Ordering::Acquire)
                == watermark
            && header.as_ref().is_ok_and(|h| {
                valid_output_header(h, watermark, self.transport.session_id)
                    && h.status == 0
                    && h.stream_epoch == input_stream
                    && h.transport_epoch == input_transport
                    && h.plan_revision == input_plan
                    && h.state_epoch == input_state
                    && h.input_render_start == input_render
                    && h.delivery_render_start == input_delivery
            });
        if valid {
            // The frozen publisher and completed child cannot rewrite this slot.
            // Return Read ownership to Ready, not Empty: a retained stream, or the
            // old graph after a refusal, still owes this exact receipt to its FIFO.
            self.transport
                .output_owner_store(block, protocol_v2::SlotOwner::Ready);
        } else {
            self.transport.end_output_read(watermark);
        }
        if valid {
            #[cfg(feature = "test-activation-publisher")]
            self.validated_watermark_for_test
                .store(watermark, Ordering::Release);
            self.quiesce_complete.store(true, Ordering::Release);
            SandboxActivationQuiesceStatus::Ready
        } else {
            self.quiesce_recreate_required
                .store(true, Ordering::Release);
            SandboxActivationQuiesceStatus::RecreateRequired
        }
    }

    /// Reopens submissions after the caller has fully checked activation safety.
    pub fn resume_activation_quiesce(&self) {
        self.quiesce_complete.store(false, Ordering::Relaxed);
        self.quiesce_recreate_required
            .store(false, Ordering::Release);
        self.submission_gate
            .fetch_and(!ACTIVATION_CLOSED, Ordering::Release);
    }

    /// Reports whether the broker acknowledged the current recovery generation.
    #[doc(hidden)]
    pub fn recovery_ready(&self) -> bool {
        self.recovery_phase.load(Ordering::Acquire) == RECOVERY_ARMED
            && self.recovery_ack_generation.load(Ordering::Acquire)
                == self.recovery_generation.load(Ordering::Acquire)
    }

    /// Allows the graph to submit actual packets after the broker arms recovery.
    #[doc(hidden)]
    pub fn recovery_admits_submission(&self) -> bool {
        matches!(
            self.recovery_phase.load(Ordering::Acquire),
            RECOVERY_ARMED | RECOVERY_AWAITING_RECEIPT
        )
    }

    /// Observe the worker pause before sending a test control command.
    #[doc(hidden)]
    pub fn clap_restart_paused_for_test(&self) -> bool {
        self.clap_child
            && self
                .transport
                .restart_component_flags()
                .load(Ordering::Acquire)
                & RESTART_PAUSED
                != 0
    }

    /// Non-RT test observation. send_control locks the receiver only after
    /// enqueueing the command. No extra signalling is needed on the audio path.
    #[doc(hidden)]
    pub fn waiting_for_clap_restart_for_test(&self) -> bool {
        self.clap_child
            && matches!(
                self.control_rx.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            )
            && self.clap_restart_paused_for_test()
    }

    /// Returns the actual input sequence frozen by the recovery broker.
    #[doc(hidden)]
    pub fn recovery_watermark_for_test(&self) -> u64 {
        self.recovery_watermark.load(Ordering::Acquire)
    }

    /// Returns the minimum render coordinate authorized for the first resumed packet.
    #[doc(hidden)]
    pub fn recovery_render_minimum_for_test(&self) -> u64 {
        self.recovery_render_minimum.load(Ordering::Acquire)
    }

    /// Returns the count of frames the most recent receipt can actually deliver.
    #[doc(hidden)]
    pub fn recovery_priming_frames(&self) -> usize {
        self.last_block_frames
            .load(Ordering::Acquire)
            .min(self.block_frames)
    }

    /// Reports whether this chain is outside its normal running phase.
    #[doc(hidden)]
    pub fn recovery_pending(&self) -> bool {
        self.recovery_phase.load(Ordering::Acquire) != RECOVERY_RUNNING
    }

    fn begin_submission(&self) -> Option<SandboxSubmissionGuard<'_>> {
        let state = self.submission_gate.load(Ordering::Acquire);
        if state & (ACTIVATION_CLOSED | RECOVERY_CLOSED) != 0
            || state >> ADMITTED_SHIFT == usize::MAX >> ADMITTED_SHIFT
        {
            return None;
        }
        self.submission_gate
            .compare_exchange(
                state,
                state + ADMITTED_ONE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .ok()
            .map(|_| SandboxSubmissionGuard(&self.submission_gate))
    }

    /// Returns submitted test-tenant audio requests.
    #[doc(hidden)]
    pub fn input_submission_sequence_for_test(&self) -> u64 {
        self.transport.input_sequence().load(Ordering::Acquire)
    }

    /// Last publish-to-child-start latency, for opt-in Unix benchmark probes.
    #[cfg(all(feature = "wake-latency-probe", unix))]
    #[doc(hidden)]
    pub fn input_start_latency_ns_for_test(&self) -> u64 {
        self.transport
            .atomic_u64(DOORBELL_BASE + 32)
            .load(Ordering::Acquire)
    }
    /// Model native fixed-quantum admission in an in-process graph test.
    #[cfg(feature = "test-control-reset")]
    pub fn fixed_quantum_for_test(&mut self) {
        self.subspan_qualification = SubspanQualification::default();
    }

    /// Cancel the current offline pass after enqueueing its next reset request.
    #[cfg(feature = "test-control-reset")]
    pub fn cancel_when_reset_submitted_for_test(&self) {
        self.cancel_when_reset_submitted_for_test
            .store(true, Ordering::Release);
    }

    /// Reports whether a pending offline receipt wait observed cancellation.
    #[cfg(feature = "test-control-reset")]
    #[doc(hidden)]
    pub fn take_offline_receipt_wait_cancelled_for_test(&self) -> bool {
        self.offline_receipt_wait_cancelled_for_test
            .swap(false, Ordering::AcqRel)
    }

    /// Drive a VST3 instrument's ring without scheduling a worker or loading the SDK.
    #[cfg(feature = "test-control-reset")]
    pub fn vst3_instrument_for_test() -> Self {
        let mut chain = Self::local_fallback(0);
        chain.cross_process = true;
        chain.reset_requires_control_thread = true;
        chain.is_instrument = true;
        chain.accepts_midi = true;
        chain.bus_inputs.clear();
        assert!(!chain.transport.observe_timeline_epoch(0));
        chain
    }

    /// Retire the first changed packet, leaving control completion to the test.
    #[cfg(all(feature = "test-control-reset", feature = "vst3-child"))]
    pub fn request_instrument_reset_for_test(&self) {
        let seq = self.input_submission_sequence_for_test();
        assert!(self.transport.begin_output_block(seq));
        assert!(
            self.transport
                .request_vst3_reset_if_changed(seq, self.input_epoch(seq))
        );
    }

    /// Finish the pending reset and report whether its first packet still exists.
    #[cfg(feature = "test-control-reset")]
    pub fn finish_instrument_reset_for_test(&self, first: u64) -> bool {
        let t = &self.transport;
        let epoch = t.pending_epoch_reset().unwrap();
        assert!(t.begin_epoch_barrier());
        t.retire_ready_inputs();
        t.complete_epoch_reset(epoch);
        t.end_epoch_barrier();
        assert!(t.rebase_producer_after_epoch_ack(epoch));
        t.input_generation(first as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            == first
    }

    /// Give a local test fixture a reset broker that receives but never replies.
    #[cfg(feature = "test-control-reset")]
    pub fn with_unresponsive_reset_for_test(mut self) -> Self {
        let (requests, commands) = std::sync::mpsc::sync_channel(1);
        let (replies, responses) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            for _ in commands {}
            drop(replies);
        });
        self.cross_process = true;
        self.control_tx = Mutex::new(Some(requests));
        self.control_rx = Mutex::new(Some(responses));
        self
    }

    /// Hold a local fixture before the broker admits recovery submissions.
    #[cfg(feature = "test-control-reset")]
    pub fn block_recovery_for_test(&self) {
        self.recovery_phase
            .store(RECOVERY_REQUESTED, Ordering::Release);
    }

    /// Recreate the VST3 interval after acknowledgement but before worker resume.
    /// The fixture must be idle and its test must own the only callback driver.
    #[cfg(feature = "test-control-reset")]
    pub fn hold_reset_barrier_for_test(&self) -> impl Fn() + Send + Sync + 'static {
        assert!(self.input_reset_completed_for_test());
        assert!(self.transport.begin_epoch_barrier());
        let transport = Arc::clone(&self.transport);
        move || transport.end_epoch_barrier()
    }

    /// Observes a dropped input after its reset acknowledgement, without polling admission.
    #[doc(hidden)]
    pub fn input_reset_completed_for_test(&self) -> bool {
        let seq = self.input_submission_sequence_for_test();
        seq != 0
            && self
                .transport
                .retired_input_sequence()
                .load(Ordering::Acquire)
                == seq
            && self
                .transport
                .atomic_u32(EPOCH_ACCEPTED_VALID)
                .load(Ordering::Acquire)
                != 0
            && self.automation_epoch_is_ready(self.input_epoch(seq))
    }

    /// Checks ownership of the final output slot, not just its publication watermark.
    #[doc(hidden)]
    pub fn final_output_ready_for_test(&self) -> bool {
        self.transport
            .has_output_block(self.input_submission_sequence_for_test())
    }

    /// Observes actual helper completion without consuming receipts or changing admission.
    #[doc(hidden)]
    pub fn input_submission_completed_for_test(&self) -> bool {
        let submitted = self.transport.input_sequence().load(Ordering::Acquire);
        self.transport.output_sequence().load(Ordering::Acquire) >= submitted
            && (0..SANDBOX_RING_BLOCKS).all(|block| {
                self.transport.input_owner_load(block) != protocol_v2::SlotOwner::Reading as u32
                    && self.transport.output_owner_load(block)
                        != protocol_v2::SlotOwner::Writing as u32
            })
    }

    /// Reports the generated-MIDI routing capability of this helper path.
    pub fn generated_midi_routing(&self) -> GeneratedMidiRouting {
        GeneratedMidiRouting::Unsupported
    }

    /// Like [`Self::new`], preparing the gain tenant with explicit options.
    ///
    /// The in-process fallback keeps the default block size, so callers that
    /// depend on `block_frames` must read it back from the returned chain.
    pub fn new_with_options(latency_samples: u32, options: SandboxPrepareOptions) -> Self {
        if let Some(path) = discover_host_binary()
            && let Ok(chain) = Self::spawn_with_options(path, latency_samples, options)
        {
            return chain;
        }
        Self::local_fallback(latency_samples)
    }

    /// Creates an active sandbox gain tenant by discovering `float-plugin-host`.
    pub fn new(latency_samples: u32) -> Self {
        if let Some(path) = discover_host_binary()
            && let Ok(chain) = Self::spawn(path, latency_samples)
        {
            return chain;
        }
        Self::local_fallback(latency_samples)
    }

    /// Creates an SDK-backed VST3 tenant for any bundle, optionally selecting a class.
    ///
    /// `class_id` is a scanned 32-hex-digit Audio Module Class id. Passing
    /// `None` loads the bundle's first class, which is only unambiguous for
    /// single-class bundles.
    pub fn new_vst3(
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
    ) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_vst3(path, bundle, class_id)
    }

    /// Creates an SDK-backed VST3 tenant using the discovered host and project
    /// preparation settings.
    pub fn new_vst3_with_options(
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::new_vst3_with_offline_stop(bundle, class_id, options, None)
    }

    /// Creates a private VST3 tenant whose startup, control replies and offline blocks can stop.
    pub fn new_vst3_with_offline_stop(
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
        options: SandboxPrepareOptions,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_vst3_inner(path, bundle, class_id, options, cancelled)
    }

    /// Creates an AU tenant for the given stable AudioComponent id.
    pub fn new_au(component_id: &str) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_au(path, component_id)
    }

    /// Creates an AUv2 tenant using the discovered host and project
    /// preparation settings.
    pub fn new_au_with_options(
        component_id: &str,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::new_au_with_offline_stop(component_id, options, None)
    }

    /// Creates a private AU tenant whose startup, control replies and offline blocks can stop.
    pub fn new_au_with_offline_stop(
        component_id: &str,
        options: SandboxPrepareOptions,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_au_inner(path, component_id, options, cancelled)
    }

    /// Creates an active sandbox gain tenant using an explicit child binary.
    pub fn spawn(executable: impl AsRef<Path>, latency_samples: u32) -> Result<Self, SandboxError> {
        Self::spawn_with_options(
            executable,
            latency_samples,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates the deterministic gain tenant with an explicit preparation block size.
    pub fn spawn_with_options(
        executable: impl AsRef<Path>,
        latency_samples: u32,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options(
            executable,
            DETERMINISTIC_GAIN_TENANT,
            latency_samples,
            options,
        )
    }

    /// Creates an active sandbox tenant with an explicit test tenant id.
    pub fn spawn_tenant(
        executable: impl AsRef<Path>,
        tenant: &str,
        latency_samples: u32,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options(
            executable,
            tenant,
            latency_samples,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates an active sandbox tenant with explicit preparation settings.
    pub fn spawn_tenant_with_options(
        executable: impl AsRef<Path>,
        tenant: &str,
        latency_samples: u32,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options_and_test_gate(
            executable,
            tenant,
            latency_samples,
            options,
            None,
        )
    }

    /// Starts the deterministic quiescence-test tenant with a separate shared gate.
    #[doc(hidden)]
    pub fn spawn_quiescence_test_tenant(
        executable: impl AsRef<Path>,
        gate: &SandboxQuiescenceTestGate,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options_and_test_gate(
            executable,
            "builtin-test:dev.floatdaw.sandbox-quiescence",
            0,
            SandboxPrepareOptions::default(),
            Some(gate.path()),
        )
    }

    fn spawn_tenant_with_options_and_test_gate(
        executable: impl AsRef<Path>,
        tenant: &str,
        latency_samples: u32,
        options: SandboxPrepareOptions,
        test_gate: Option<&Path>,
    ) -> Result<Self, SandboxError> {
        let options = options.validated()?;
        let transport = SandboxTransport::create(latency_samples)?;
        transport.set_worker_preparation(options);
        let mut command = sandbox_command(executable.as_ref());
        #[cfg(windows)]
        command.env(
            "FLOAT_SANDBOX_WAKE_EVENT",
            audio_wait::event_name(transport.session_id),
        );
        command
            .arg("--tenant")
            .arg(tenant)
            .arg("--audio-shm")
            .arg(transport.path());
        if let Some(gate) = test_gate {
            command.arg("--quiescence-test-gate").arg(gate);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        contain_child(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let (child, stdin, reader, line) =
            read_ready_with_timeout(child, stdin, stdout, options.startup_timeout, None)?;
        let ready = parse_ready_json(&line).ok_or(SandboxError::Unhealthy)?;
        Ok(Self::from_transport(
            transport,
            ready,
            options.max_block_frames,
            Some(child),
            stdin,
            Some(reader),
            cfg!(feature = "test-control-reset")
                && tenant == "builtin-test:dev.floatdaw.sandbox-reset",
        )
        .with_host_executable(executable.as_ref()))
    }

    /// Creates the deterministic multi-bus tenant by discovering the host.
    ///
    /// Unlike [`Self::new`], this constructor never falls back to a local
    /// single-bus implementation because that would hide routing failures.
    pub fn new_multibus_test(options: SandboxPrepareOptions) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_multibus_test_with_options(path, 0, options)
    }

    /// Creates the deterministic multi-bus tenant with an explicit host binary.
    pub fn spawn_multibus_test(
        executable: impl AsRef<Path>,
        latency_samples: u32,
    ) -> Result<Self, SandboxError> {
        Self::spawn_multibus_test_with_options(
            executable,
            latency_samples,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates the deterministic multi-bus tenant with explicit preparation settings.
    pub fn spawn_multibus_test_with_options(
        executable: impl AsRef<Path>,
        latency_samples: u32,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options(
            executable,
            DETERMINISTIC_MULTIBUS_TENANT,
            latency_samples,
            options,
        )
    }

    /// Creates an active SDK-backed VST3 tenant using an explicit child binary and bundle path.
    pub fn spawn_vst3(
        executable: impl AsRef<Path>,
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
    ) -> Result<Self, SandboxError> {
        Self::spawn_vst3_with_options(
            executable,
            bundle,
            class_id,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates an SDK-backed VST3 tenant with explicit preparation settings.
    pub fn spawn_vst3_with_options(
        executable: impl AsRef<Path>,
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_vst3_inner(executable, bundle, class_id, options, None)
    }

    fn spawn_vst3_inner(
        executable: impl AsRef<Path>,
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
        options: SandboxPrepareOptions,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Self, SandboxError> {
        if stop_requested(cancelled.as_deref()) {
            return Err(SandboxError::Unhealthy);
        }
        let options = options.validated()?;
        let transport = SandboxTransport::create(0)?;
        transport.set_worker_preparation(options);
        let mut command = sandbox_command(executable.as_ref());
        #[cfg(windows)]
        command.env(
            "FLOAT_SANDBOX_WAKE_EVENT",
            audio_wait::event_name(transport.session_id),
        );
        command
            .arg("--tenant")
            .arg(VST3_TENANT)
            .arg("--audio-shm")
            .arg(transport.path())
            .arg("--vst3-bundle")
            .arg(bundle.as_ref());
        command
            .arg("--sample-rate")
            .arg(options.sample_rate.to_string())
            .arg("--max-block")
            .arg(options.max_block_frames.to_string())
            .arg("--ipc-v2-handshake")
            .arg(ipc_v2_handshake_json(options.max_block_frames)?)
            .arg("--vst3-process-mode")
            .arg(options.vst3_process_mode.as_str());
        if let Some(class_id) = class_id {
            command.arg("--vst3-class").arg(class_id);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        contain_child(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let (child, stdin, _reader, line) = read_ready_with_timeout(
            child,
            stdin,
            stdout,
            options.startup_timeout,
            cancelled.as_deref(),
        )?;
        let Some(ready) = parse_ready_json(&line) else {
            terminate_child(child);
            return Err(SandboxError::Unhealthy);
        };
        if let Err(error) = validate_ready_ipc_v2(&ready, options.max_block_frames) {
            terminate_child(child);
            return Err(error);
        }
        admit_vst3_ready_latency(&transport, ready.latency);
        let mut chain = Self::from_transport(
            transport,
            ready,
            options.max_block_frames,
            Some(child),
            stdin,
            Some(_reader),
            true,
        );
        chain.latency_samples = chain.dynamic_latency_samples();
        chain.set_offline_cancellation(cancelled);
        Ok(chain.with_host_executable(executable.as_ref()))
    }

    /// Creates an active AU tenant using an explicit child binary and component id.
    pub fn spawn_au(
        executable: impl AsRef<Path>,
        component_id: &str,
    ) -> Result<Self, SandboxError> {
        Self::spawn_au_with_options(executable, component_id, SandboxPrepareOptions::default())
    }

    /// Creates an AUv2 tenant with explicit preparation settings.
    pub fn spawn_au_with_options(
        executable: impl AsRef<Path>,
        component_id: &str,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_au_inner(executable, component_id, options, None)
    }

    fn spawn_au_inner(
        executable: impl AsRef<Path>,
        component_id: &str,
        options: SandboxPrepareOptions,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Self, SandboxError> {
        if stop_requested(cancelled.as_deref()) {
            return Err(SandboxError::Unhealthy);
        }
        let options = options.validated()?;
        let transport = SandboxTransport::create(0)?;
        transport.set_worker_preparation(options);
        let mut command = sandbox_command(executable.as_ref());
        #[cfg(windows)]
        command.env(
            "FLOAT_SANDBOX_WAKE_EVENT",
            audio_wait::event_name(transport.session_id),
        );
        command
            .arg("--tenant")
            .arg(AU_TENANT)
            .arg("--audio-shm")
            .arg(transport.path())
            .arg("--au-id")
            .arg(component_id)
            .arg("--sample-rate")
            .arg(options.sample_rate.to_string())
            .arg("--max-block")
            .arg(options.max_block_frames.to_string())
            .arg("--ipc-v2-handshake")
            .arg(ipc_v2_handshake_json(options.max_block_frames)?)
            .arg("--offline-rendering")
            .arg(options.offline_rendering.to_string());
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        contain_child(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let (child, stdin, reader, line) = read_ready_with_timeout(
            child,
            stdin,
            stdout,
            options.startup_timeout,
            cancelled.as_deref(),
        )?;
        let Some(ready) = parse_ready_json(&line) else {
            terminate_child(child);
            return Err(SandboxError::Unhealthy);
        };
        if let Err(error) = validate_ready_ipc_v2(&ready, options.max_block_frames) {
            terminate_child(child);
            return Err(error);
        }
        // Native AU applies its own latency just like VST3. Publish READY to
        // the shared PDC source without the deterministic test tenant's clamp.
        admit_vst3_ready_latency(&transport, ready.latency);
        let mut chain = Self::from_transport(
            transport,
            ready,
            options.max_block_frames,
            Some(child),
            stdin,
            Some(reader),
            false,
        );
        chain.latency_samples = chain.dynamic_latency_samples();
        chain.set_offline_cancellation(cancelled);
        Ok(chain.with_host_executable(executable.as_ref()))
    }

    fn with_host_executable(mut self, executable: &Path) -> Self {
        self.host_executable =
            Some(std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_owned()));
        self
    }

    /// Returns the native editor's owning child and executable on the non-RT control side.
    /// Local fallback processors have no owning child. Never call this from an audio callback.
    pub fn editor_process(&self) -> Option<(u32, PathBuf)> {
        let executable = self.host_executable.as_ref()?;
        let child = self.child.lock().ok()?;
        Some((child.as_ref()?.id(), executable.clone()))
    }

    /// Captures only this child's visible plug-in content on the non-RT control side.
    /// Returns PNG bytes and their pixel dimensions. Unsupported platforms fail closed.
    pub fn editor_snapshot(&self) -> Result<(Vec<u8>, u32, u32), SandboxError> {
        let path = std::env::temp_dir().join(format!("float-editor-{}.png", uuid::Uuid::new_v4()));
        let result = (|| {
            let response = self.send_command_and_wait_timeout(
                &format!("editor_snapshot {}\n", path.display()),
                SANDBOX_EDITOR_TIMEOUT,
            )?;
            let mut parts = response.split_whitespace();
            if parts.next() != Some("ok") {
                return Err(SandboxError::Unhealthy);
            }
            let width = parts
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|n| *n > 0 && *n <= 1280)
                .ok_or(SandboxError::Unhealthy)?;
            let height = parts
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|n| *n > 0 && *n <= 1280)
                .ok_or(SandboxError::Unhealthy)?;
            let mut png = Vec::new();
            File::open(&path)?
                .take(512 * 1024 + 1)
                .read_to_end(&mut png)?;
            if png.len() > 512 * 1024
                || png.len() < 33
                || !png.starts_with(b"\x89PNG\r\n\x1a\n")
                || &png[12..16] != b"IHDR"
                || u32::from_be_bytes(
                    png[16..20]
                        .try_into()
                        .map_err(|_| SandboxError::Unhealthy)?,
                ) != width
                || u32::from_be_bytes(
                    png[20..24]
                        .try_into()
                        .map_err(|_| SandboxError::Unhealthy)?,
                ) != height
            {
                return Err(SandboxError::Unhealthy);
            }
            Ok((png, width, height))
        })();
        let _ = std::fs::remove_file(path);
        result
    }

    /// Sends one bounded, content-local input through the child's native event dispatch.
    /// Existing native gesture publication remains responsible for CommandBus edits.
    pub fn editor_input(&self, input: &PluginEditorInput) -> Result<(), SandboxError> {
        if !input.is_valid() {
            return Err(SandboxError::Unhealthy);
        }
        let args = serde_json::to_string(input).map_err(|_| SandboxError::Unhealthy)?;
        let response = self.send_command_and_wait_timeout(
            &format!("editor_input {args}\n"),
            SANDBOX_EDITOR_TIMEOUT,
        )?;
        if response == "ok" {
            Ok(())
        } else {
            Err(SandboxError::Unhealthy)
        }
    }

    /// Creates the legacy deterministic fallback used only when no child binary is available.
    pub fn local_fallback(latency_samples: u32) -> Self {
        let transport = SandboxTransport::anonymous(latency_samples)
            .expect("anonymous sandbox transport must be creatable");
        Self::from_transport(
            transport,
            ReadyMessage {
                latency: latency_samples,
                parameters: Vec::new(),
                bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
                bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
                accepts_midi: false,
                is_instrument: false,
                offline_rendering_enabled: None,
                ipc_v2: None,
                subspan_qualification: SubspanQualification::DETERMINISTIC_VARIABLE,
            },
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            None,
            None,
            None,
            false,
        )
    }

    fn from_transport(
        transport: SandboxTransport,
        ready: ReadyMessage,
        block_frames: usize,
        child: Option<Child>,
        stdin: Option<ChildStdin>,
        stdout: Option<BufReader<ChildStdout>>,
        reset_requires_control_thread: bool,
    ) -> Self {
        transport.initialize_bus_descriptors(&ready.bus_inputs, &ready.bus_outputs);
        let transport = Arc::new(transport);
        let submission_gate = Arc::new(AtomicUsize::new(0));
        let recovery_phase = Arc::new(AtomicUsize::new(RECOVERY_RUNNING));
        let recovery_generation = Arc::new(AtomicU64::new(0));
        let recovery_watermark = Arc::new(AtomicU64::new(0));
        let recovery_render_minimum = Arc::new(AtomicU64::new(0));
        let recovery_ack_generation = Arc::new(AtomicU64::new(0));
        let strict_receipt_certificate = Arc::new(StrictReceiptCertificate::new());
        let input_sequence = Arc::new(AtomicU64::new(0));
        let cross_process = child.is_some();
        let (control_tx, control_rx, edit_state_tx) = match (stdin, stdout) {
            (Some(stdin), Some(stdout)) => {
                // Keep the sole stdout reader off the broker's control path. A
                // bounded channel lets recovery ACK waits time out without
                // leaving a blocking read that could consume a later Save reply.
                let (child_response_tx, child_response_rx) =
                    std::sync::mpsc::sync_channel::<String>(1);
                std::thread::spawn(move || {
                    let mut stdout = stdout;
                    while let Ok(Some(line)) = read_bounded_line(&mut stdout) {
                        if child_response_tx.send(line).is_err() {
                            break;
                        }
                    }
                });
                let (request_tx, request_rx) = std::sync::mpsc::sync_channel(1);
                let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
                let (edit_state_tx, edit_state_rx) = std::sync::mpsc::sync_channel(1);
                std::thread::spawn({
                    let transport = Arc::clone(&transport);
                    let submission_gate = Arc::clone(&submission_gate);
                    let recovery_phase = Arc::clone(&recovery_phase);
                    let recovery_generation = Arc::clone(&recovery_generation);
                    let recovery_watermark = Arc::clone(&recovery_watermark);
                    let recovery_render_minimum = Arc::clone(&recovery_render_minimum);
                    let recovery_ack_generation = Arc::clone(&recovery_ack_generation);
                    let strict_receipt_certificate = Arc::clone(&strict_receipt_certificate);
                    let input_sequence = Arc::clone(&input_sequence);
                    move || {
                        control_broker(ControlBrokerContext {
                            stdin,
                            responses_from_child: child_response_rx,
                            requests: request_rx,
                            edit_state_requests: edit_state_rx,
                            responses: response_tx,
                            transport,
                            submission_gate,
                            recovery_phase,
                            recovery_generation,
                            recovery_watermark,
                            recovery_render_minimum,
                            recovery_ack_generation,
                            strict_receipt_certificate,
                            input_sequence,
                        })
                    }
                });
                (Some(request_tx), Some(response_rx), Some(edit_state_tx))
            }
            _ => (None, None, None),
        };
        Self {
            latency_samples: ready.latency.min(MAX_SANDBOX_LATENCY_SAMPLES as u32)
                + SANDBOX_TRANSPORT_LATENCY_BLOCKS * block_frames as u32,
            block_frames,
            subspan_qualification: ready.subspan_qualification,
            transport,
            child: Mutex::new(child),
            host_executable: None,
            clap_restoring: Default::default(),
            clap_initial: Default::default(),
            clap_child: false,
            clap_pending: Vec::new(),
            native_restore_pending: AtomicBool::new(false),
            native_restores: Default::default(),
            clap_delivery_failed: std::sync::atomic::AtomicBool::new(false),

            cross_process,
            reset_requires_control_thread,
            offline_cancelled: Mutex::new(None),
            retired_after_offline_cancel: AtomicBool::new(false),
            monitor: Mutex::new(SandboxHealthMonitor::new()),
            input_sequence,
            submission_gate,
            recovery_phase,
            recovery_generation,
            recovery_watermark,
            recovery_render_minimum,
            recovery_ack_generation,
            strict_receipt_certificate,
            activation_receipt_certificate: StrictReceiptCertificate::new(),
            activation_certificate_writer: std::sync::atomic::AtomicBool::new(false),
            #[cfg(any(test, feature = "test-activation-publisher"))]
            submission_test_barrier: SubmissionTestBarrier::default(),
            quiesce_watermark: AtomicU64::new(0),
            quiesce_complete: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "test-activation-publisher")]
            validated_watermark_for_test: AtomicU64::new(0),
            quiesce_recreate_required: std::sync::atomic::AtomicBool::new(false),
            capture_gap_latched: std::sync::atomic::AtomicBool::new(false),
            midi_input_revision: AtomicU64::new(0),
            stream_epoch: AtomicU64::new(1),
            render_cursor: AtomicU64::new(0),
            output_sequence: AtomicU64::new(0),
            offline_render_base: AtomicU64::new(0),
            staged_generated: std::array::from_fn(|_| AtomicBool::new(false)),
            staged_base_gain: AtomicU64::new(1.0_f64.to_bits()),
            last_block_frames: AtomicUsize::new(0),
            last_block_valid: std::sync::atomic::AtomicBool::new(false),
            event_offset_base: AtomicU32::new(0),
            editor_read_sequence: AtomicU64::new(0),
            editor_gesture_state: Mutex::new(SandboxEditorGestureState::default()),
            editor_restore_revision: AtomicU64::new(0),
            reflected_state: Mutex::new(None),
            editor_opened: std::sync::atomic::AtomicBool::new(false),
            editor_uncertainty_revision: AtomicU64::new(0),
            active_editor_restores: AtomicUsize::new(0),
            last_event_offset: AtomicU32::new(u32::MAX),
            last_event_id: AtomicU32::new(u32::MAX),
            underruns: AtomicU64::new(0),
            local_delay_cursor: AtomicUsize::new(0),
            local_delay_left: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            local_delay_right: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            input_block: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            output_block: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            plugin_parameters: ready.parameters,
            bus_inputs: ready.bus_inputs,
            bus_outputs: ready.bus_outputs,
            accepts_midi: ready.accepts_midi,
            is_instrument: ready.is_instrument,
            offline_rendering_enabled: ready.offline_rendering_enabled,
            control_tx: Mutex::new(control_tx),
            control_rx: Mutex::new(control_rx),
            control_request_lock: Mutex::new(()),
            #[cfg(feature = "test-control-reset")]
            cancel_when_reset_submitted_for_test: AtomicBool::new(false),
            #[cfg(feature = "test-control-reset")]
            offline_receipt_wait_cancelled_for_test: AtomicBool::new(false),
            edit_state_tx,
            edit_state_in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Returns the parameters supported by the child process plug-in.
    pub fn plugin_parameters(&self) -> &[SandboxParameterInfo] {
        &self.plugin_parameters
    }

    /// Returns whether the child confirmed the requested offline render mode.
    ///
    /// `None` means the child was not asked to use offline mode or predates
    /// this readiness field. `Some(false)` identifies an explicit realtime
    /// fallback by a backend that does not support offline rendering.
    pub fn offline_rendering_enabled(&self) -> Option<bool> {
        self.offline_rendering_enabled
    }

    /// Replaces the reported bus layout, role and parameters of an in-process
    /// chain so host qualification of native READY shapes (mono main buses,
    /// adapters that report every output as main, AU instrument parameters)
    /// can be tested without the native plug-in.
    /// Never used for a child-backed chain; tests only.
    #[doc(hidden)]
    pub fn with_reported_layout_for_test(
        mut self,
        inputs: Vec<SandboxBusDescriptor>,
        outputs: Vec<SandboxBusDescriptor>,
        is_instrument: bool,
        accepts_midi: bool,
        parameters: Vec<SandboxParameterInfo>,
    ) -> Self {
        assert!(
            !self.cross_process,
            "test layouts never replace a child READY"
        );
        self.plugin_parameters = parameters;
        self.bus_inputs = inputs;
        self.bus_outputs = outputs;
        self.is_instrument = is_instrument;
        self.accepts_midi = accepts_midi;
        self
    }

    /// Moves the child-published dynamic latency, as a native plug-in does when
    /// its persisted state or a parameter changes its latency after READY.
    /// Tests only; the child's physical delay is not changed.
    #[doc(hidden)]
    pub fn add_child_delay_for_test(&self, frames: u32) {
        self.transport
            .child_delay_samples()
            .fetch_add(frames, Ordering::AcqRel);
    }

    /// Returns the fixed input and sidechain bus layout reported by the child.
    pub fn input_bus_descriptors(&self) -> &[SandboxBusDescriptor] {
        &self.bus_inputs
    }

    /// Returns the fixed output and auxiliary bus layout reported by the child.
    pub fn output_bus_descriptors(&self) -> &[SandboxBusDescriptor] {
        &self.bus_outputs
    }

    /// Whether the hosted plug-in consumes note and controller events.
    ///
    /// Queueing MIDI for a plug-in that has nowhere to put it is wasted work,
    /// and treating every sandbox tenant as MIDI-capable made a MIDI track with
    /// a plain audio effect lose its preview tone.
    pub const fn accepts_midi(&self) -> bool {
        self.accepts_midi
    }

    /// Whether the hosted plug-in generates audio from note events.
    ///
    /// A track whose chain holds one of these must stop rendering its built-in
    /// MIDI preview tone: the instrument is the sound source.
    pub const fn is_instrument(&self) -> bool {
        self.is_instrument
    }

    /// Records which persisted state the child now reflects: the blob it was
    /// restored from, or the blob a capture of it was stored as.
    pub fn set_reflected_state(&self, hash: Option<String>) {
        if let Ok(mut reflected) = self.reflected_state.lock() {
            *reflected = Some(hash);
        }
    }

    /// Whether the plug-in's own window was opened for this child.
    pub fn editor_was_opened(&self) -> bool {
        self.editor_opened.load(Ordering::Acquire)
    }

    /// Whether replacing this processor could lose edits outside the project.
    /// Unlike a capture token, this check needs no stopped DSP boundary. Normal
    /// host parameter writes and asynchronous preset restores are not user edits.
    pub fn may_have_vendor_edits(&self) -> bool {
        let state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.editor_was_opened()
            || state.uncertain
            || state.authoritative_capture_required
            || self
                .transport
                .atomic_u64(EDITOR_VENDOR_SEQUENCE)
                .load(Ordering::Acquire)
                != state.captured_vendor_sequence
    }

    /// Persisted state the child reflects, or `None` when the host never
    /// recorded one (for example a chain built outside the graph compiler).
    pub fn reflected_state(&self) -> Option<Option<String>> {
        self.reflected_state
            .lock()
            .ok()
            .and_then(|reflected| reflected.clone())
    }

    /// File-read and CPU counters of the child process, where the platform
    /// reports them. In-process test chains have no child and return `None`.
    pub fn process_activity(&self) -> Option<process_activity::ProcessActivity> {
        let child = self.child.lock().ok()?;
        process_activity::sample(child.as_ref()?)
    }

    /// Returns the maximum block size negotiated during preparation.
    pub const fn block_frames(&self) -> usize {
        self.block_frames
    }

    /// Prepares a block identity from the wrapper-owned stream and render coordinates.
    ///
    /// This bounded, allocation-free snapshot is intended for the audio producer. A
    /// concurrent stream reset makes the snapshot unusable and returns `None`.
    /// The caller supplies transport, plan, and state identities; zero is a valid
    /// state epoch for legacy processors.
    pub fn prepare_block_context(
        &self,
        frames: usize,
        transport_epoch: u64,
        plan_revision: u64,
        state_epoch: u64,
    ) -> Option<SandboxBlockContext> {
        if frames == 0 || frames > self.block_frames {
            return None;
        }
        let stream_epoch = self.stream_epoch.load(Ordering::Acquire);
        let render_start = self.render_cursor.load(Ordering::Acquire);
        render_start.checked_add(u64::try_from(frames).ok()?)?;
        let latency = u64::try_from(frames)
            .ok()?
            .checked_mul(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS))?;
        let delivery_render_start = render_start.checked_add(latency)?;
        if stream_epoch == 0 || self.stream_epoch.load(Ordering::Acquire) != stream_epoch {
            return None;
        }
        Some(SandboxBlockContext {
            session_id: self.transport.session_id,
            stream_epoch,
            transport_epoch,
            plan_revision,
            state_epoch,
            render_start,
            delivery_render_start,
        })
    }

    /// Binds the current serialized offline pass's cancellation token, or clears
    /// the association for an uncancellable pass. Never call from an RT callback.
    pub fn set_offline_cancellation(&self, cancelled: Option<Arc<AtomicBool>>) {
        *self
            .offline_cancelled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = cancelled;
    }

    /// Whether the host ended this tenant to cancel an in-flight offline control request.
    /// Unlike a crash or timeout, this tenant can be replaced on the next offline pass.
    pub fn retired_after_offline_cancel(&self) -> bool {
        self.retired_after_offline_cancel.load(Ordering::Acquire)
    }

    fn offline_cancellation(&self) -> Option<Arc<AtomicBool>> {
        self.offline_cancelled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    // Only the caller observes the pause bit. The broker must not independently
    // expire the same request while the child is restarting. Killing on caller
    // timeout closes stdout, so no later request can consume a stale response.
    fn recv_clap_control(
        &self,
        rx: &std::sync::mpsc::Receiver<String>,
        deadline: Instant,
        cancelled: Option<&AtomicBool>,
    ) -> Result<String, OfflineReplyError> {
        use OfflineReplyError::{Cancelled, Timeout};
        let mut normal = Some(Instant::now() + SANDBOX_CONTROL_TIMEOUT);
        loop {
            let now = Instant::now();
            if stop_requested(cancelled) {
                return Err(Cancelled);
            }
            if now >= deadline {
                return Err(Timeout);
            }
            if self
                .transport
                .restart_component_flags()
                .load(Ordering::Acquire)
                & RESTART_PAUSED
                != 0
            {
                normal = None;
            } else if normal.is_none() {
                normal = Some(now + SANDBOX_CONTROL_TIMEOUT);
            }
            let until = normal.unwrap_or(deadline).min(deadline);
            if now >= until {
                return rx.try_recv().map_err(|_| Timeout);
            }
            let wait = (until - now).min(Duration::from_millis(10));
            match recv_offline_reply(rx, wait, cancelled) {
                Err(Timeout) => continue,
                reply => return reply,
            }
        }
    }

    fn send_command_and_wait(&self, cmd: &str) -> Result<String, SandboxError> {
        self.send_control(cmd, SANDBOX_CONTROL_TIMEOUT, self.clap_child)
    }

    fn send_command_and_wait_timeout(
        &self,
        cmd: &str,
        timeout: Duration,
    ) -> Result<String, SandboxError> {
        self.send_control(cmd, timeout, false)
    }
    fn send_control(
        &self,
        cmd: &str,
        mut timeout: Duration,
        pause_for_restart: bool,
    ) -> Result<String, SandboxError> {
        let cancelled = self.offline_cancellation();
        if stop_requested(cancelled.as_deref()) {
            return Err(SandboxError::OfflineCancelled);
        }
        let query = cmd.starts_with("params ");
        let _request_guard = if query || cmd == "silence_and_authorize_rebase\n" {
            // Charge contention to the existing timeout, reserving half for IPC.
            let start = Instant::now();
            let mut guard = self.control_request_lock.try_lock();
            while query
                && guard.is_err()
                && start.elapsed() < timeout.min(SANDBOX_CONTROL_TIMEOUT) / 2
            {
                std::thread::sleep(Duration::from_millis(1));
                guard = self.control_request_lock.try_lock();
            }
            if query {
                timeout = timeout
                    .checked_sub(start.elapsed())
                    .ok_or(SandboxError::Unhealthy)?;
            }
            guard.map_err(|_| SandboxError::Unhealthy)?
        } else {
            self.control_request_lock
                .lock()
                .map_err(|_| SandboxError::SharedMemory("control lock poisoned".to_owned()))?
        };
        if self.edit_state_in_flight.load(Ordering::Acquire) {
            return Err(SandboxError::Unhealthy);
        }
        let tx = self
            .control_tx
            .lock()
            .map_err(|_| SandboxError::SharedMemory("control sender lock poisoned".to_owned()))?
            .as_ref()
            .cloned()
            .ok_or(SandboxError::Unhealthy)?;
        let clap_deadline = if pause_for_restart {
            let limit = self
                .monitor
                .lock()
                .map_err(|_| SandboxError::Unhealthy)?
                .hang_deadline
                .min(SANDBOX_HANG_DEADLINE);
            Some(Instant::now() + limit)
        } else {
            None
        };
        let broker_timeout = if clap_deadline.is_some() {
            SANDBOX_HANG_DEADLINE
        } else {
            timeout
        };
        // Cancellation before posting leaves the tenant and its broker reusable.
        if stop_requested(cancelled.as_deref()) {
            return Err(SandboxError::OfflineCancelled);
        }
        tx.try_send((cmd.to_owned(), broker_timeout))
            .map_err(|_| SandboxError::Unhealthy)?;
        #[cfg(feature = "test-control-reset")]
        if cmd == "reset\n"
            && self
                .cancel_when_reset_submitted_for_test
                .swap(false, Ordering::AcqRel)
        {
            cancelled.as_deref().unwrap().store(true, Ordering::Release);
        }
        let rx = self
            .control_rx
            .lock()
            .map_err(|_| SandboxError::SharedMemory("control receiver lock poisoned".to_owned()))?;
        let rx = rx.as_ref().ok_or(SandboxError::Unhealthy)?;
        let response = match clap_deadline {
            Some(deadline) => self.recv_clap_control(rx, deadline, cancelled.as_deref()),
            None => recv_offline_reply(rx, timeout, cancelled.as_deref()),
        }
        .map_err(|error| {
            let cancelled = error == OfflineReplyError::Cancelled;
            let mut retired = false;
            if let Ok(mut child) = self.child.lock() {
                if let Some(child) = child.as_mut() {
                    // An independent crash already observed here is still a crash,
                    // even if the user's cancellation raced the broker's EOF.
                    let running = cancelled && matches!(child.try_wait(), Ok(None));
                    let killed = child.kill().is_ok();
                    let status = child.wait();
                    // On Unix kill can succeed against a zombie. Keep an exit
                    // of a different cause between try_wait and kill visible.
                    #[cfg(unix)]
                    let killed = killed
                        && status.as_ref().is_ok_and(|status| {
                            use std::os::unix::process::ExitStatusExt;
                            status.signal() == Some(libc::SIGKILL)
                        });
                    retired = running && killed && status.is_ok();
                } else if cfg!(feature = "test-control-reset") {
                    // The childless reset broker models an outstanding control request.
                    retired = cancelled;
                }
            }
            self.retired_after_offline_cancel
                .store(retired, Ordering::Release);
            self.transport.health().store(
                if retired {
                    HEALTH_INTENTIONALLY_CLOSED
                } else {
                    HEALTH_CRASHED
                },
                Ordering::Release,
            );
            if cancelled {
                SandboxError::OfflineCancelled
            } else {
                SandboxError::Unhealthy
            }
        })?;
        Ok(response)
    }

    fn begin_state_save_diagnostic(&self) -> Option<StateSaveDiagnostic> {
        if !sandbox_diagnostics_enabled() {
            return None;
        }
        let diagnostic = StateSaveDiagnostic {
            event_id: next_sandbox_diagnostic_id(),
            started_at: Instant::now(),
            started_epoch_ms: diagnostic_epoch_millis(),
            pid: self
                .child
                .lock()
                .ok()
                .and_then(|child| child.as_ref().map(Child::id)),
            heartbeat: self.transport.heartbeat_sequence().load(Ordering::Acquire),
            underruns: self.underrun_count(),
            health: plugin_health_diagnostic_category(self.health()),
        };
        eprintln!(
            "float_sandbox_diag event={} op=save_state phase=start epoch_ms={} pid={:?} heartbeat={} underruns={} health={}",
            diagnostic.event_id,
            diagnostic.started_epoch_ms,
            diagnostic.pid,
            diagnostic.heartbeat,
            diagnostic.underruns,
            diagnostic.health,
        );
        Some(diagnostic)
    }

    fn finish_state_save_diagnostic(&self, diagnostic: StateSaveDiagnostic, result: &'static str) {
        let elapsed_ms = diagnostic.started_at.elapsed().as_millis();
        eprintln!(
            "float_sandbox_diag event={} op=save_state phase=end start_epoch_ms={} end_epoch_ms={} elapsed_ms={} pid={:?} heartbeat_start={} heartbeat_end={} underruns_start={} underruns_end={} health_start={} health_end={} result={}",
            diagnostic.event_id,
            diagnostic.started_epoch_ms,
            diagnostic_epoch_millis(),
            elapsed_ms,
            diagnostic.pid,
            diagnostic.heartbeat,
            self.transport.heartbeat_sequence().load(Ordering::Acquire),
            diagnostic.underruns,
            self.underrun_count(),
            diagnostic.health,
            plugin_health_diagnostic_category(self.health()),
            result,
        );
    }

    /// Requests the fixture child to repeat its READY latency notification.
    #[cfg(all(feature = "vst3-latency-fixture", feature = "vst3-child"))]
    #[doc(hidden)]
    pub fn fixture_renotify_latency(&self) -> Result<(), SandboxError> {
        let response = self.send_command_and_wait("fixture_renotify_latency\n")?;
        if response == "ok" {
            Ok(())
        } else {
            Err(SandboxError::SharedMemory(response))
        }
    }

    /// Clears processor history in the child while preserving its loaded state.
    /// Call from the offline owner with no concurrent input submissions.
    pub fn reset_for_offline_render(&self) -> Result<(), SandboxError> {
        let Some(_submission) = self.begin_submission() else {
            return Err(SandboxError::Unhealthy);
        };
        let base = self.input_sequence.load(Ordering::Acquire);
        if self.cross_process && !self.wait_for_output_offline(base) {
            return Err(if stop_requested(self.offline_cancellation().as_deref()) {
                SandboxError::OfflineCancelled
            } else {
                SandboxError::Unhealthy
            });
        }
        if !self.cross_process {
            self.transport
                .producer_rebase_authorized
                .store(true, Ordering::Release);
            self.transport
                .producer_initialized
                .store(false, Ordering::Release);
            for sample in self.local_delay_left.iter().chain(&self.local_delay_right) {
                sample.store(0.0_f32.to_bits(), Ordering::Relaxed);
            }
            self.local_delay_cursor.store(0, Ordering::Relaxed);
            self.last_block_valid.store(false, Ordering::Release);
            self.last_block_frames.store(0, Ordering::Release);
        } else {
            let timeout = if self.reset_requires_control_thread {
                SANDBOX_VST3_RESET_TIMEOUT
            } else {
                SANDBOX_CONTROL_TIMEOUT
            };
            let response = self.send_control("reset\n", timeout, self.clap_child)?;
            if response != "ok" {
                return Err(SandboxError::SharedMemory(format!(
                    "offline processor reset failed: {response}"
                )));
            }
        }
        self.offline_render_base.store(base, Ordering::Release);
        self.last_block_valid.store(false, Ordering::Release);
        self.last_block_frames.store(0, Ordering::Release);
        // Activation/reset alone need not release an instrument's voices. Let
        // them decay during warmup: cutting a release immediately with CC120
        // can change the next attack (Vital AU and VST3, #193).
        if self.accepts_midi {
            self.transport.discard_staged_offline_midi(base + 1);
        }
        if !self.clap_child {
            self.discard_staged_offline_automation(base + 1);
        }
        self.queue_offline_controllers(&[64, 123])
    }

    // The offline owner is serialized. Keep committed controls in order even
    // when a cancelled block interleaved them with generated automation.
    fn discard_staged_offline_automation(&self, sequence: u64) {
        let t = &self.transport;
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if t.input_owner_load(block) != protocol_v2::SlotOwner::Writing as u32
            || t.parameter_origins(block).load(Ordering::Acquire) & 1 == 0
        {
            return;
        }
        let count = t
            .param_event_count(block)
            .load(Ordering::Acquire)
            .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
        let mut kept = 0;
        let mut gain = self.staged_base_gain.load(Ordering::Relaxed);
        for i in 0..count {
            if self.staged_generated[i].load(Ordering::Relaxed) {
                continue;
            }
            let id = t.param_event_id(block, i).load(Ordering::Relaxed);
            let value = t.param_event_value(block, i).load(Ordering::Relaxed);
            if id == 0 {
                gain = value;
            }
            if kept != i {
                t.param_event_id(block, kept).store(id, Ordering::Relaxed);
                t.param_event_value(block, kept)
                    .store(value, Ordering::Relaxed);
                t.param_event_offset(block, kept).store(
                    t.param_event_offset(block, i).load(Ordering::Relaxed),
                    Ordering::Relaxed,
                );
                self.staged_generated[kept].store(false, Ordering::Relaxed);
            }
            kept += 1;
        }
        t.gain_bits().store(gain, Ordering::Release);
        t.parameter_origins(block).fetch_and(!1, Ordering::AcqRel);
        t.param_event_count(block)
            .store(kept as u32, Ordering::Release);
    }

    /// Queues All Sound Off before the final silent drain of offline warmup.
    /// Keep this separate from both the initial release and project MIDI.
    pub fn queue_offline_all_sound_off(&self) -> Result<(), SandboxError> {
        self.queue_offline_controllers(&[120])
    }

    fn queue_offline_controllers(&self, controllers: &[u8]) -> Result<(), SandboxError> {
        // Audio-only effects may reject MIDI outright (notably AU).
        if !self.accepts_midi {
            return Ok(());
        }
        for channel in 0..16_u8 {
            for &controller in controllers {
                if !self.push_midi_event(SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xB0 | channel, controller, 0],
                }) {
                    return Err(SandboxError::Unhealthy);
                }
            }
        }
        Ok(())
    }

    /// Rebases host-side sequencing after offline warmup without resetting the plug-in.
    ///
    /// Call only from an offline service thread after warmup input has stopped.
    /// This waits for the final published block, then treats all warmup output as
    /// pre-render history and invalidates the cached block shape. It does not send
    /// a command to the child or alter plug-in state.
    pub fn rebase_offline_render_after_warmup(&self) -> Result<(), SandboxError> {
        let base = self.input_sequence.load(Ordering::Acquire);
        if self.cross_process && !self.wait_for_output_offline(base) {
            return Err(SandboxError::Unhealthy);
        }
        self.offline_render_base.store(base, Ordering::Release);
        self.output_sequence.store(base, Ordering::Release);
        self.last_block_valid.store(false, Ordering::Release);
        self.last_block_frames.store(0, Ordering::Release);
        Ok(())
    }

    /// Captures state for a reversible structural edit with a caller-owned
    /// deadline. A late reply is drained by the existing sandbox broker.
    pub fn save_state_for_edit(&self, deadline: Instant) -> Result<Vec<u8>, SandboxError> {
        self.require_delivered_restores()?;
        self.transport.require_certain_parameter_controls()?;
        if !self.cross_process {
            return Ok(Vec::new());
        }
        let Some(tx) = self.edit_state_tx.as_ref() else {
            return Err(SandboxError::Unhealthy);
        };
        let _request = self
            .control_request_lock
            .try_lock()
            .map_err(|_| SandboxError::Unhealthy)?;
        if Instant::now() >= deadline || self.edit_state_in_flight.swap(true, Ordering::AcqRel) {
            return Err(SandboxError::Unhealthy);
        }
        let (result, reply) = std::sync::mpsc::sync_channel(1);
        tx.try_send(EditStateSaveRequest {
            deadline,
            result,
            reservation: EditStateSaveReservation(Arc::clone(&self.edit_state_in_flight)),
        })
        .map_err(|_| SandboxError::Unhealthy)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let bytes = reply
            .recv_timeout(remaining)
            .map_err(|_| SandboxError::Unhealthy)??;
        self.transport.require_certain_parameter_controls()?;
        Ok(bytes)
    }

    /// Saves the VST3 plug-in state from the child process.
    pub fn save_state(&self) -> Result<Vec<u8>, SandboxError> {
        self.require_delivered_restores()?;
        self.transport.require_certain_parameter_controls()?;
        if !self.cross_process {
            return Ok(Vec::new());
        }
        let diagnostic = self.begin_state_save_diagnostic();
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!("vst3-state-save-{}.bin", uuid::Uuid::new_v4()));
        let cmd = format!("save {}\n", path.display());
        let command_started = diagnostic.as_ref().map(|_| Instant::now());
        let (result_category, result) =
            match self.send_command_and_wait_timeout(&cmd, SANDBOX_STATE_TIMEOUT) {
                Err(error) => (
                    sandbox_error_diagnostic_category(
                        &error,
                        command_started.map_or(Duration::ZERO, |started| started.elapsed()),
                    ),
                    Err(error),
                ),
                Ok(response) if self.is_clap_child() && response == "no_clap_state" => {
                    ("no_clap_state", Err(SandboxError::NoClapState))
                }
                Ok(response) if plugin_state_response_category(&response) != "ok" => (
                    "plugin_error",
                    Err(SandboxError::SharedMemory(format!(
                        "save state failed: {}",
                        response
                    ))),
                ),
                Ok(_) => match std::fs::read(&path) {
                    Ok(bytes) => ("ok", Ok(bytes)),
                    Err(error) => ("io_error", Err(SandboxError::Io(error))),
                },
            };
        let _ = std::fs::remove_file(&path);
        if let Some(diagnostic) = diagnostic {
            self.finish_state_save_diagnostic(diagnostic, result_category);
        }
        self.transport.require_certain_parameter_controls()?;
        result
    }

    /// Loads the VST3 plug-in state into the child process.
    pub fn load_state(&self, state: &[u8]) -> Result<(), SandboxError> {
        self.load_state_detailed(state).map(|_| ())
    }

    /// Loads state and reports when a VST3 controller rejects component state.
    ///
    /// A successful component restore is retained even when the optional
    /// controller synchronization fails. Callers can surface that condition
    /// without making the audio processor unavailable.
    pub fn load_state_detailed(
        &self,
        state: &[u8],
    ) -> Result<PluginStateRestoreOutcome, SandboxError> {
        let Some(_submission) = self.begin_submission() else {
            return Err(SandboxError::Unhealthy);
        };
        if !self.cross_process {
            return Ok(PluginStateRestoreOutcome::Complete);
        }
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!("vst3-state-load-{}.bin", uuid::Uuid::new_v4()));
        std::fs::write(&path, state)?;
        let cmd = format!("load {}\n", path.display());
        let res = self.send_command_and_wait_timeout(&cmd, SANDBOX_STATE_TIMEOUT);
        let _ = std::fs::remove_file(&path);
        parse_state_restore_response(&res?)
    }

    /// Reads one display-domain parameter value from the child, outside the RT path.
    ///
    /// This is how a host re-reads values a plug-in changed by itself, for
    /// example after restoring an opaque state blob. Tenants that do not
    /// implement the query report [`SandboxError::UnknownParameter`].
    pub fn read_parameter(&self, parameter_id: u32) -> Result<f64, SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::UnknownParameter(parameter_id.to_string()));
        }
        let response = self.send_command_and_wait(&format!("param {parameter_id}\n"))?;
        response
            .strip_prefix("ok ")
            .and_then(|value| value.trim().parse::<f64>().ok())
            .ok_or_else(|| SandboxError::UnknownParameter(parameter_id.to_string()))
    }

    /// Explicit refusal is Ok(None); transport errors leave overrides pending.
    pub fn read_overrides(&self, ids: &[u32], deadline: Option<Instant>) -> OverrideReadings {
        override_queries(ids, |cmd| {
            if !self.cross_process {
                return Some(NO_QUERY.into());
            }
            if deadline.is_some_and(|d| Instant::now() + SANDBOX_CONTROL_TIMEOUT > d) {
                return None;
            }
            // Expiry retires the child, so a save grants the query what it grants the state.
            let timeout = deadline.map_or(SANDBOX_STATE_TIMEOUT, |_| SANDBOX_CONTROL_TIMEOUT);
            self.send_command_and_wait_timeout(cmd, timeout).ok()
        })
    }

    /// Creates the plug-in view and returns its size.
    pub fn view_create(&self) -> Result<(i32, i32), SandboxError> {
        if !self.cross_process {
            return Ok((0, 0));
        }
        let res = self.send_command_and_wait("view_create\n")?;
        if res.starts_with("ok ") {
            let parts: Vec<&str> = res.split_whitespace().collect();
            if parts.len() == 3 {
                let w = parts[1].parse::<i32>().unwrap_or(0);
                let h = parts[2].parse::<i32>().unwrap_or(0);
                // Only a view that exists can have changed the plug-in's state.
                self.editor_opened.store(true, Ordering::Release);
                return Ok((w, h));
            }
        }
        Err(SandboxError::SharedMemory(format!(
            "view_create failed: {}",
            res
        )))
    }

    /// Opens a child-owned native editor window.
    ///
    /// The title is copied into the bounded command line and is never treated
    /// as a native handle. Parent-process view pointers cannot cross this API.
    pub fn open_editor(&self, title: &str) -> Result<(i32, i32), SandboxError> {
        let title = title.replace(['\n', '\r'], " ");
        self.open_editor_command(&format!("editor_open {title}\n"))
    }

    fn open_editor_command(&self, line: &str) -> Result<(i32, i32), SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let res = self.send_command_and_wait_timeout(line, SANDBOX_EDITOR_TIMEOUT)?;
        if let Some(rest) = res.strip_prefix("ok ") {
            let mut parts = rest.split_whitespace();
            let width = parts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let height = parts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            // Only an editor that opened can have changed the plug-in's state.
            self.editor_opened.store(true, Ordering::Release);
            return Ok((width, height));
        }
        Err(SandboxError::SharedMemory(format!(
            "editor_open failed: {res}"
        )))
    }

    /// Brings the child-owned editor window to the foreground.
    pub fn focus_editor(&self) -> Result<(), SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let res = self.send_command_and_wait_timeout("editor_focus\n", SANDBOX_EDITOR_TIMEOUT)?;
        (res == "ok")
            .then_some(())
            .ok_or_else(|| SandboxError::SharedMemory(format!("editor_focus failed: {res}")))
    }

    /// Resizes the child-owned editor window.
    pub fn resize_editor(&self, width: i32, height: i32) -> Result<(), SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let cmd = format!("editor_resize {} {}\n", width.max(1), height.max(1));
        let res = self.send_command_and_wait_timeout(&cmd, SANDBOX_EDITOR_TIMEOUT)?;
        if res == "ok" {
            Ok(())
        } else {
            Err(SandboxError::SharedMemory(format!(
                "editor_resize failed: {}",
                res
            )))
        }
    }

    /// Returns the child-owned editor's current size, or `None` when closed.
    pub fn editor_status(&self) -> Result<Option<(i32, i32)>, SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let res = self.send_command_and_wait_timeout("editor_status\n", SANDBOX_EDITOR_TIMEOUT)?;
        if res == "closed" {
            return Ok(None);
        }
        let mut parts = res.strip_prefix("open ").unwrap_or("").split_whitespace();
        let width = parts.next().and_then(|value| value.parse().ok());
        let height = parts.next().and_then(|value| value.parse().ok());
        match (width, height) {
            (Some(width), Some(height)) => Ok(Some((width, height))),
            _ => Err(SandboxError::SharedMemory(format!(
                "editor_status failed: {res}"
            ))),
        }
    }

    /// Reads the sandbox process's AppKit activation policy, when available.
    pub fn app_activation_policy(&self) -> Result<Option<i32>, SandboxError> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = self;
            Ok(None)
        }
        #[cfg(target_os = "macos")]
        {
            if !self.cross_process {
                return Ok(None);
            }
            let response =
                self.send_command_and_wait_timeout("editor_policy\n", SANDBOX_EDITOR_TIMEOUT)?;
            let value = response
                .strip_prefix("ok ")
                .and_then(|value| value.parse::<i32>().ok());
            let policy = value.ok_or_else(|| {
                SandboxError::SharedMemory(
                    "native editor activation policy query failed".to_owned(),
                )
            })?;
            Ok(Some(policy))
        }
    }

    /// Closes the editor while keeping the audio processor alive.
    pub fn close_editor(&self) -> Result<(), SandboxError> {
        if !self.cross_process {
            return Ok(());
        }
        let res = self.send_command_and_wait_timeout("editor_close\n", SANDBOX_EDITOR_TIMEOUT)?;
        if res == "ok" {
            // The supervisor owns draining: it must commit queued EndEdit
            // events (and roll back unfinished gestures) before consuming
            // WindowClosed. Draining here would discard those CommandBus edits.
            Ok(())
        } else {
            Err(SandboxError::SharedMemory(format!(
                "editor_close failed: {}",
                res
            )))
        }
    }

    /// Restores a rejected native-editor value without opening a new gesture.
    ///
    /// VST3 values use normalized `[0, 1]` units; AUv2 values use the
    /// component's display/plain units. The child applies this on its bounded
    /// control worker and suppresses the matching native callback.
    pub fn restore_editor_parameter(
        &self,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), SandboxError> {
        let Some(_submission) = self.begin_submission() else {
            return Err(SandboxError::Unhealthy);
        };
        if !value.is_finite() {
            return Err(SandboxError::SharedMemory(
                "invalid editor parameter value".to_owned(),
            ));
        }
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        // The child may apply the restore even if its response is lost or the
        // request times out. Invalidate any capture boundary before sending it.
        let _restore_guard = self.begin_editor_restore();
        let response =
            self.send_command_and_wait(&format!("editor_restore {parameter_id} {value}\n"))?;
        if response == "ok" {
            Ok(())
        } else {
            Err(SandboxError::SharedMemory(format!(
                "editor parameter restore failed: {response}"
            )))
        }
    }

    /// Takes at most `max` captured Space presses; the remainder stays queued for the next call.
    ///
    /// Each physical press is counted once in the child; the swap makes the host read it exactly
    /// once, so the caller forwards one transport toggle per returned unit.
    pub fn take_transport_toggles(&self, max: u32) -> u32 {
        self.transport.take_editor_transport_toggles(max)
    }

    /// Drains up to `max_events` native parameter callbacks on the non-RT side.
    ///
    /// The fixed-capacity ring is shared with the child. Events are copied into
    /// owned memory before this call returns, so the returned batch is safe to
    /// validate and forward through CommandBus.
    pub fn drain_editor_events(&self, max_events: usize) -> SandboxEditorEventBatch {
        // Serialize host-side drain progress with capture-token checks. The
        // child producer never takes this mutex; its callback remains bounded
        // to the existing lock-free shared ring.
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let published = self
            .transport
            .editor_event_sequence()
            .load(Ordering::Acquire);
        let mut next = self
            .editor_read_sequence
            .load(Ordering::Relaxed)
            .saturating_add(1);
        let mut dropped = 0_u64;
        if published >= next.saturating_add(MAX_EDITOR_EVENTS as u64) {
            let first = published - MAX_EDITOR_EVENTS as u64 + 1;
            dropped = first.saturating_sub(next);
            next = first;
        }
        let limit = max_events.min(MAX_EDITOR_EVENTS);
        let mut events = Vec::with_capacity(limit.min(published.saturating_sub(next) as usize));
        while next <= published && events.len() < limit {
            let Some(event) = self.transport.read_editor_event(next) else {
                dropped = dropped.saturating_add(1);
                next = next.saturating_add(1);
                continue;
            };
            events.push(event);
            next = next.saturating_add(1);
        }
        let was_uncertain = gesture_state.uncertain;
        let protected_loss = dropped != 0
            && self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > self.editor_read_sequence.load(Ordering::Acquire);
        if protected_loss {
            gesture_state.uncertain = true;
        } else if dropped != 0 {
            gesture_state.authoritative_capture_required = true;
        }
        if protected_loss
            || events
                .iter()
                .any(|event| !self.transport.editor_event_is_external(event.kind as u32))
        {
            gesture_state.consumer_pending = true;
        }
        let mut saw_close_boundary = false;
        for event in &events {
            if self.transport.editor_event_is_external(event.kind as u32) {
                gesture_state.authoritative_capture_required = true;
                continue;
            }
            if saw_close_boundary && event.kind != SandboxEditorEventKind::WindowClosed {
                // The consumer stops at the first close boundary. Any later
                // parameter callback cannot be safely applied in that session.
                gesture_state.uncertain = true;
            }
            match event.kind {
                SandboxEditorEventKind::ExternalState => {
                    unreachable!("external event already handled")
                }
                SandboxEditorEventKind::BeginEdit | SandboxEditorEventKind::SyntheticBeginEdit => {
                    if !gesture_state.active.insert(event.gesture_id) {
                        gesture_state.uncertain = true;
                    }
                    if gesture_state.active.len() > MAX_EDITOR_EVENTS {
                        gesture_state.uncertain = true;
                    }
                }
                SandboxEditorEventKind::EndEdit | SandboxEditorEventKind::SyntheticEndEdit => {
                    if !gesture_state.active.remove(&event.gesture_id) {
                        gesture_state.uncertain = true;
                    }
                }
                SandboxEditorEventKind::WindowClosed => {
                    // Closing ends the gesture lifecycle. The consumer must
                    // still commit or roll back tracked gestures before
                    // capture can resume; prior uncertainty remains latched.
                    gesture_state.active.clear();
                    gesture_state.close_boundary_pending = true;
                    saw_close_boundary = true;
                }
                SandboxEditorEventKind::PerformEdit
                | SandboxEditorEventKind::SyntheticPerformEdit => {
                    if !event.value.is_finite() || !gesture_state.active.contains(&event.gesture_id)
                    {
                        gesture_state.uncertain = true;
                    }
                }
            }
        }
        let publication_sequence = next.saturating_sub(1);
        self.editor_read_sequence
            .store(publication_sequence, Ordering::Relaxed);
        if gesture_state.uncertain && !was_uncertain {
            gesture_state.authoritative_capture_required = true;
            self.editor_uncertainty_revision
                .fetch_add(1, Ordering::AcqRel);
        }
        let capture_uncertain = gesture_state.uncertain;
        if sandbox_diagnostics_enabled() && (!events.is_empty() || dropped != 0) {
            let mut counts = [0_u64; 9];
            for event in &events {
                counts[event.kind as usize] += 1;
                if event.kind == SandboxEditorEventKind::BeginEdit
                    || event.kind == SandboxEditorEventKind::EndEdit
                {
                    eprintln!(
                        "float_livecap phase={:?} parameter={} gesture={}",
                        event.kind, event.parameter_id, event.gesture_id
                    );
                }
            }
            eprintln!(
                "float_sandbox_diag op=editor_events epoch_ms={} counts={counts:?} dropped={dropped} active={} uncertain={} pending={} close={} sequence={publication_sequence} restart_flags={}",
                diagnostic_epoch_millis(),
                gesture_state.active.len(),
                gesture_state.uncertain,
                gesture_state.consumer_pending,
                gesture_state.close_boundary_pending,
                self.transport
                    .restart_component_flags()
                    .load(Ordering::Acquire)
            );
        }
        SandboxEditorEventBatch {
            events,
            dropped,
            publication_sequence,
            capture_uncertain,
        }
    }

    /// Acknowledges an editor event batch after its CommandBus and rollback
    /// effects have completed. Active gestures, dropped events, and close
    /// boundaries require their separate safety paths and cannot be acked here.
    pub fn acknowledge_editor_events(&self, publication_sequence: u64) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let protected = self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if gesture_state.uncertain
            || gesture_state.close_boundary_pending
            || !gesture_state.active.is_empty()
            || publication_sequence != read
            || protected > read
            || self.editor_has_active_user_gesture()
            || self.active_editor_restores.load(Ordering::Acquire) != 0
        {
            return false;
        }
        gesture_state.consumer_pending = false;
        if self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire)
            != protected
        {
            gesture_state.consumer_pending = true;
            return false;
        }
        true
    }

    /// Acknowledges a closed-editor boundary after all tracked gesture commits
    /// or rollbacks have completed. Pre-existing event loss remains latched.
    pub fn acknowledge_editor_close(&self, publication_sequence: u64) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let protected = self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if !gesture_state.close_boundary_pending
            || gesture_state.uncertain
            || !gesture_state.active.is_empty()
            || protected > read
            || self.editor_has_active_user_gesture()
            || publication_sequence != read
            || self.active_editor_restores.load(Ordering::Acquire) != 0
        {
            return false;
        }
        gesture_state.consumer_pending = false;
        gesture_state.close_boundary_pending = false;
        gesture_state.consumer_attached = false;
        if self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire)
            != protected
        {
            gesture_state.uncertain = true;
            gesture_state.consumer_pending = true;
            return false;
        }
        true
    }

    /// Keeps external-state capture disabled when the host cannot restore a
    /// gesture to a committed value it can prove.
    pub fn mark_editor_capture_uncertain(&self) {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gesture_state.uncertain = true;
        gesture_state.authoritative_capture_required = true;
        gesture_state.consumer_pending = true;
        self.editor_uncertainty_revision
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Attaches the host gesture consumer for one native-editor session.
    ///
    /// Callbacks published before this boundary cannot be user gestures because
    /// no editor session existed. They are absorbed as opaque vendor state and
    /// require a later authoritative full-state commit instead of parameter
    /// commands.
    pub fn attach_editor_consumer(&self) {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if gesture_state.consumer_attached {
            return;
        }
        self.absorb_unattended_editor_events(&mut gesture_state);
        gesture_state.consumer_attached = true;
    }

    /// Detaches a consumer whose native view failed before a session existed.
    pub fn detach_editor_consumer_after_failed_open(&self) {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gesture_state.consumer_attached = false;
    }

    /// Settles an overflow or orphan value callback as an opaque vendor state
    /// change. No parameter command or rollback is performed.
    pub fn acknowledge_editor_external_state_change(&self, publication_sequence: u64) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if publication_sequence != read
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > read
            || self.active_editor_restores.load(Ordering::Acquire) != 0
            || self.editor_has_active_user_gesture()
            || gesture_state.close_boundary_pending
        {
            return false;
        }
        gesture_state.active.clear();
        let was_uncertain = gesture_state.uncertain;
        gesture_state.uncertain = false;
        gesture_state.authoritative_capture_required = true;
        gesture_state.consumer_pending = false;
        if was_uncertain {
            self.editor_uncertainty_revision
                .fetch_add(1, Ordering::AcqRel);
        }
        self.transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire)
            <= read
    }

    fn absorb_unattended_editor_events(&self, gesture_state: &mut SandboxEditorGestureState) {
        let published = self
            .transport
            .editor_event_sequence()
            .load(Ordering::Acquire);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if published != read {
            self.editor_read_sequence
                .store(published, Ordering::Release);
            gesture_state.active.clear();
            gesture_state.uncertain = false;
            gesture_state.authoritative_capture_required = true;
            gesture_state.consumer_pending = false;
            gesture_state.close_boundary_pending = false;
            self.editor_uncertainty_revision
                .fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Returns a capture token when the native editor is at a drained,
    /// gesture-free boundary.
    ///
    /// Callers must revalidate the token after reading plug-in state and again
    /// before committing that state. This detects editor activity visible
    /// through the sandbox event protocol; it cannot detect vendor UI changes
    /// that do not emit editor events.
    fn settled_control_input_sequence(&self) -> Option<u64> {
        // Writing includes accepted events that have not yet been published;
        // Ready/Reading includes published controls not yet applied by the DSP.
        if self
            .transport
            .uncertain_parameter_sequence()
            .load(Ordering::Acquire)
            != 0
            || self.submission_gate.load(Ordering::Acquire) >> ADMITTED_SHIFT != 0
            || (0..SANDBOX_RING_BLOCKS).any(|block| {
                self.transport.input_owner_load(block) != protocol_v2::SlotOwner::Empty as u32
            })
        {
            return None;
        }
        let sequence = self.input_sequence.load(Ordering::Acquire);
        if self.transport.output_sequence().load(Ordering::Acquire) < sequence {
            return None;
        }
        if sequence != 0 {
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            let receipt = self.transport.read_output_header(block).ok()?;
            let base = v2_header_offset(block);
            let input =
                protocol_v2::Header::decode(&self.transport.mmap[base..base + V2_HEADER_BYTES])
                    .ok()?;
            if !valid_output_header(&receipt, sequence, self.ipc_session_id())
                || receipt.status != 0
                || receipt.stream_epoch != input.stream_epoch
                || receipt.transport_epoch != input.transport_epoch
                || receipt.plan_revision != input.plan_revision
                || receipt.state_epoch != input.state_epoch
                || receipt.input_render_start != input.input_render_start
                || receipt.delivery_render_start != input.delivery_render_start
                || receipt.frames != input.frames
            {
                return None;
            }
        }
        Some(sequence)
    }

    /// Waits for the final published DSP request before a stopped, guarded
    /// state capture. The caller must already exclude audio callbacks; this is
    /// control-thread only and never relaxes the receipt or editor checks.
    pub fn editor_capture_token_after_settlement(&self) -> Option<SandboxEditorCaptureToken> {
        self.editor_capture_token_before(Instant::now() + SANDBOX_HEARTBEAT_DEADLINE)
    }

    /// Settles the final DSP receipt without extending the caller's deadline.
    pub fn editor_capture_token_before(
        &self,
        deadline: Instant,
    ) -> Option<SandboxEditorCaptureToken> {
        let deadline = deadline.min(Instant::now() + SANDBOX_HEARTBEAT_DEADLINE);
        while self.settled_control_input_sequence().is_none() {
            if self.recovery_pending()
                || !matches!(
                    self.health(),
                    PluginHealth::Available | PluginHealth::BypassedUnhealthy
                )
                || Instant::now() >= deadline
            {
                return None;
            }
            std::thread::yield_now();
        }
        self.editor_capture_token()
    }

    /// Whether the latest receipt reports a sticky Audio IPC discontinuity.
    pub fn has_input_gap(&self) -> bool {
        let sequence = self.transport.output_sequence().load(Ordering::Acquire);
        self.capture_gap_latched.load(Ordering::Acquire)
            || (sequence != 0
                && self
                    .transport
                    .read_output_header(sequence as usize % SANDBOX_RING_BLOCKS)
                    .is_ok_and(|receipt| receipt.request_id == sequence && receipt.status == 2))
    }

    /// Re-arms only under the caller's stopped-transport and callback-exclusion guards.
    /// `clear_notes` clears external note ledgers; `input_unchanged` must observe
    /// live input at ingress, including input still waiting in a service queue.
    /// A failed attempt remains latched until another successful rebase and receipt.
    /// Retired parameter controls fail closed for the processor session: this
    /// path cannot prove their application and never clears them on later audio.
    pub fn rearm_input_gap_for_capture(
        &self,
        clear_notes: impl FnOnce(),
        input_unchanged: impl Fn() -> bool,
    ) -> Result<(), SandboxError> {
        self.transport.require_certain_parameter_controls()?;
        if !self.has_input_gap() {
            return Ok(());
        }
        if self.recovery_pending() {
            return Err(SandboxError::Unhealthy);
        }
        self.submission_gate
            .compare_exchange(0, ACTIVATION_CLOSED, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| SandboxError::Unhealthy)?;
        let _submissions = CaptureSubmissionFence(&self.submission_gate);
        let deadline = Instant::now() + Duration::from_millis(1800);
        self.capture_gap_latched.store(true, Ordering::Release);
        self.editor_uncertainty_revision
            .fetch_add(1, Ordering::AcqRel);
        let midi_revision = self.midi_input_revision.load(Ordering::Acquire);
        // The worker command runs after its current render and retires skipped
        // Ready slots at the barrier. Waiting for every Ready slot here would
        // deadlock on precisely the abandoned blocks that caused InputGap.
        let previous_sequence = self.input_sequence.load(Ordering::Acquire);
        // Drain the final publication (including its parameter controls), not
        // abandoned Ready slots. Its InputGap receipt is sufficient for rebase,
        // but can never grant a capture token.
        // A worker skips inputs retired by a reset barrier without a receipt. Any
        // parameter controls among them are latched and refused after the ack below.
        while self.transport.output_sequence().load(Ordering::Acquire) < previous_sequence
            && self
                .transport
                .retired_input_sequence()
                .load(Ordering::Acquire)
                < previous_sequence
        {
            if !input_unchanged()
                || self.midi_input_revision.load(Ordering::Acquire) != midi_revision
            {
                return Err(SandboxError::SharedMemory(
                    "live MIDI arrived during audio re-arm".into(),
                ));
            }
            if Instant::now() >= deadline {
                return Err(SandboxError::SharedMemory(
                    "audio re-arm timed out waiting for a clean receipt".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let previous_slot = previous_sequence as usize % SANDBOX_RING_BLOCKS;
        let offset = v2_header_offset(previous_slot);
        let previous =
            protocol_v2::Header::decode(&self.transport.mmap[offset..offset + V2_HEADER_BYTES])
                .map_err(|_| SandboxError::Unhealthy)?;
        let mut previous_transport = self
            .transport
            .try_read_transport_info(previous_slot)
            .unwrap_or_default();
        previous_transport.flags &= !(TRANSPORT_FLAG_PLAYING | TRANSPORT_FLAG_RECORDING);
        self.stream_epoch.fetch_add(1, Ordering::AcqRel);
        clear_notes();
        let rebase = if self.cross_process {
            let response = self
                .send_command_and_wait_timeout(
                    "silence_and_authorize_rebase\n",
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(750)),
                )
                .map_err(|error| {
                    SandboxError::SharedMemory(format!(
                        "audio re-arm worker acknowledgement failed: {error}"
                    ))
                })?;
            if response != "ok" {
                return Err(SandboxError::SharedMemory(response));
            }
            Ok(())
        } else {
            silence_and_authorize_capture_rebase(&self.transport, false, |_, _, _| Ok(()))
                .map_err(SandboxError::SharedMemory)
        };
        rebase?;
        // The barrier itself may have retired controls. A newer clean output
        // cannot prove that those earlier parameter writes reached the DSP.
        self.transport.require_certain_parameter_controls()?;
        // Retire staged old MIDI as well as published input. The worker has sent
        // CC120/123 before rebase; old note-ons must never be replayed afterwards.
        let next = self.input_sequence.load(Ordering::Acquire) + 1;
        if !self.transport.reserve_event_staging_slot(next) {
            return Err(SandboxError::Unhealthy);
        }
        // Keep accepted parameter controls, but discard old audition notes.
        self.transport
            .note_event_count(next as usize % SANDBOX_RING_BLOCKS)
            .store(0, Ordering::Release);
        self.last_block_valid.store(false, Ordering::Release);
        for sample in &self.input_block {
            sample.store(0, Ordering::Relaxed);
        }
        let frames = self.block_frames.min(64);
        let fresh = self
            .advance_input_sequence()
            .ok_or(SandboxError::Unhealthy)?;
        if fresh <= previous_sequence {
            return Err(SandboxError::Unhealthy);
        }
        let slot = fresh as usize % SANDBOX_RING_BLOCKS;
        self.transport
            .write_transport_info(slot, &previous_transport);
        self.capture_legacy_context(fresh, frames);
        for (base, value) in [
            (INPUT_TRANSPORT_EPOCH_BASE, previous.transport_epoch),
            (INPUT_PLAN_REVISION_BASE, previous.plan_revision),
            (INPUT_STATE_EPOCH_BASE, previous.state_epoch),
        ] {
            self.transport
                .atomic_u64(base + slot * 8)
                .store(value, Ordering::Release);
        }
        for bus in self.bus_inputs.iter().filter(|bus| bus.active) {
            self.transport
                .clear_bus_input(fresh, bus.index as usize, frames);
        }
        self.transport
            .write_input(fresh, frames, &self.input_block, true, None);
        if !self.cross_process {
            self.process_locally(fresh, frames);
        }
        loop {
            if !input_unchanged()
                || self.midi_input_revision.load(Ordering::Acquire) != midi_revision
            {
                return Err(SandboxError::SharedMemory(
                    "live MIDI arrived during audio re-arm".into(),
                ));
            }
            if self.settled_control_input_sequence() == Some(fresh) {
                // Receipt validation can overlap ingress. The final input check
                // is the re-arm boundary; anything observed here keeps the gap.
                if !input_unchanged()
                    || self.midi_input_revision.load(Ordering::Acquire) != midi_revision
                {
                    return Err(SandboxError::SharedMemory(
                        "live MIDI arrived during audio re-arm".into(),
                    ));
                }
                self.capture_gap_latched.store(false, Ordering::Release);
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(SandboxError::SharedMemory(
                    "audio re-arm timed out waiting for a clean receipt".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Returns a drained editor boundary only after accepted controls have actually completed.
    pub fn editor_capture_token(&self) -> Option<SandboxEditorCaptureToken> {
        if self.recovery_pending() || self.capture_gap_latched.load(Ordering::Acquire) {
            return None;
        }
        let control_input_sequence = self.settled_control_input_sequence()?;
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !gesture_state.consumer_attached {
            self.absorb_unattended_editor_events(&mut gesture_state);
        }
        let event_sequence = self
            .transport
            .editor_event_sequence()
            .load(Ordering::Acquire);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        if gesture_state.uncertain
            || !gesture_state.active.is_empty()
            || gesture_state.consumer_pending
            || gesture_state.close_boundary_pending
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > read_sequence
            || (gesture_state.consumer_attached && self.editor_has_active_user_gesture())
            || self.active_editor_restores.load(Ordering::Acquire) != 0
        {
            if sandbox_diagnostics_enabled() {
                eprintln!(
                    "float_livecap capture_block active={} uncertain={} pending={} close={} published={event_sequence} read={read_sequence} restores={}",
                    gesture_state.active.len(),
                    gesture_state.uncertain,
                    gesture_state.consumer_pending,
                    gesture_state.close_boundary_pending,
                    self.active_editor_restores.load(Ordering::Acquire)
                );
            }
            return None;
        }
        // Close the producer race between the first sequence read and token
        // construction. A later publish still invalidates the token at the
        // caller's post-capture recheck.
        let protected_sequence = self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire);
        if protected_sequence > read_sequence {
            return None;
        }
        Some(SandboxEditorCaptureToken {
            native_restore_pending: self.native_restore_pending.load(Ordering::Acquire),
            event_sequence,
            read_sequence,
            restore_revision: self.editor_restore_revision.load(Ordering::Acquire),
            uncertainty_revision: self.editor_uncertainty_revision.load(Ordering::Acquire),
            authoritative_capture_required: gesture_state.authoritative_capture_required
                || self
                    .transport
                    .atomic_u64(EDITOR_VENDOR_SEQUENCE)
                    .load(Ordering::Acquire)
                    != gesture_state.captured_vendor_sequence,
            protected_sequence,
            vendor_sequence: self
                .transport
                .atomic_u64(EDITOR_VENDOR_SEQUENCE)
                .load(Ordering::Acquire),
            recovery_generation: self.recovery_generation.load(Ordering::Acquire),
            control_input_sequence,
            midi_input_revision: self.midi_input_revision.load(Ordering::Acquire),
        })
    }

    /// Reports a known in-flight editor boundary without treating latched
    /// uncertainty alone as an active gesture.
    pub fn editor_has_unsettled_events(&self) -> bool {
        let gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        !gesture_state.active.is_empty()
            || (!gesture_state.uncertain && gesture_state.consumer_pending)
            || gesture_state.close_boundary_pending
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > read_sequence
            || self.editor_has_active_user_gesture()
            || self.active_editor_restores.load(Ordering::Acquire) != 0
    }

    /// Whether the producer has a user Begin without a matching End.
    pub fn editor_has_active_user_gesture(&self) -> bool {
        self.transport
            .atomic_u64(EDITOR_ACTIVE_GESTURES)
            .load(Ordering::Acquire)
            != 0
    }
    /// Classifies VST3 bare values and explicitly attributed vendor notifications.
    pub fn is_external_editor_event(&self, kind: SandboxEditorEventKind) -> bool {
        self.transport.editor_event_is_external(kind as u32)
    }

    fn begin_editor_restore(&self) -> SandboxEditorRestoreGuard<'_> {
        self.active_editor_restores.fetch_add(1, Ordering::AcqRel);
        self.editor_restore_revision.fetch_add(1, Ordering::AcqRel);
        SandboxEditorRestoreGuard {
            active_restores: &self.active_editor_restores,
            restore_revision: &self.editor_restore_revision,
        }
    }

    /// Reports whether a previously issued capture token still describes the
    /// current drained native-editor boundary.
    pub fn editor_capture_token_is_current(&self, token: SandboxEditorCaptureToken) -> bool {
        let gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        self.settled_control_input_sequence() == Some(token.control_input_sequence)
            && self.midi_input_revision.load(Ordering::Acquire) == token.midi_input_revision
            && !gesture_state.uncertain
            && gesture_state.active.is_empty()
            && !gesture_state.consumer_pending
            && !gesture_state.close_boundary_pending
            && self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                == token.protected_sequence
            && token.protected_sequence <= read_sequence
            && (!gesture_state.consumer_attached || !self.editor_has_active_user_gesture())
            && self.active_editor_restores.load(Ordering::Acquire) == 0
            && self.editor_restore_revision.load(Ordering::Acquire) == token.restore_revision
            && self.editor_uncertainty_revision.load(Ordering::Acquire)
                == token.uncertainty_revision
            && !self.capture_gap_latched.load(Ordering::Acquire)
            && !self.recovery_pending()
            && self.recovery_generation.load(Ordering::Acquire) == token.recovery_generation
    }

    /// Validates a capture before removing its processor. Unlike a normal Save,
    /// a later capture cannot pick up a vendor change once the processor is gone.
    pub fn retirement_capture_token_is_current(&self, token: SandboxEditorCaptureToken) -> bool {
        self.editor_capture_token_is_current(token)
            && self
                .transport
                .atomic_u64(EDITOR_VENDOR_SEQUENCE)
                .load(Ordering::Acquire)
                == token.vendor_sequence
    }

    /// Clears recoverable editor uncertainty only after the captured full state
    /// has been committed through the project persistence transaction.
    pub fn acknowledge_authoritative_editor_state(&self, token: SandboxEditorCaptureToken) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        if gesture_state.uncertain
            || !gesture_state.active.is_empty()
            || gesture_state.consumer_pending
            || gesture_state.close_boundary_pending
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                != token.protected_sequence
            || token.protected_sequence > read_sequence
            || (gesture_state.consumer_attached && self.editor_has_active_user_gesture())
            || self.active_editor_restores.load(Ordering::Acquire) != 0
            || self.editor_restore_revision.load(Ordering::Acquire) != token.restore_revision
            || self.editor_uncertainty_revision.load(Ordering::Acquire)
                != token.uncertainty_revision
        {
            return false;
        }
        gesture_state.authoritative_capture_required = self
            .transport
            .atomic_u64(EDITOR_VENDOR_SEQUENCE)
            .load(Ordering::Acquire)
            != token.vendor_sequence;
        gesture_state.captured_vendor_sequence = token.vendor_sequence;
        self.editor_uncertainty_revision
            .fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Returns the latency reported to PDC.
    pub const fn latency_samples(&self) -> u32 {
        self.latency_samples
    }

    /// Returns the dynamic latency reported by the child plug-in.
    pub fn dynamic_latency_samples(&self) -> u32 {
        if self.cross_process {
            self.transport
                .child_delay_samples()
                .load(Ordering::Acquire)
                .saturating_add(SANDBOX_TRANSPORT_LATENCY_BLOCKS * self.block_frames as u32)
        } else {
            self.latency_samples
        }
    }

    /// Returns how many RT blocks fell back because the child was late or dead.
    pub fn underrun_count(&self) -> u64 {
        self.underruns.load(Ordering::Acquire)
    }

    /// Returns how the child recovered events of input blocks it skipped.
    ///
    /// Lock-free and allocation-free; the counters are cumulative for the
    /// lifetime of this chain's shared memory.
    pub fn input_event_diagnostics(&self) -> SandboxInputEventDiagnostics {
        let stat = |index| {
            self.transport
                .input_event_stat(index)
                .load(Ordering::Relaxed)
        };
        SandboxInputEventDiagnostics {
            recovered_blocks: stat(INPUT_STAT_RECOVERED_BLOCKS),
            lost_blocks: stat(INPUT_STAT_LOST_BLOCKS),
            dropped_events: stat(INPUT_STAT_DROPPED_EVENTS),
            forced_releases: stat(INPUT_STAT_FORCED_RELEASES),
        }
    }

    /// Returns true when this chain is backed by a child process.
    pub const fn is_cross_process(&self) -> bool {
        self.cross_process
    }

    /// Returns true if the child plugin's latency is clamped.
    pub fn is_latency_clamped(&self) -> bool {
        self.transport.latency_clamped().load(Ordering::Acquire) != 0
    }

    /// Returns the raw (unclamped) latency reported by the child plugin.
    pub fn raw_latency_samples(&self) -> u32 {
        self.transport.raw_latency_samples().load(Ordering::Acquire)
    }

    /// Kills the child process for crash-containment tests.
    pub fn kill_child_for_test(&self) {
        let Ok(mut child) = self.child.lock() else {
            return;
        };
        if let Some(child) = &mut *child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Marks the child process unhealthy; subsequent RT calls bypass.
    pub fn mark_unhealthy(&self) {
        self.set_health(PluginHealth::Unavailable);
    }

    /// Marks the instance as deliberately closed before engine-owned teardown.
    pub fn mark_intentionally_closed(&self) {
        self.set_health(PluginHealth::IntentionallyClosed);
    }

    /// Whether both primary transport mappings were successfully pinned at startup.
    #[cfg(target_os = "linux")]
    pub fn transport_locked(&self) -> bool {
        self.transport
            .atomic_u32(UNLOCKED_OFFSET)
            .load(Ordering::Acquire)
            == 0
    }

    /// Returns the current coarse health state.
    pub fn health(&self) -> PluginHealth {
        PluginHealth::from_code(self.transport.health().load(Ordering::Acquire))
    }

    /// Overrides how long a stale heartbeat is tolerated before the child is
    /// declared hung. Intended for tests; production uses [`SANDBOX_HANG_DEADLINE`].
    pub fn set_hang_deadline(&self, deadline: Duration) {
        if let Ok(mut monitor) = self.monitor.lock() {
            monitor.hang_deadline = deadline;
        }
    }

    /// Polls child process and heartbeat state from a non-RT owner.
    pub fn poll_health(&self) -> PluginHealth {
        let current = self.health();
        if matches!(
            current,
            PluginHealth::Crashed | PluginHealth::Unavailable | PluginHealth::IntentionallyClosed
        ) {
            return current;
        }
        let mut child = match self.child.lock() {
            Ok(child) => child,
            Err(_) => {
                self.set_health(PluginHealth::Crashed);
                return PluginHealth::Crashed;
            }
        };
        let Some(child) = &mut *child else {
            return PluginHealth::Available;
        };
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => {
                let health = if current == PluginHealth::IntentionallyClosed {
                    PluginHealth::IntentionallyClosed
                } else {
                    PluginHealth::Crashed
                };
                self.set_health(health);
                return health;
            }
            Ok(None) => {}
        }
        let mut monitor = match self.monitor.lock() {
            Ok(monitor) => monitor,
            Err(_) => {
                self.set_health(PluginHealth::Crashed);
                return PluginHealth::Crashed;
            }
        };
        let heartbeat = self.transport.heartbeat_sequence().load(Ordering::Acquire);
        let stale = monitor.observe_heartbeat(heartbeat);
        if stale > monitor.hang_deadline {
            self.set_health(PluginHealth::Crashed);
            return PluginHealth::Crashed;
        }
        // A missed output deadline is already handled and counted by the RT
        // reader. Bypassing a live child here would suppress new audio until
        // the next Service health poll, turning a short miss into a long gap.
        // Only process/heartbeat failures control the persistent bypass state.
        // A parked CLAP worker cannot advance its heartbeat. Keep the hard
        // hang deadline above, even when vendor state I/O never returns.
        let parked = self.clap_child
            && self
                .transport
                .restart_component_flags()
                .load(Ordering::Acquire)
                & RESTART_PAUSED
                != 0;
        let health = if !parked && stale > SANDBOX_HEARTBEAT_DEADLINE {
            PluginHealth::BypassedUnhealthy
        } else {
            PluginHealth::Available
        };
        self.set_health(health);
        health
    }

    fn set_health(&self, health: PluginHealth) {
        self.transport
            .health()
            .store(health.code(), Ordering::Release);
    }

    /// Returns true when this chain is backed by a child process.
    pub fn has_child_process(&self) -> bool {
        self.child.lock().is_ok_and(|child| child.is_some())
    }

    /// Sends a deliberate child termination request for non-RT graph teardown.
    pub fn shutdown_child(&self) {
        let _ = self.shutdown_child_with_status();
    }

    /// Stops the child with the normal bounded teardown, returning whether it
    /// exited before the supervisor had to force-kill it.
    pub fn shutdown_child_with_status(&self) -> bool {
        self.mark_intentionally_closed();
        let Ok(mut child) = self.child.lock() else {
            return false;
        };
        if let Some(child) = &mut *child {
            let start = Instant::now();
            let timeout = Duration::from_millis(500);
            while start.elapsed() < timeout {
                if let Ok(Some(_)) = child.try_wait() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
            false
        } else {
            true
        }
    }

    /// Hold timeline attacks for an input-less VST3 instrument until the
    /// requested epoch is accepted. The first packet initializes the worker.
    pub fn defer_instrument_midi(&self, epoch: u64, waiting: bool) -> bool {
        if !self.reset_requires_control_thread || !self.is_instrument || !self.bus_inputs.is_empty()
        {
            return false;
        }
        let accepted = self.transport.atomic_u32(EPOCH_ACCEPTED_VALID);
        if accepted.load(Ordering::Acquire) == 0 {
            let seq = self.input_sequence.load(Ordering::Acquire);
            return waiting || (seq != 0 && self.input_epoch(seq) != epoch);
        }
        // On overflow the collector releases *after* the marked packet's
        // events. Let it consume that release before sending fresh attacks.
        let release = self.transport.input_release_all_pending();
        !self.automation_epoch_is_ready(epoch) || (waiting && release.load(Ordering::Acquire) != 0)
    }

    /// A scheduling hint for non-RT graph preparation, not a quiescence proof.
    /// Include the interval before the VST3 worker notices the new input epoch.
    pub fn control_thread_reset_pending(&self) -> bool {
        if !self.reset_requires_control_thread || self.health() == PluginHealth::Crashed {
            return false;
        }
        let sequence = self.transport.input_sequence().load(Ordering::Acquire);
        sequence != 0 && !self.automation_epoch_is_ready(self.input_epoch(sequence))
    }

    fn input_epoch(&self, sequence: u64) -> u64 {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        self.transport
            .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
            .load(Ordering::Acquire)
    }

    /// Whether generated lane values can be applied without retirement by a native
    /// epoch reset. A first epoch needs no reset; changed epochs replay their lane
    /// after reset acknowledgement, never as unreceipted manual controls.
    pub fn automation_epoch_is_ready(&self, epoch: u64) -> bool {
        !self.cross_process
            || self
                .transport
                .atomic_u32(EPOCH_ACCEPTED_VALID)
                .load(Ordering::Acquire)
                == 0
            || (self
                .transport
                .atomic_u64(EPOCH_ACCEPTED_TARGET)
                .load(Ordering::Acquire)
                == epoch
                && self.transport.pending_epoch_reset().is_none()
                && self.transport.epoch_gate().load(Ordering::Acquire) & EPOCH_GATE_BARRIER == 0)
    }

    /// Applies one sample-accurate parameter event without allocation or locks.
    pub fn push_parameter_event(&self, event: SandboxParameterEvent) -> bool {
        self.push_parameter_event_with_origin(event, 2)
    }

    /// Queues a generated lane value, which is re-evaluated from retained
    /// content time after discontinuities. It is not an unreceipted manual edit.
    pub fn push_automation_parameter_event(&self, event: SandboxParameterEvent) -> bool {
        self.push_parameter_event_with_origin(event, 1)
    }

    fn push_parameter_event_with_origin(&self, event: SandboxParameterEvent, origin: u32) -> bool {
        if !matches!(
            self.recovery_phase.load(Ordering::Acquire),
            RECOVERY_RUNNING | RECOVERY_ARMED | RECOVERY_AWAITING_RECEIPT
        ) {
            return false;
        }
        let Some(_submission) = self.begin_submission() else {
            return false;
        };
        if !self.transport.parameter_allowed(
            event.parameter_id,
            event.value,
            origin == 1 && self.clap_child,
        ) {
            return false;
        }
        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;
        if !self.transport.reserve_event_staging_slot(next_sequence) {
            self.transport.record_dropped_input_submission();
            return false;
        }

        let mut current_count = self
            .transport
            .param_event_count(block)
            .load(Ordering::Acquire);
        loop {
            if current_count >= MAX_BLOCK_PARAM_EVENTS as u32 {
                self.transport.record_dropped_input_submission();
                return false;
            }
            match self
                .transport
                .param_event_count(block)
                .compare_exchange_weak(
                    current_count,
                    current_count + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                Ok(_) => break,
                Err(actual) => current_count = actual,
            }
        }

        self.transport
            .parameter_origins(block)
            .fetch_or(origin, Ordering::AcqRel);
        let index = current_count as usize;
        self.staged_generated[index].store(origin == 1, Ordering::Relaxed);
        // The gain fixture reads a mirror updated immediately, before publication.
        if index == 0 {
            self.staged_base_gain.store(
                self.transport.gain_bits().load(Ordering::Relaxed),
                Ordering::Relaxed,
            );
        }
        let sample_offset = event
            .sample_offset
            .saturating_add(self.event_offset_base.load(Ordering::Acquire));
        self.transport
            .param_event_id(block, index)
            .store(event.parameter_id, Ordering::Release);
        self.transport
            .param_event_offset(block, index)
            .store(sample_offset as i32, Ordering::Release);
        self.transport
            .param_event_value(block, index)
            .store(event.value.to_bits(), Ordering::Release);

        if event.parameter_id == 0 {
            self.transport
                .gain_bits()
                .store(event.value.to_bits(), Ordering::Release);
        }

        self.last_event_offset
            .store(event.sample_offset, Ordering::Release);
        self.last_event_id
            .store(event.parameter_id, Ordering::Release);
        true
    }

    /// Under callback exclusion, can a stateless CLAP child be rebuilt without
    /// losing a queued or failed host edit? Capture checks the DSP receipt separately.
    pub fn clap_edits_delivered(&self) -> bool {
        self.is_clap_child()
            && self.poll_health() == PluginHealth::Available
            && !self.clap_delivery_failed()
            && self
                .clap_pending
                .iter()
                .all(|(key, _)| key.load(Ordering::Acquire) == u64::MAX)
    }

    /// Report post-commit delivery failure separately from draft rejection.
    pub fn clap_delivery_failed(&self) -> bool {
        self.clap_delivery_failed.load(Ordering::Acquire)
    }
    /// Service only, under callback exclusion. Run returned flushes after reopening RT.
    pub fn stage_clap_edit(
        &self,
        event: SandboxParameterEvent,
        playing: bool,
        restore: Option<bool>,
    ) -> Option<impl FnOnce() + '_> {
        if let Some(lane) = restore {
            self.mark_clap_restore(event, lane);
        } else if let Ok(mut ids) = self.clap_restoring.lock()
            && matches!(ids.get(&event.parameter_id), Some(Some(_)))
        {
            ids.remove(&event.parameter_id);
        }
        let failed = || self.clap_delivery_failed.store(true, Ordering::Release);
        if playing || restore == Some(false) {
            if !self.queue_clap_parameter(event) {
                failed();
            }
            return None;
        }
        let id = u64::from(event.parameter_id);
        let slots = &self.clap_pending;
        let find = |n| slots.iter().find(|(k, _)| k.load(Ordering::Acquire) == n);
        let Some((key, value)) = find(id).or_else(|| find(u64::MAX)) else {
            failed();
            return None;
        };
        key.store(CLAP_RESERVED, Ordering::Release);
        let mut reservation = ClapReservation(key, u64::MAX);
        Some(move || {
            match self.try_clap_flush(event) {
                Ok(true) => (),
                Ok(false) if self.parameter_event_is_valid(event) => {
                    value.store(event.value.to_bits(), Ordering::Relaxed);
                    reservation.1 = id;
                }
                _ => failed(),
            }
            drop(reservation);
        })
    }
    /// Check capacity before committing a Service batch. The only concurrent
    /// consumer can free slots but cannot add another pending ID.
    pub fn can_queue_clap_parameters(&self, ids: impl Iterator<Item = u32>) -> bool {
        Self::can_queue(&self.clap_pending, ids)
    }
    /// Service thread only. Reserve storage before committing a native lane release.
    pub fn can_queue_native_restores(&self, ids: impl Iterator<Item = u32>) -> bool {
        let slots = self.native_restores.get_or_init(|| {
            (0..MAX_BLOCK_PARAM_EVENTS)
                .map(|_| (AtomicU64::new(u64::MAX), AtomicU64::new(0)))
                .collect()
        });
        Self::can_queue(slots, ids)
    }
    fn can_queue(slots: &[(AtomicU64, AtomicU64)], ids: impl Iterator<Item = u32>) -> bool {
        let free = slots
            .iter()
            .filter(|(key, _)| key.load(Ordering::Acquire) == u64::MAX)
            .count();
        ids.filter(|&id| {
            !slots
                .iter()
                .any(|(key, _)| key.load(Ordering::Acquire) == u64::from(id))
        })
        .count()
            <= free
    }
    /// One serialized Service producer; replace an unconsumed edit to the same ID.
    /// u64::MAX is vacant, u64::MAX-1 is exclusively claimed, all CLAP IDs fit u32.
    fn queue_clap_parameter(&self, event: SandboxParameterEvent) -> bool {
        if !self.clap_child || !self.parameter_event_is_valid(event) {
            return false;
        }
        Self::queue_parameter(&self.clap_pending, event)
    }
    /// Enqueue a committed native override after capacity and value validation.
    pub fn queue_native_restore(&self, event: SandboxParameterEvent) -> bool {
        let queued = self
            .native_restores
            .get()
            .is_some_and(|slots| Self::queue_parameter(slots, event));
        if queued {
            self.native_restore_pending.store(true, Ordering::Release);
        }
        queued
    }
    fn queue_parameter(slots: &[(AtomicU64, AtomicU64)], event: SandboxParameterEvent) -> bool {
        let id = u64::from(event.parameter_id);
        for expected in [id, u64::MAX] {
            for (key, value) in slots {
                if key.load(Ordering::Acquire) == expected
                    && key
                        .compare_exchange(
                            expected,
                            u64::MAX - 1,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                {
                    value.store(event.value.to_bits(), Ordering::Relaxed);
                    key.store(id, Ordering::Release);
                    return true;
                }
            }
        }
        false
    }
    /// Single audio consumer, after activation resumes, before generated lanes.
    pub fn drain_clap_parameters(&self) {
        self.drain_pending(&self.clap_pending);
    }
    /// Query only while the capture guard prevents the callback from draining slots.
    pub fn native_restore_pending_for(&self, id: u32) -> bool {
        self.native_restores.get().is_some_and(|slots| {
            slots
                .iter()
                .any(|(key, _)| key.load(Ordering::Acquire) == u64::from(id))
        })
    }
    /// Drain retained native overrides only after the activation gate reopens.
    /// OnceLock::get does not wait for initialization on the control thread.
    pub fn drain_native_restores(&self, epoch: u64) {
        if self.native_restore_pending.load(Ordering::Acquire)
            && self.automation_epoch_is_ready(epoch)
            && let Some(slots) = self.native_restores.get()
            && self.native_restore_pending.swap(false, Ordering::AcqRel)
            && !self.drain_pending(slots)
        {
            self.native_restore_pending.store(true, Ordering::Release);
        }
    }
    fn drain_pending(&self, slots: &[(AtomicU64, AtomicU64)]) -> bool {
        let mut complete = true;
        for (key, value) in slots {
            let id = key.load(Ordering::Acquire);
            let Ok(parameter_id) = u32::try_from(id) else {
                continue;
            };
            if key
                .compare_exchange(id, u64::MAX - 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            let event = SandboxParameterEvent {
                parameter_id,
                sample_offset: 0,
                value: f64::from_bits(value.load(Ordering::Relaxed)),
            };
            let consumed = self.push_parameter_event(event);
            complete &= consumed;
            key.store(if consumed { u64::MAX } else { id }, Ordering::Release);
        }
        complete
    }
    /// Private graph preparation: only pending values need a slot.
    pub fn flush_clap_parameter(&self, event: SandboxParameterEvent) -> Result<(), SandboxError> {
        (self.try_clap_flush(event)? || self.queue_clap_parameter(event))
            .then_some(())
            .ok_or_else(|| SandboxError::UnknownParameter(event.parameter_id.to_string()))
    }
    fn try_clap_flush(&self, event: SandboxParameterEvent) -> Result<bool, SandboxError> {
        if self.clap_child && self.parameter_event_is_valid(event) {
            let response = self.send_command_and_wait(&format!(
                "flush {} {}\n",
                event.parameter_id, event.value
            ))?;
            match response.trim() {
                "ok" => return Ok(true),
                "ok pending" => return Ok(false),
                _ => (),
            }
        }
        Err(SandboxError::UnknownParameter(
            event.parameter_id.to_string(),
        ))
    }
    /// Track restoration origin until the pending slot drains or is superseded.
    /// Only control threads access the set; ordinary overrides are replayable.
    fn mark_clap_restore(&self, event: SandboxParameterEvent, lane: bool) {
        let mut ids = self
            .clap_restoring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation = lane.then(|| {
            self.transport
                .atomic_u32(PARAMETER_DOMAIN_KIND)
                .load(Ordering::SeqCst)
        });
        let id = event.parameter_id;
        let pending = self
            .clap_pending
            .iter()
            .any(|(key, _)| key.load(Ordering::Acquire) == u64::from(id));
        if !pending || !lane || !ids.contains_key(&id) {
            ids.insert(id, generation);
        }
    }
    /// Whether a planned edit can replace this child from its committed state.
    /// Forgets missing-key restore markers only after the queue and a matching
    /// DSP receipt confirm delivery. Never stops or waits on the audio thread.
    pub fn clap_edit_replacement_ready(&self, state: Option<&str>) -> bool {
        if !self.clap_child
            || self.poll_health() != PluginHealth::Available
            || self.clap_delivery_failed()
            || self
                .clap_pending
                .iter()
                .any(|(k, _)| k.load(Ordering::Acquire) == CLAP_RESERVED)
            || self.has_input_gap()
            || self.recovery_pending()
            || self.may_have_vendor_edits()
            || self.reflected_state().as_ref().map(|hash| hash.as_deref()) != Some(state)
            || self.transport.require_certain_parameter_controls().is_err()
        {
            return false;
        }
        self.clap_restoring.lock().is_ok_and(|mut ids| {
            if !ids.values().any(Option::is_none) {
                return true;
            }
            if self.clap_pending.iter().any(|(key, _)| {
                let key = key.load(Ordering::Acquire);
                key == u64::MAX - 1
                    || u32::try_from(key).is_ok_and(|id| ids.get(&id) == Some(&None))
            }) {
                return false;
            }
            // The slot leaves the queue only after staging in the shared ring.
            // An unrelated later block must not invalidate a confirmed restore.
            // A short non-RT wait covers the worker finishing the final receipt.
            let deadline = Instant::now() + Duration::from_millis(5);
            while self.settled_control_input_sequence().is_none() {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::yield_now();
            }
            ids.retain(|_, origin| origin.is_some());
            true
        })
    }

    /// Only under callback exclusion. A pending lane release is already represented
    /// by the committed state; a pending missing-key Undo is not interchangeable.
    pub fn pending_clap_lanes_only(&self) -> bool {
        if !self.clap_child {
            return false;
        }
        let Ok(ids) = self.clap_restoring.lock() else {
            return false;
        };
        if ids.is_empty() {
            return false;
        }
        let generation = self
            .transport
            .atomic_u32(PARAMETER_DOMAIN_KIND)
            .load(Ordering::SeqCst);
        let mut found = false;
        for (key, _) in &self.clap_pending {
            let key = key.load(Ordering::Acquire);
            if key == u64::MAX - 1 {
                return false;
            }
            if let Ok(id) = u32::try_from(key)
                && let Some(origin) = ids.get(&id)
            {
                if *origin != Some(generation) {
                    return false;
                }
                found = true;
            }
        }
        found
            && self.health() == PluginHealth::Available
            && !self.clap_delivery_failed()
            && !self.has_input_gap()
            && self.settled_control_input_sequence().is_some()
    }
    fn require_delivered_restores(&self) -> Result<(), SandboxError> {
        if self.clap_child {
            let mut ids = self
                .clap_restoring
                .lock()
                .map_err(|_| SandboxError::Unhealthy)?;
            if !ids.is_empty() {
                // The consumer exclusively claims a slot before writing the ring.
                // Once published, the normal receipt and retirement checks apply.
                if self.clap_delivery_failed()
                    || self.clap_pending.iter().any(|(key, _)| {
                        let key = key.load(Ordering::Acquire);
                        key == u64::MAX - 1
                            || u32::try_from(key).is_ok_and(|id| ids.contains_key(&id))
                    })
                {
                    return Err(SandboxError::Unhealthy);
                }
                ids.clear();
            }
        }
        Ok(())
    }
    /// Snapshot a private live candidate after warmup, before applying overrides.
    /// Replace a hung or crashed candidate; ordinary refusals leave no baseline.
    pub fn snapshot_clap_initial_values(&self, state: Option<String>) -> bool {
        if !self.clap_child || self.clap_initial.get().is_some() {
            return false;
        }
        let generation = self
            .transport
            .atomic_u32(PARAMETER_DOMAIN_KIND)
            .load(Ordering::SeqCst);
        let mut values = std::collections::HashMap::new();
        let mut total = None;
        loop {
            let start = values.len();
            let line = match self.send_command_and_wait(&format!("initial_values {start}\n")) {
                Ok(line) => line,
                Err(_) => return self.poll_health() == PluginHealth::Crashed,
            };
            let mut words = line.split_ascii_whitespace();
            if words.next() != Some("values")
                || words.next().and_then(|v| v.parse().ok()) != Some(generation)
            {
                return false;
            }
            let Some(count) = words.next().and_then(|n| n.parse::<usize>().ok()) else {
                return false;
            };
            if count > AU_PARAMETER_DOMAIN_CAPACITY || *total.get_or_insert(count) != count {
                return false;
            }
            for word in words {
                let Some((id, bits)) = word.split_once(':') else {
                    return false;
                };
                let (Ok(id), Ok(bits)) = (id.parse(), u64::from_str_radix(bits, 16)) else {
                    return false;
                };
                let value = f64::from_bits(bits);
                if !self.transport.parameter_value_is_valid(id, value)
                    || values.insert(id, value).is_some()
                {
                    return false;
                }
            }
            if values.len() != count.min(start + CLAP_VALUE_PAGE)
                || generation
                    != self
                        .transport
                        .atomic_u32(PARAMETER_DOMAIN_KIND)
                        .load(Ordering::SeqCst)
            {
                return false;
            }
            if values.len() == count {
                break;
            }
        }
        let _ = self.clap_initial.set(ClapInitialValues {
            generation,
            state,
            values,
        });
        false
    }
    /// Resolve an absent override against this tenant's initial program, never live readback.
    pub fn clap_initial_value(&self, state: Option<&str>, id: u32) -> Option<f64> {
        let initial = self.clap_initial.get()?;
        let value = *initial.values.get(&id)?;
        (initial.state.as_deref() == state
            && self.reflected_state()?.as_deref() == state
            && !self.clap_delivery_failed()
            && self.health() == PluginHealth::Available
            && self.transport.require_certain_parameter_controls().is_ok()
            && self.transport.parameter_value_is_valid(id, value)
            && self
                .transport
                .atomic_u32(PARAMETER_DOMAIN_KIND)
                .load(Ordering::SeqCst)
                == initial.generation)
            .then_some(value)
    }
    /// Whether the active tenant is an external CLAP processor.
    pub fn is_clap_child(&self) -> bool {
        self.clap_child
    }

    /// Validates every point against one child-published generation without writing.
    pub fn clap_lane_is_valid(&self, id: u32, mut values: impl Iterator<Item = f64>) -> bool {
        let generation = self.transport.atomic_u32(PARAMETER_DOMAIN_KIND);
        let before = generation.load(Ordering::SeqCst);
        self.clap_child
            && before & 1 != 0
            && values.all(|v| self.transport.parameter_allowed(id, v, true))
            && generation.load(Ordering::SeqCst) == before
    }

    /// Checks whether a parameter event has a supported id and finite in-range value.
    pub fn parameter_event_is_valid(&self, event: SandboxParameterEvent) -> bool {
        self.transport
            .parameter_value_is_valid(event.parameter_id, event.value)
    }

    /// Queues one sample-accurate MIDI note event without allocation or locks.
    pub fn push_note_event(&self, event: SandboxNoteEvent) -> bool {
        let channel = event.channel.min(15);
        let status = if event.note_on {
            0x90 | channel
        } else {
            0x80 | channel
        };
        self.push_midi_event(SandboxMidiEvent {
            sample_offset: event.sample_offset,
            data: [
                status,
                event.key.min(127),
                if event.note_on {
                    event.velocity.min(127)
                } else {
                    0
                },
            ],
        })
    }

    /// A sparse RT producer must announce a changed transport epoch even in
    /// silence. The child retires that packet during reset. Wait for acceptance
    /// before sending its replacement; never pump packets while reset stalls.
    pub fn needs_bypass_submission(&self, epoch: u64) -> bool {
        let sequence = self.input_sequence.load(Ordering::Acquire);
        let next = sequence.wrapping_add(1) as usize % SANDBOX_RING_BLOCKS;
        if self.transport.input_owner_load(next) == protocol_v2::SlotOwner::Writing as u32 {
            return true;
        }
        if sequence == 0 || !self.cross_process || self.health() != PluginHealth::Available {
            return false;
        }
        // An older reset can retire a newer announcement too. Acquire its
        // watermark *before* checking the barrier: retirement is published
        // inside the barrier, so seeing it cannot pair with a pre-reset gate.
        let retired = self
            .transport
            .retired_input_sequence()
            .load(Ordering::Acquire)
            == sequence;
        if self.transport.pending_epoch_reset().is_some()
            || self.transport.epoch_gate().load(Ordering::Acquire) & EPOCH_GATE_BARRIER != 0
        {
            return false;
        }
        retired || (self.input_epoch(sequence) != epoch && !self.automation_epoch_is_ready(epoch))
    }

    /// Queues one sample-accurate raw MIDI event without allocation or locks.
    pub fn push_midi_event(&self, event: SandboxMidiEvent) -> bool {
        self.midi_input_revision.fetch_add(1, Ordering::AcqRel);
        if self.recovery_phase.load(Ordering::Acquire) != RECOVERY_RUNNING {
            return false;
        }
        let Some(_submission) = self.begin_submission() else {
            return false;
        };
        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;
        if !self.transport.reserve_event_staging_slot(next_sequence) {
            self.transport.record_dropped_input_submission();
            return false;
        }
        let mut current_count = self
            .transport
            .note_event_count(block)
            .load(Ordering::Acquire);
        loop {
            if current_count >= MAX_BLOCK_PARAM_EVENTS as u32 {
                self.transport.record_dropped_input_submission();
                return false;
            }
            match self
                .transport
                .note_event_count(block)
                .compare_exchange_weak(
                    current_count,
                    current_count + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                Ok(_) => break,
                Err(actual) => current_count = actual,
            }
        }
        let index = current_count as usize;
        self.transport.note_event_offset(block, index).store(
            event
                .sample_offset
                .saturating_add(self.event_offset_base.load(Ordering::Acquire)),
            Ordering::Release,
        );
        self.transport
            .note_event_key(block, index)
            .store(u32::from(event.data[1]), Ordering::Release);
        let flags = u32::from(event.data[2]) | (u32::from(event.data[0]) << 8);
        self.transport
            .note_event_flags(block, index)
            .store(flags, Ordering::Release);
        true
    }

    /// Returns queued raw MIDI events for bridge contract tests.
    #[doc(hidden)]
    pub fn queued_midi_events_for_test(&self) -> Vec<SandboxMidiEvent> {
        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;
        let count = self
            .transport
            .note_event_count(block)
            .load(Ordering::Acquire)
            .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
        (0..count)
            .map(|index| {
                let flags = self
                    .transport
                    .note_event_flags(block, index)
                    .load(Ordering::Acquire);
                SandboxMidiEvent {
                    sample_offset: self
                        .transport
                        .note_event_offset(block, index)
                        .load(Ordering::Acquire),
                    data: [
                        ((flags >> 8) & 0xff) as u8,
                        self.transport
                            .note_event_key(block, index)
                            .load(Ordering::Acquire) as u8,
                        (flags & 0xff) as u8,
                    ],
                }
            })
            .collect()
    }

    /// Returns the frame count and the in-range raw MIDI events of the latest
    /// published packet, as the child receives them, for timing contract tests.
    #[doc(hidden)]
    pub fn published_midi_events_for_test(&self) -> (usize, Vec<SandboxMidiEvent>) {
        self.published_midi_packet_for_test(self.input_sequence.load(Ordering::Acquire))
    }

    /// Reads a packet still in the input ring after a short, completed test pass.
    #[doc(hidden)]
    pub fn published_midi_packet_for_test(&self, sequence: u64) -> (usize, Vec<SandboxMidiEvent>) {
        let latest = self.input_sequence.load(Ordering::Acquire);
        assert!(sequence <= latest && latest - sequence < SANDBOX_RING_BLOCKS as u64);
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let frames = self
            .transport
            .input_frame_count(block)
            .load(Ordering::Acquire) as usize;
        let count = self
            .transport
            .note_event_count(block)
            .load(Ordering::Acquire)
            .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
        let events = (0..count)
            .filter_map(|index| {
                let sample_offset = self
                    .transport
                    .note_event_offset(block, index)
                    .load(Ordering::Acquire);
                let flags = self
                    .transport
                    .note_event_flags(block, index)
                    .load(Ordering::Acquire);
                ((sample_offset as usize) < frames).then(|| SandboxMidiEvent {
                    sample_offset,
                    data: [
                        ((flags >> 8) & 0xff) as u8,
                        self.transport
                            .note_event_key(block, index)
                            .load(Ordering::Acquire) as u8,
                        (flags & 0xff) as u8,
                    ],
                })
            })
            .collect();
        (frames, events)
    }

    /// Returns the latest packet's native parameter events for timing tests.
    #[doc(hidden)]
    pub fn published_parameter_events_for_test(&self) -> Vec<SandboxParameterEvent> {
        let block = self.input_sequence.load(Ordering::Acquire) as usize % SANDBOX_RING_BLOCKS;
        let count = self
            .transport
            .param_event_count(block)
            .load(Ordering::Acquire)
            .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
        (0..count)
            .map(|index| SandboxParameterEvent {
                sample_offset: self
                    .transport
                    .param_event_offset(block, index)
                    .load(Ordering::Acquire) as u32,
                parameter_id: self
                    .transport
                    .param_event_id(block, index)
                    .load(Ordering::Acquire),
                value: f64::from_bits(
                    self.transport
                        .param_event_value(block, index)
                        .load(Ordering::Acquire),
                ),
            })
            .collect()
    }

    /// Last accepted event offset, exposed for bridge timing tests.
    pub fn last_event_offset(&self) -> Option<u32> {
        let value = self.last_event_offset.load(Ordering::Acquire);
        (value != u32::MAX).then_some(value)
    }

    /// Begins a fixed-size block accumulation.
    pub fn begin_block(&self, frames: usize) -> bool {
        let Some(_submission) = self.begin_submission() else {
            return false;
        };
        if frames > self.block_frames {
            return false;
        }
        for sample in &self.input_block {
            sample.store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
        true
    }

    /// Sets one stereo input frame for the current block.
    pub fn set_input_frame(&self, frame: usize, left: f32, right: f32) -> bool {
        let Some(_submission) = self.begin_submission() else {
            return false;
        };
        if frame >= self.block_frames {
            return false;
        }
        let offset = frame * CHANNELS;
        self.input_block[offset].store(left.to_bits(), Ordering::Relaxed);
        self.input_block[offset + 1].store(right.to_bits(), Ordering::Relaxed);
        true
    }

    /// Copies a prepared stereo block under one submission admission guard.
    ///
    /// This stages samples only; `process_block_rt` retains the existing release
    /// publication and receipt protocol. Shared staging samples remain atomic.
    pub fn set_input_block(&self, input: impl ExactSizeIterator<Item = (f32, f32)>) -> bool {
        let Some(_submission) = self.begin_submission() else {
            return false;
        };
        if input.len() > self.block_frames {
            return false;
        }
        for (destination, (left, right)) in self.input_block.chunks_exact(CHANNELS).zip(input) {
            destination[0].store(left.to_bits(), Ordering::Relaxed);
            destination[1].store(right.to_bits(), Ordering::Relaxed);
        }
        true
    }

    /// Reserves the next input sequence for publication.
    ///
    /// The event slot that pushes made after this publication will target is
    /// invalidated and emptied *before* the local sequence advances, so a push
    /// can never land in a slot that still carries an older generation's
    /// events. Lock-free and allocation-free.
    fn advance_input_sequence(&self) -> Option<u64> {
        let upcoming = self.input_sequence.load(Ordering::Acquire) + 1;
        if !self.transport.reserve_event_staging_slot(upcoming)
            || !self.transport.prepare_following_input_slot(upcoming + 1)
            || !self.transport.input_owner_cas(
                upcoming as usize % SANDBOX_RING_BLOCKS,
                protocol_v2::SlotOwner::Writing,
                protocol_v2::SlotOwner::Reading,
            )
        {
            self.transport.record_dropped_input_submission();
            return None;
        }
        Some(self.input_sequence.fetch_add(1, Ordering::AcqRel) + 1)
    }

    fn capture_legacy_context(&self, sequence: u64, frames: usize) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let stream_epoch = self.stream_epoch.load(Ordering::Acquire);
        let render_start = self
            .render_cursor
            .fetch_add(frames as u64, Ordering::AcqRel);
        self.transport
            .input_stream_epoch(block)
            .store(stream_epoch, Ordering::Release);
        self.transport
            .input_render_start(block)
            .store(render_start, Ordering::Release);
        let transport_epoch = self
            .transport
            .try_read_transport_info(block)
            .map_or(0, |info| info.timeline_epoch);
        self.transport
            .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
            .store(transport_epoch, Ordering::Release);
        self.transport
            .atomic_u64(INPUT_PLAN_REVISION_BASE + block * 8)
            .store(0, Ordering::Release);
        self.transport
            .atomic_u64(INPUT_STATE_EPOCH_BASE + block * 8)
            .store(0, Ordering::Release);
        self.transport
            .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
            .store(
                render_start.saturating_add(
                    (frames as u64).saturating_mul(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS)),
                ),
                Ordering::Release,
            );
    }

    fn note_unpublished_legacy_interval(&self, frames: usize) {
        self.render_cursor
            .fetch_add(frames as u64, Ordering::AcqRel);
    }

    /// Publishes the input block and reads the fixed-latency output block if available.
    pub fn process_block_rt(&self, frames: usize) -> bool {
        let frames = frames.min(self.block_frames);
        let Some(_submission) = self.begin_submission() else {
            self.clear_output(frames);
            return false;
        };
        let frames = frames.min(self.block_frames);
        if self.health() != PluginHealth::Available {
            self.note_unpublished_legacy_interval(frames);
            self.copy_input_to_output(frames);
            return false;
        }
        let Some(_publication) = self.transport.begin_epoch_publication() else {
            self.note_unpublished_legacy_interval(frames);
            self.copy_input_to_output(frames);
            return false;
        };
        let Some(sequence) = self.advance_input_sequence() else {
            self.note_unpublished_legacy_interval(frames);
            self.copy_input_to_output(frames);
            return false;
        };
        self.capture_legacy_context(sequence, frames);

        self.transport
            .write_input(sequence, frames, &self.input_block, true, None);
        if !self.cross_process {
            self.process_locally(sequence, frames);
            if let Some(main_output) = self
                .bus_outputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
            {
                self.transport.mirror_legacy_output_to_bus(
                    sequence,
                    frames,
                    main_output.index as usize,
                );
            }
        }
        let expected = sequence.saturating_sub(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS));
        if expected == 0 {
            self.clear_output(frames);
            return false;
        }
        self.transport.reclaim_late_output_blocks(expected);
        if self.transport.output_sequence().load(Ordering::Acquire) < expected
            || !self.transport.has_output_block(expected)
        {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            self.copy_input_to_output(frames);
            return false;
        }
        let previous_frames = self
            .transport
            .input_frame_count(expected as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        if !self
            .transport
            .read_output(expected, previous_frames, &self.output_block, true)
        {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            self.copy_input_to_output(frames);
            return false;
        }
        self.output_sequence.store(expected, Ordering::Release);
        true
    }

    /// Publishes preallocated input buses and reads the corresponding fixed
    /// latency outputs without allocating or taking a lock.
    ///
    /// Bus order and channel widths are validated against the child ready
    /// descriptor. Unsupported layouts fail before publication, so a sidechain
    /// or auxiliary output is never silently folded into the main bus.
    pub fn process_buses_rt(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> bool {
        self.process_buses_rt_block(frames, inputs, outputs).ready
    }

    /// Processes one preallocated bus block without allocation, locking, or waiting.
    pub fn process_buses_rt_block(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> SandboxBusBlock {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        let ready = matches!(
            self.process_buses_rt_impl(frames, inputs, outputs, None, None, false),
            SandboxBlockStatus::Ready
        );
        SandboxBusBlock {
            output_frames,
            ready,
        }
    }

    /// Processes one preallocated bus block while waiting for the preceding child output.
    ///
    /// This method is for offline or service-thread rendering only. It has a
    /// bounded wait and therefore cannot hang when the child exits.
    pub fn process_buses_offline_block(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> SandboxBusBlock {
        self.process_offline_block_generic(frames, inputs, outputs, None, None)
            .map(|outcome| match outcome {
                SandboxOfflineBlockOutcome::Ready(block)
                | SandboxOfflineBlockOutcome::Priming(block) => block,
            })
            .unwrap_or_else(|error| SandboxBusBlock {
                output_frames: error.output_frames,
                ready: false,
            })
    }

    /// Offline variant of [`Self::process_bus_buffers_rt_block`] with a bounded wait.
    ///
    /// For offline or service-thread rendering only.
    pub fn process_bus_buffers_offline_block(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
    ) -> SandboxBusBlock {
        self.process_offline_block_generic(frames, inputs, &mut AtomicSinks(outputs), None, None)
            .map(|outcome| match outcome {
                SandboxOfflineBlockOutcome::Ready(block)
                | SandboxOfflineBlockOutcome::Priming(block) => block,
            })
            .unwrap_or_else(|error| SandboxBusBlock {
                output_frames: error.output_frames,
                ready: false,
            })
    }

    /// Checked offline variant that distinguishes expected reset latency from a real failure.
    pub fn process_bus_buffers_offline_block_checked(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
    ) -> Result<SandboxOfflineBlockOutcome, SandboxOfflineBlockError> {
        self.process_offline_block_generic(frames, inputs, &mut AtomicSinks(outputs), None, None)
    }

    /// Processes one offline quantum with the same validated context and subspan packet as RT.
    pub fn process_bus_buffers_offline_block_checked_with_context_and_subspans(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
        context: SandboxBlockContext,
        subspans: &[protocol_v2::SubspanRecord],
    ) -> Result<SandboxOfflineBlockOutcome, SandboxOfflineBlockError> {
        self.process_offline_block_generic(
            frames,
            inputs,
            &mut AtomicSinks(outputs),
            Some(context),
            Some(subspans),
        )
    }

    /// Returns the immutable qualification reported by this negotiated helper instance.
    /// Unknown/default qualification remains unqualified; it is never inferred from its backend.
    pub fn subspan_qualification(&self) -> SubspanQualification {
        self.subspan_qualification
    }

    /// Queues transport state for the upcoming audio block without allocation or locks.
    pub fn push_transport_info(&self, info: SandboxTransportInfo) {
        let Some(_submission) = self.begin_submission() else {
            return;
        };
        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;
        self.transport.write_transport_info(block, &info);
    }

    /// Processes engine-owned atomic bus buffers without allocation, locking, or waiting.
    ///
    /// Validation, block counting and results are identical to
    /// [`Self::process_buses_rt_block`].
    pub fn process_bus_buffers_rt_block(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
    ) -> SandboxBusBlock {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        let ready = matches!(
            self.process_buses_rt_impl(
                frames,
                inputs,
                &mut AtomicSinks(outputs),
                None,
                None,
                false
            ),
            SandboxBlockStatus::Ready
        );
        SandboxBusBlock {
            output_frames,
            ready,
        }
    }

    /// Processes a block with bounded musical subspans in one IPC transaction.
    ///
    /// `subspans` must be a nonempty, contiguous partition of `frames`; its
    /// records are copied into the negotiated fixed-capacity shared mapping.
    /// The complete packet keeps `context` render and delivery coordinates.
    pub fn process_bus_buffers_rt_block_with_context_and_subspans(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
        context: SandboxBlockContext,
        subspans: &[protocol_v2::SubspanRecord],
    ) -> SandboxBusBlock {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        if !valid_context_subspan_packet(
            frames,
            self.block_frames,
            self.ipc_session_id(),
            self.subspan_qualification,
            context,
            subspans,
        ) {
            let Some(_submission) = self.begin_submission() else {
                AtomicSinks(outputs).zero(output_frames.max(frames.min(self.block_frames)));
                return SandboxBusBlock {
                    output_frames,
                    ready: false,
                };
            };
            return self.reject_subspan_packet(frames, outputs, output_frames);
        }
        let ready = matches!(
            self.process_buses_rt_impl(
                frames,
                inputs,
                &mut AtomicSinks(outputs),
                Some(context),
                Some(subspans),
                true,
            ),
            SandboxBlockStatus::Ready
        );
        SandboxBusBlock {
            output_frames,
            ready,
        }
    }

    fn reject_subspan_packet(
        &self,
        frames: usize,
        outputs: &[SandboxBusBuffer],
        previous_frames: usize,
    ) -> SandboxBusBlock {
        let capacity = outputs
            .iter()
            .map(SandboxBusBuffer::frames)
            .max()
            .unwrap_or(0);
        let clear_frames = previous_frames
            .max(frames)
            .min(self.block_frames)
            .min(capacity);
        AtomicSinks(outputs).zero(clear_frames);
        self.last_block_frames
            .store(frames.min(self.block_frames), Ordering::Release);
        self.last_block_valid.store(false, Ordering::Release);
        self.underruns.fetch_add(1, Ordering::Relaxed);
        // Cleanup also covers the current callback's scratch, but FIFO output
        // accounting is strictly the preceding callback's bounded frame count.
        SandboxBusBlock {
            output_frames: previous_frames.min(self.block_frames).min(capacity),
            ready: false,
        }
    }

    /// Rejects a rendered interval whose strict transport context could not be
    /// prepared. The audio producer advances only its render cursor; this does
    /// not publish an input packet, sequence, watermark, or output receipt.
    /// Call from the sole audio producer for this chain.
    pub fn reject_context_interval(
        &self,
        frames: usize,
        outputs: &[SandboxBusBuffer],
    ) -> SandboxBusBlock {
        let Some(_submission) = self.begin_submission() else {
            if self.submission_gate.load(Ordering::Acquire) & RECOVERY_CLOSED != 0
                && frames != 0
                && frames <= self.block_frames
            {
                let _ =
                    self.render_cursor
                        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |start| {
                            start.checked_add(frames as u64)
                        });
            }
            AtomicSinks(outputs).zero(frames.min(self.block_frames));
            return SandboxBusBlock {
                output_frames: frames.min(self.block_frames),
                ready: false,
            };
        };
        #[cfg(any(test, feature = "test-activation-publisher"))]
        self.submission_test_barrier.after_admission();
        let previous_frames = self.last_block_frames.load(Ordering::Acquire);
        let block = self.reject_subspan_packet(frames, outputs, previous_frames);
        if frames != 0 && frames <= self.block_frames {
            let start = self.render_cursor.load(Ordering::Acquire);
            if let Ok(frames) = u64::try_from(frames)
                && let Some(end) = start.checked_add(frames)
            {
                // This wrapper is single-producer. One CAS keeps rejection
                // bounded and fails closed if that contract is violated.
                let _ = self.render_cursor.compare_exchange(
                    start,
                    end,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
        self.submission_gate
            .fetch_or(RECOVERY_CLOSED, Ordering::AcqRel);
        if self
            .recovery_phase
            .compare_exchange(
                RECOVERY_RUNNING,
                RECOVERY_REQUESTED,
                Ordering::Release,
                Ordering::Acquire,
            )
            .is_err()
        {
            // A second refused interval cannot silently leave an armed
            // generation accepting submissions after its continuity point.
            self.recovery_phase
                .store(RECOVERY_FAILED, Ordering::Release);
            self.submission_gate
                .fetch_or(RECOVERY_CLOSED, Ordering::AcqRel);
        }
        block
    }

    /// Advances a downstream stage across an interval it could not receive
    /// because an upstream stage is still pending. An armed recovery keeps its
    /// acknowledged identity; the first actual packet remains subject to the
    /// normal strict context and receipt checks. An outstanding first receipt
    /// cannot be skipped and therefore uses the strict rejection path.
    pub fn defer_context_interval(
        &self,
        frames: usize,
        outputs: &[SandboxBusBuffer],
    ) -> SandboxBusBlock {
        let phase = self.recovery_phase.load(Ordering::Acquire);
        if !matches!(
            phase,
            RECOVERY_REQUESTED | RECOVERY_DRAINING | RECOVERY_ARMED
        ) || frames == 0
            || frames > self.block_frames
        {
            return self.reject_context_interval(frames, outputs);
        }

        let start = self.render_cursor.load(Ordering::Acquire);
        let Some(end) = u64::try_from(frames)
            .ok()
            .and_then(|frames| start.checked_add(frames))
        else {
            return self.reject_context_interval(frames, outputs);
        };
        if self
            .render_cursor
            .compare_exchange(start, end, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return self.reject_context_interval(frames, outputs);
        }

        AtomicSinks(outputs).zero(frames);
        SandboxBusBlock {
            output_frames: frames,
            ready: false,
        }
    }

    /// Publishes engine-owned bus buffers with an explicit immutable block context.
    /// The context is validated and captured before the input generation becomes visible.
    /// Returns the immutable session identifier required by explicit block contexts.
    pub fn ipc_session_id(&self) -> u64 {
        self.transport.session_id
    }

    /// Processes atomic buses with caller-owned epoch/render identity.
    pub fn process_bus_buffers_rt_block_with_context(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
        context: SandboxBlockContext,
    ) -> SandboxBusBlock {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        let ready = matches!(
            self.process_buses_rt_impl(
                frames,
                inputs,
                &mut AtomicSinks(outputs),
                Some(context),
                None,
                true,
            ),
            SandboxBlockStatus::Ready
        );
        SandboxBusBlock {
            output_frames,
            ready,
        }
    }

    /// Processes engine-owned atomic bus buffers with explicit transport context without allocation, locking, or waiting.
    pub fn process_bus_buffers_rt_block_with_transport(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
        transport_info: Option<&SandboxTransportInfo>,
    ) -> SandboxBusBlock {
        if let Some(info) = transport_info {
            self.push_transport_info(*info);
        }
        self.process_bus_buffers_rt_block(frames, inputs, outputs)
    }

    fn process_offline_block_generic<S: BusSources + ?Sized, O: BusSinks + ?Sized>(
        &self,
        frames: usize,
        inputs: &S,
        outputs: &mut O,
        context: Option<SandboxBlockContext>,
        subspans: Option<&[protocol_v2::SubspanRecord]>,
    ) -> Result<SandboxOfflineBlockOutcome, SandboxOfflineBlockError> {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        if let (Some(context), Some(subspans)) = (context, subspans)
            && !valid_context_subspan_packet(
                frames,
                self.block_frames,
                self.ipc_session_id(),
                self.subspan_qualification,
                context,
                subspans,
            )
        {
            let Some(_submission) = self.begin_submission() else {
                outputs.zero(output_frames.max(frames.min(self.block_frames)));
                return Err(SandboxOfflineBlockError { output_frames });
            };
            let clear_frames = output_frames.max(frames.min(self.block_frames));
            outputs.zero(clear_frames);
            self.last_block_frames
                .store(clear_frames, Ordering::Release);
            self.last_block_valid.store(false, Ordering::Release);
            self.underruns.fetch_add(1, Ordering::Relaxed);
            return Err(SandboxOfflineBlockError { output_frames });
        }
        let sequence = self
            .input_sequence
            .load(Ordering::Acquire)
            .saturating_add(1);
        if self.cross_process && self.poll_health() != PluginHealth::Available {
            self.record_invalid_bus_block(frames);
            self.last_block_frames
                .store(frames.min(self.block_frames), Ordering::Release);
            self.last_block_valid.store(false, Ordering::Release);
            outputs.zero(output_frames);
            return Err(SandboxOfflineBlockError { output_frames });
        }
        if sequence > 1 && !self.wait_for_output_offline(sequence.saturating_sub(1)) {
            // Do not publish an invalid offline input: its staged events still
            // describe the abandoned block, not a silent recovery packet.
            self.last_block_frames
                .store(frames.min(self.block_frames), Ordering::Release);
            self.last_block_valid.store(false, Ordering::Release);
            outputs.zero(output_frames);
            return Err(SandboxOfflineBlockError { output_frames });
        }
        let status = self.process_buses_rt_impl(frames, inputs, outputs, context, subspans, true);
        // Offline callers have no physical-callback flush and wait for this
        // block's output next time, so wake the child directly.
        self.transport.wake_audio_worker_now();
        let block = SandboxBusBlock {
            output_frames,
            ready: status == SandboxBlockStatus::Ready,
        };
        match status {
            SandboxBlockStatus::Ready => Ok(SandboxOfflineBlockOutcome::Ready(block)),
            SandboxBlockStatus::Priming => Ok(SandboxOfflineBlockOutcome::Priming(block)),
            SandboxBlockStatus::Failed => Err(SandboxOfflineBlockError { output_frames }),
        }
    }

    /// Compatibility wrapper returning only the child-ready bit.
    pub fn process_buses_offline(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> bool {
        self.process_buses_offline_block(frames, inputs, outputs)
            .ready
    }

    fn process_buses_rt_impl<S: BusSources + ?Sized, O: BusSinks + ?Sized>(
        &self,
        frames: usize,
        inputs: &S,
        outputs: &mut O,
        context: Option<SandboxBlockContext>,
        subspans: Option<&[protocol_v2::SubspanRecord]>,
        strict_output_status: bool,
    ) -> SandboxBlockStatus {
        self.process_buses_rt_inner(
            frames,
            inputs,
            outputs,
            context,
            subspans,
            strict_output_status,
            false,
        )
    }

    /// Reads the receipt that the next publication would read, without
    /// publishing. An accumulating host quantum consumes it at the start of
    /// its first interval, exactly when a single-interval callback would
    /// submit, so the child keeps a full callback period per packet.
    ///
    /// Call from the sole audio producer, after queueing the next packet's
    /// transport info, and follow it with [`Self::publish_bus_buffers_rt_block`].
    /// Only the unqualified legacy-context path is supported.
    pub fn consume_bus_buffers_rt_receipt(&self, outputs: &[SandboxBusBuffer]) -> SandboxBusBlock {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        let mut sinks = AtomicSinks(outputs);
        let not_ready = SandboxBusBlock {
            output_frames,
            ready: false,
        };
        let Some(_submission) = self.begin_submission() else {
            sinks.zero(output_frames.min(self.block_frames));
            return not_ready;
        };
        let Some(_publication) = self.transport.begin_epoch_publication() else {
            sinks.zero(output_frames.min(self.block_frames));
            return not_ready;
        };
        if self.recovery_phase.load(Ordering::Acquire) != RECOVERY_RUNNING
            || self.health() != PluginHealth::Available
            || sinks.count() > MAX_AUDIO_BUSES
        {
            sinks.zero(output_frames.min(self.block_frames));
            return not_ready;
        }
        let sequence = self
            .input_sequence
            .load(Ordering::Acquire)
            .saturating_add(1);
        let slot = sequence as usize % SANDBOX_RING_BLOCKS;
        let context = SandboxBlockContext {
            session_id: self.transport.session_id,
            stream_epoch: self.stream_epoch.load(Ordering::Acquire),
            transport_epoch: self
                .transport
                .try_read_transport_info(slot)
                .map_or(0, |info| info.timeline_epoch),
            plan_revision: 0,
            state_epoch: 0,
            render_start: self.render_cursor.load(Ordering::Acquire),
            delivery_render_start: 0,
        };
        let previous_valid = self.last_block_valid.load(Ordering::Acquire);
        let status = self.read_rt_receipt(
            sequence,
            context,
            &mut sinks,
            output_frames,
            previous_valid,
            false,
            false,
        );
        SandboxBusBlock {
            output_frames,
            ready: status == SandboxBlockStatus::Ready,
        }
    }

    /// Sets the packet offset added to every subsequently queued parameter and
    /// MIDI event. An accumulating host quantum sets the frames it has already
    /// assembled, so events stay relative to the interval that produced them.
    pub fn set_event_offset_base(&self, frames: u32) {
        self.event_offset_base.store(frames, Ordering::Release);
    }

    /// Publishes one accumulated packet whose receipt was consumed by
    /// [`Self::consume_bus_buffers_rt_receipt`]. Validation, sequence and
    /// render/delivery coordinates are those of an ordinary RT submission;
    /// `outputs` are only cleared on refusal. Returns whether it was published.
    pub fn publish_bus_buffers_rt_block(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
    ) -> bool {
        self.process_buses_rt_inner(
            frames,
            inputs,
            &mut AtomicSinks(outputs),
            None,
            None,
            false,
            true,
        ) == SandboxBlockStatus::Priming
    }

    #[allow(clippy::too_many_arguments)]
    fn process_buses_rt_inner<S: BusSources + ?Sized, O: BusSinks + ?Sized>(
        &self,
        frames: usize,
        inputs: &S,
        outputs: &mut O,
        context: Option<SandboxBlockContext>,
        subspans: Option<&[protocol_v2::SubspanRecord]>,
        strict_output_status: bool,
        defer_receipt: bool,
    ) -> SandboxBlockStatus {
        // Check the acknowledged S+1 identity while the sequence, event
        // staging, and shared slot are still untouched. A wrong first packet
        // permanently closes this generation before it can publish anything.
        if self.recovery_phase.load(Ordering::Acquire) == RECOVERY_ARMED {
            let watermark = self.recovery_watermark.load(Ordering::Acquire);
            let expected_sequence = watermark.saturating_add(1);
            let slot = expected_sequence as usize % SANDBOX_RING_BLOCKS;
            let base = v2_header_offset(watermark as usize % SANDBOX_RING_BLOCKS);
            let previous =
                protocol_v2::Header::decode(&self.transport.mmap[base..base + V2_HEADER_BYTES]);
            let identity_matches = context.zip(previous.ok()).is_some_and(|(context, header)| {
                self.input_sequence
                    .load(Ordering::Acquire)
                    .saturating_add(1)
                    == expected_sequence
                    && context.session_id == header.session_id
                    && context.stream_epoch == header.stream_epoch
                    && context.transport_epoch == header.transport_epoch
                    && context.plan_revision == header.plan_revision
                    && context.state_epoch == header.state_epoch
                    && context.render_start >= self.recovery_render_minimum.load(Ordering::Acquire)
                    && self.transport.input_owner_load(slot)
                        != protocol_v2::SlotOwner::Reading as u32
            });
            if !identity_matches {
                self.recovery_phase
                    .store(RECOVERY_FAILED, Ordering::Release);
                self.submission_gate
                    .fetch_or(RECOVERY_CLOSED, Ordering::AcqRel);
                outputs.zero(frames.min(self.block_frames));
                return SandboxBlockStatus::Failed;
            }
        }
        let Some(_submission) = self.begin_submission() else {
            outputs.zero(frames.min(self.block_frames));
            return SandboxBlockStatus::Failed;
        };
        #[cfg(any(test, feature = "test-activation-publisher"))]
        self.submission_test_barrier.after_admission();
        let output_frames = self
            .last_block_frames
            .swap(frames.min(self.block_frames), Ordering::AcqRel);
        let previous_valid = self.last_block_valid.load(Ordering::Acquire);
        self.last_block_valid.store(false, Ordering::Release);
        let output_frames = output_frames.max(frames.min(self.block_frames));
        let Some(_publication) = self.transport.begin_epoch_publication() else {
            if context.is_none() {
                self.note_unpublished_legacy_interval(frames);
            }
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        };
        if frames > self.block_frames
            || inputs.count() > MAX_AUDIO_BUSES
            || outputs.count() > MAX_AUDIO_BUSES
        {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        let active_input_count = self
            .bus_inputs
            .iter()
            .filter(|descriptor| descriptor.active)
            .count();
        let active_output_count = self
            .bus_outputs
            .iter()
            .filter(|descriptor| descriptor.active)
            .count();
        if self
            .bus_inputs
            .iter()
            .chain(self.bus_outputs.iter())
            .any(|descriptor| {
                descriptor.active
                    && (descriptor.index as usize >= MAX_AUDIO_BUSES
                        || descriptor.channels != 1 && descriptor.channels != 2)
            })
        {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        if inputs.count() != active_input_count || outputs.count() != active_output_count {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        for position in 0..inputs.count() {
            let Some(descriptor) = self.bus_inputs.iter().filter(|d| d.active).nth(position) else {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            };
            if inputs.index(position) != descriptor.index
                || inputs.channels(position) != descriptor.channels
                || !inputs.valid(position, frames)
                || (0..position).any(|previous| inputs.index(previous) == inputs.index(position))
            {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            }
        }
        for position in 0..outputs.count() {
            let Some(descriptor) = self.bus_outputs.iter().filter(|d| d.active).nth(position)
            else {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            };
            if outputs.index(position) != descriptor.index
                || outputs.channels(position) != descriptor.channels
                || !outputs.valid(position, self.block_frames)
                || (0..position).any(|previous| outputs.index(previous) == outputs.index(position))
            {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            }
        }
        if self.health() != PluginHealth::Available {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        let Some(sequence) = self.advance_input_sequence() else {
            // One interval moves the render cursor once. Recording it as unpublished
            // and then publishing a placeholder would skip a block nobody dropped.
            if context.is_none() {
                self.note_unpublished_legacy_interval(frames);
            } else {
                self.record_invalid_bus_block(frames);
            }
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        };
        let slot = sequence as usize % SANDBOX_RING_BLOCKS;
        let default_render_start = self
            .render_cursor
            .fetch_add(frames as u64, Ordering::AcqRel);
        let default_stream_epoch = self.stream_epoch.load(Ordering::Acquire);
        let context = context.unwrap_or(SandboxBlockContext {
            session_id: self.transport.session_id,
            stream_epoch: default_stream_epoch,
            transport_epoch: self
                .transport
                .try_read_transport_info(slot)
                .map_or(0, |info| info.timeline_epoch),
            plan_revision: 0,
            state_epoch: 0,
            render_start: default_render_start,
            delivery_render_start: default_render_start.saturating_add(
                (frames as u64).saturating_mul(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS)),
            ),
        });
        let expected_delivery = context.render_start.saturating_add(
            (frames as u64).saturating_mul(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS)),
        );
        if context.session_id != self.transport.session_id
            || context.stream_epoch == 0
            || context.delivery_render_start != expected_delivery
            || u64::try_from(frames)
                .ok()
                .and_then(|frames| frames.checked_mul(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS)))
                .and_then(|latency| context.render_start.checked_add(latency))
                != Some(context.delivery_render_start)
            || self
                .transport
                .try_read_transport_info(slot)
                .is_some_and(|info| info.timeline_epoch != context.transport_epoch)
        {
            self.transport.abort_input_write(sequence);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        if self.recovery_phase.load(Ordering::Acquire) == RECOVERY_ARMED {
            self.recovery_phase
                .store(RECOVERY_AWAITING_RECEIPT, Ordering::Release);
        }
        self.transport
            .input_stream_epoch(slot)
            .store(context.stream_epoch, Ordering::Release);
        self.transport
            .input_render_start(slot)
            .store(context.render_start, Ordering::Release);
        for (base, value) in [
            (INPUT_TRANSPORT_EPOCH_BASE, context.transport_epoch),
            (INPUT_PLAN_REVISION_BASE, context.plan_revision),
            (INPUT_STATE_EPOCH_BASE, context.state_epoch),
            (INPUT_DELIVERY_RENDER_BASE, context.delivery_render_start),
        ] {
            self.transport
                .atomic_u64(base + slot * 8)
                .store(value, Ordering::Release);
        }
        self.input_block
            .iter()
            .take(frames * CHANNELS)
            .for_each(|sample| sample.store(0.0_f32.to_bits(), Ordering::Relaxed));
        for descriptor in self
            .bus_inputs
            .iter()
            .filter(|descriptor| descriptor.active)
        {
            self.transport
                .clear_bus_input(sequence, descriptor.index as usize, frames);
        }
        let main_input_index = self
            .bus_inputs
            .iter()
            .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
            .map(|descriptor| descriptor.index);
        for position in 0..inputs.count() {
            let index = inputs.index(position);
            let channels = inputs.channels(position);
            self.transport
                .write_bus_input_with(sequence, index as usize, frames, |frame| {
                    let left = inputs.left(position, frame);
                    let right = if channels == 2 {
                        inputs.right(position, frame)
                    } else {
                        0.0
                    };
                    (left, right)
                });
            if Some(index) == main_input_index {
                for frame in 0..frames {
                    self.input_block[frame * CHANNELS]
                        .store(inputs.left(position, frame).to_bits(), Ordering::Relaxed);
                    self.input_block[frame * CHANNELS + 1]
                        .store(inputs.right(position, frame).to_bits(), Ordering::Relaxed);
                }
            }
        }
        if let Some(main_input_index) = main_input_index
            && !(0..inputs.count()).any(|position| inputs.index(position) == main_input_index)
        {
            self.transport
                .clear_bus_input(sequence, main_input_index as usize, frames);
        }
        // The bus API has already written every active bus, including Main.
        // Publish the compatibility audio block without mirroring Main a
        // second time into the shared bus ring.
        self.transport
            .write_input(sequence, frames, &self.input_block, false, subspans);
        if !self.cross_process {
            self.process_locally(sequence, frames);
            if let Some(main_output) = self
                .bus_outputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
            {
                self.transport.mirror_legacy_output_to_bus(
                    sequence,
                    frames,
                    main_output.index as usize,
                );
            }
        }
        if defer_receipt {
            // The receipt this publication would read was already consumed.
            self.last_block_valid.store(true, Ordering::Release);
            return SandboxBlockStatus::Priming;
        }
        self.read_rt_receipt(
            sequence,
            context,
            outputs,
            output_frames,
            previous_valid,
            strict_output_status,
            true,
        )
    }

    /// Reads the fixed-latency receipt owed to the submission `sequence`.
    /// `context` is that submission's identity; `mark_valid` records that the
    /// submission itself completed (false when only consuming ahead of it).
    #[allow(clippy::too_many_arguments)]
    fn read_rt_receipt<O: BusSinks + ?Sized>(
        &self,
        sequence: u64,
        context: SandboxBlockContext,
        outputs: &mut O,
        output_frames: usize,
        previous_valid: bool,
        strict_output_status: bool,
        mark_valid: bool,
    ) -> SandboxBlockStatus {
        let expected = sequence.saturating_sub(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS));
        if expected <= self.offline_render_base.load(Ordering::Acquire) {
            outputs.zero(output_frames);
            if mark_valid {
                self.last_block_valid.store(true, Ordering::Release);
            }
            return SandboxBlockStatus::Priming;
        }
        self.transport.reclaim_late_output_blocks(expected);
        if self.transport.output_sequence().load(Ordering::Acquire) < expected
            || !self.transport.has_output_block(expected)
        {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            outputs.zero(output_frames);
            if mark_valid {
                self.last_block_valid.store(true, Ordering::Release);
            }
            return SandboxBlockStatus::Failed;
        }
        if !self.transport.begin_output_read(expected) {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            outputs.zero(output_frames);
            if mark_valid {
                self.last_block_valid.store(true, Ordering::Release);
            }
            return SandboxBlockStatus::Failed;
        }
        let output_header = self
            .transport
            .read_output_header(expected as usize % SANDBOX_RING_BLOCKS)
            .ok();
        let output_identity_matches = output_header.as_ref().is_some_and(|header| {
            valid_output_header(header, expected, context.session_id)
                && (!strict_output_status || header.status == 0)
                && header.session_id == context.session_id
                && header.stream_epoch == context.stream_epoch
                && header.transport_epoch == context.transport_epoch
                && header.plan_revision == context.plan_revision
                && header.state_epoch == context.state_epoch
                && header.delivery_render_start == context.render_start
        });
        if !previous_valid || !output_identity_matches {
            self.transport.end_output_read(expected);
            outputs.zero(output_frames);
            if mark_valid {
                self.last_block_valid.store(true, Ordering::Release);
            }
            return SandboxBlockStatus::Failed;
        }
        if self.recovery_phase.load(Ordering::Acquire) == RECOVERY_AWAITING_RECEIPT
            && expected
                == self
                    .recovery_watermark
                    .load(Ordering::Acquire)
                    .saturating_add(1)
            && strict_output_status
        {
            self.recovery_phase
                .store(RECOVERY_RUNNING, Ordering::Release);
        }
        if strict_output_status && let Some(header) = output_header.as_ref() {
            self.strict_receipt_certificate.store(header);
        }
        // Activation has a separate certificate so legacy reads cannot attest
        // strict recovery. Never wait on another real-time publisher.
        if let Some(header) = output_header.as_ref()
            && header.status == 0
            && self
                .activation_certificate_writer
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
        {
            self.activation_receipt_certificate.store(header);
            self.activation_certificate_writer
                .store(false, Ordering::Release);
        }
        let previous_frames = self
            .transport
            .input_frame_count(expected as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        for position in 0..outputs.count() {
            let index = outputs.index(position) as usize;
            let frames = previous_frames.min(self.block_frames);
            // The output slot is owned by this reader until end_output_read.
            // Decode/validate the bus once, not once per sample. Payload bytes
            // are immutable under that ownership; only the destination may be atomic.
            let (left, right) = self.transport.bus_output_planes(expected, index, frames);
            outputs.copy_bus(position, frames, left, right);
        }
        self.transport.end_output_read(expected);
        self.output_sequence.store(expected, Ordering::Release);
        if mark_valid {
            self.last_block_valid.store(true, Ordering::Release);
        }
        SandboxBlockStatus::Ready
    }

    fn record_invalid_bus_block(&self, frames: usize) {
        let Some(sequence) = self.advance_input_sequence() else {
            return;
        };
        let frames = frames.min(self.block_frames);
        self.capture_legacy_context(sequence, frames);
        self.input_block
            .iter()
            .take(frames * CHANNELS)
            .for_each(|sample| sample.store(0.0_f32.to_bits(), Ordering::Relaxed));
        self.transport
            .write_input(sequence, frames, &self.input_block, true, None);
        if !self.cross_process {
            self.process_locally(sequence, frames);
        }
    }

    /// Processes one block for a non-RT offline render, waiting for the child result.
    ///
    /// Unlike [`Self::process_block_rt`], this method may yield while a cross-process
    /// tenant finishes the fixed-latency block. It must never be called from an audio
    /// callback.
    pub fn process_block_offline(&self, frames: usize) -> bool {
        let Some(_submission) = self.begin_submission() else {
            return false;
        };
        let frames = frames.min(self.block_frames);
        if self.health() != PluginHealth::Available {
            self.copy_input_to_output(frames);
            return false;
        }
        let Some(sequence) = self.advance_input_sequence() else {
            self.copy_input_to_output(frames);
            return false;
        };
        self.capture_legacy_context(sequence, frames);

        // The child processes the latest published sequence and only recovers
        // the events of skipped blocks. Offline rendering can run faster than
        // the child and must not publish a newer block until the preceding one
        // has been consumed, or that block's audio would be skipped.
        if !self.wait_for_output_offline(sequence.saturating_sub(1)) {
            self.copy_input_to_output(frames);
            return false;
        }

        self.transport
            .write_input(sequence, frames, &self.input_block, true, None);
        if !self.cross_process {
            self.process_locally(sequence, frames);
        }
        let expected = sequence.saturating_sub(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS));
        if expected <= self.offline_render_base.load(Ordering::Acquire) {
            self.clear_output(frames);
            return false;
        }

        if !self.wait_for_output_offline(expected) {
            self.copy_input_to_output(frames);
            return false;
        }
        let previous_frames = self
            .transport
            .input_frame_count(expected as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        if !self
            .transport
            .read_output(expected, previous_frames, &self.output_block, false)
        {
            self.copy_input_to_output(frames);
            return false;
        }
        self.output_sequence.store(expected, Ordering::Release);
        true
    }

    fn wait_for_output_offline(&self, expected: u64) -> bool {
        if expected == 0 {
            return true;
        }
        if self.transport.output_sequence().load(Ordering::Acquire) >= expected {
            return self.transport.has_output_block(expected);
        }
        let cancelled = self.offline_cancellation();
        let deadline = Instant::now() + SANDBOX_HEARTBEAT_DEADLINE;
        while self.transport.output_sequence().load(Ordering::Acquire) < expected {
            if stop_requested(cancelled.as_deref()) {
                #[cfg(feature = "test-control-reset")]
                self.offline_receipt_wait_cancelled_for_test
                    .store(true, Ordering::Release);
                return false;
            }
            if self.health() != PluginHealth::Available || Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
        self.transport.has_output_block(expected)
    }

    /// Returns one stereo output frame from the last processed block.
    pub fn output_frame(&self, frame: usize) -> Option<(f32, f32)> {
        if frame >= self.block_frames {
            return None;
        }
        let offset = frame * CHANNELS;
        Some((
            f32::from_bits(self.output_block[offset].load(Ordering::Acquire)),
            f32::from_bits(self.output_block[offset + 1].load(Ordering::Acquire)),
        ))
    }

    /// Processes one interleaved stereo block through the RT contract.
    pub fn process_interleaved_block_rt(&self, input: &[f32], output: &mut [f32]) -> bool {
        let samples = input.len().min(output.len()).min(BLOCK_SAMPLES);
        let frames = samples / CHANNELS;
        let _ = self.begin_block(frames);
        let _ = self.set_input_block(
            input[..frames * CHANNELS]
                .chunks_exact(CHANNELS)
                .map(|frame| (frame[0], frame[1])),
        );
        let ready = self.process_block_rt(frames);
        for frame in 0..frames {
            let offset = frame * CHANNELS;
            if let Some((left, right)) = self.output_frame(frame) {
                output[offset] = left;
                output[offset + 1] = right;
            }
        }
        ready
    }

    fn copy_input_to_output(&self, frames: usize) {
        for sample in 0..frames * CHANNELS {
            self.output_block[sample].store(
                self.input_block[sample].load(Ordering::Relaxed),
                Ordering::Release,
            );
        }
    }

    fn clear_output(&self, frames: usize) {
        for sample in 0..frames * CHANNELS {
            self.output_block[sample].store(0.0_f32.to_bits(), Ordering::Release);
        }
    }

    fn process_locally(&self, sequence: u64, frames: usize) {
        if !self.transport.begin_output_block(sequence) {
            return;
        }
        let gain = f64::from_bits(self.transport.gain_bits().load(Ordering::Acquire)) as f32;
        let delay = self
            .transport
            .child_delay_samples()
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_LATENCY_SAMPLES as u32) as usize;
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames {
            for channel in 0..CHANNELS {
                let sample = frame * CHANNELS + channel;
                let value = f32::from_bits(self.input_block[sample].load(Ordering::Acquire)) * gain;
                let output = if delay == 0 {
                    value
                } else {
                    let cursor = self.local_delay_cursor.load(Ordering::Acquire) % delay;
                    let line = if channel == 0 {
                        &self.local_delay_left
                    } else {
                        &self.local_delay_right
                    };
                    let delayed =
                        f32::from_bits(line[cursor].swap(value.to_bits(), Ordering::AcqRel));
                    if channel == 1 {
                        self.local_delay_cursor.fetch_add(1, Ordering::AcqRel);
                    }
                    delayed
                };
                self.transport
                    .output_sample(block, sample)
                    .store(output.to_bits(), Ordering::Release);
            }
        }
        self.transport.publish_output_block(sequence);
    }
}

impl Drop for SandboxGainChain {
    fn drop(&mut self) {
        self.mark_intentionally_closed();
        if let Ok(mut child) = self.child.lock()
            && let Some(child) = &mut *child
            && child.try_wait().ok().flatten().is_none()
        {
            // CLAP returns the stopped processor to main after observing closure.
            // A stuck vendor must not hold teardown indefinitely.
            if self.clap_child
                && matches!(
                    wait_for_child_exit(child, SANDBOX_STARTUP_EXIT_GRACE),
                    Ok(Some(_))
                )
            {
                return;
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Bounded, host-woken child idle wait. IdleBackoff is only the old-OS fallback.
struct ChildWait {
    fallback: IdleBackoff,
}

impl ChildWait {
    fn new() -> Self {
        Self {
            fallback: IdleBackoff::new(),
        }
    }

    fn woke(&mut self) {
        self.fallback.woke();
    }

    fn idle(&mut self, transport: &SandboxTransport, last: u64) {
        if !transport.wait_primitive.available() {
            self.fallback.idle();
            return;
        }
        let bell = transport.atomic_u32(DOORBELL_BASE);
        let waiter = transport.atomic_u32(WAITER_OFFSET);
        if let Some(expected) = audio_wait::prepare(bell, waiter, transport.input_sequence(), last)
        {
            transport.wait_primitive.wait(bell, expected);
            waiter.store(0, Ordering::SeqCst);
        }
    }

    // Control barriers and a busy output slot also need pacing, even if there
    // is already a new input. They are retried after at most the same 3 ms.
    fn pause(&mut self, transport: &SandboxTransport) {
        self.idle(
            transport,
            transport.input_sequence().load(Ordering::Acquire),
        );
    }
}

/// Idle pacing for a sandbox child's block loop (compatibility fallback only).
///
/// The child has one callback period to pick up a new block, so it spins briefly
/// after the last one. Spinning unconditionally costs a full core per hosted
/// plug-in even in silence, which is what made a stray child so expensive: a
/// child whose supervisor died kept a core busy until it was killed by hand.
struct IdleBackoff {
    spins: u32,
}

impl IdleBackoff {
    /// Roughly half a millisecond of spinning, well inside one callback period.
    const SPIN_BUDGET: u32 = 512;
    /// Idle poll interval once the spin budget is spent.
    const IDLE_SLEEP: Duration = Duration::from_micros(200);

    const fn new() -> Self {
        Self { spins: 0 }
    }

    /// Records that a block arrived, so the next gap gets the full spin budget.
    fn woke(&mut self) {
        self.spins = 0;
    }

    /// Waits a little for the next block without burning a core on silence.
    fn idle(&mut self) {
        if self.spins < Self::SPIN_BUDGET {
            self.spins += 1;
            std::thread::yield_now();
        } else {
            std::thread::sleep(Self::IDLE_SLEEP);
        }
    }
}

/// Notices that the supervisor has gone away.
///
/// A child normally exits when the supervisor clears `health`. If the supervisor
/// dies without doing that — a crash, a killed test binary, an interrupted CLI —
/// nothing else ever tells the child to stop: it is reparented to init and runs
/// forever. Comparing the parent id against the one recorded at startup catches
/// exactly that, and is cheap enough to poll a few times a second.
struct ParentWatch {
    #[cfg(unix)]
    parent: u32,
    last_check: Instant,
}

enum PluginWorkerCommand {
    Save(PathBuf, std::sync::mpsc::SyncSender<String>),
    Load(PathBuf, std::sync::mpsc::SyncSender<String>),
    Parameters(String, std::sync::mpsc::SyncSender<String>),
    Parameter(u32, std::sync::mpsc::SyncSender<String>),
    RestoreProcessor(u32, f64, std::sync::mpsc::SyncSender<String>),
    AudioUnitReset(std::sync::mpsc::SyncSender<String>),
    #[cfg_attr(not(feature = "au-child"), allow(dead_code))]
    SilenceAndAuthorizeRebase(std::sync::mpsc::SyncSender<String>),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    WindowClosedSync(std::sync::mpsc::SyncSender<String>),
    Quit(std::sync::mpsc::SyncSender<String>),
}

fn worker_request(
    tx: &std::sync::mpsc::SyncSender<PluginWorkerCommand>,
    command: impl FnOnce(std::sync::mpsc::SyncSender<String>) -> PluginWorkerCommand,
) -> String {
    worker_request_timeout(tx, command, SANDBOX_CONTROL_TIMEOUT)
}

/// Waits for a state request while servicing the child's main run loop.
///
/// Plug-ins such as Kontakt 8 (AU) restore state by dispatching work onto the
/// main queue and waiting for it from the calling thread. Blocking the main
/// thread in `recv_timeout` deadlocks that handshake until the timeout fires.
fn worker_request_pumping(
    tx: &std::sync::mpsc::SyncSender<PluginWorkerCommand>,
    command: impl FnOnce(std::sync::mpsc::SyncSender<String>) -> PluginWorkerCommand,
    timeout: Duration,
) -> String {
    let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
    if tx.try_send(command(response_tx)).is_err() {
        return "error worker_busy".to_owned();
    }
    let deadline = Instant::now() + timeout;
    loop {
        match response_rx.recv_timeout(Duration::from_millis(2)) {
            Ok(response) => return response,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return "error worker_timeout".to_owned();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() >= deadline {
            return "error worker_timeout".to_owned();
        }
        native_editor::NativeEditor::pump_main_run_loop();
    }
}

fn worker_request_timeout(
    tx: &std::sync::mpsc::SyncSender<PluginWorkerCommand>,
    command: impl FnOnce(std::sync::mpsc::SyncSender<String>) -> PluginWorkerCommand,
    timeout: Duration,
) -> String {
    // Windows plug-ins (Massive X) SendMessage from their processing thread to
    // windows owned by this main thread. Blocking here without retrieving
    // messages deadlocks that call until the timeout, which turned an editor
    // close boundary into `worker_timeout` after a vendor preset change.
    #[cfg(windows)]
    {
        worker_request_pumping(tx, command, timeout)
    }
    #[cfg(not(windows))]
    {
        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
        if tx.try_send(command(response_tx)).is_err() {
            return "error worker_busy".to_owned();
        }
        response_rx
            .recv_timeout(timeout)
            .unwrap_or_else(|_| "error worker_timeout".to_owned())
    }
}

#[derive(Default)]
#[cfg(feature = "vst3-child")]
struct Vst3EditorStageTimings {
    loop_prefix: Duration,
    accessory_policy: Duration,
    main_run_loop: Duration,
    restart_service: Duration,
    parameter_service: Duration,
    editor_events: Duration,
    command_wait: Duration,
    view_setup: Duration,
    window_setup: Duration,
    frame_attach: Duration,
    attached_run_loop: Duration,
    show: Duration,
    hide: Duration,
    close_boundary: Duration,
}

#[cfg(feature = "vst3-child")]
fn diagnostic_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

#[cfg(all(feature = "vst3-child", any(target_os = "macos", windows)))]
unsafe extern "C" fn float_native_vst3_resize(
    context: *mut std::ffi::c_void,
    width: i32,
    height: i32,
) -> i32 {
    // `context` is the live IPlugView pointer. The callback runs on the child
    // native UI thread and the view remains owned by `active_view` until close.
    unsafe { float_vst3::native_view_on_size(context, width, height) }
}

#[cfg(all(feature = "vst3-child", windows))]
unsafe extern "C" fn float_native_vst3_constrain(
    context: *mut std::ffi::c_void,
    width: *mut i32,
    height: *mut i32,
) -> i32 {
    unsafe { float_vst3::native_view_constrain_size(context, width, height) }
}

#[cfg(all(feature = "vst3-child", windows))]
unsafe extern "C" fn float_native_vst3_scale(context: *mut std::ffi::c_void, factor: f32) -> i32 {
    unsafe { float_vst3::native_view_set_content_scale(context, factor) }
}

#[cfg(all(feature = "vst3-child", any(target_os = "macos", windows)))]
unsafe extern "C" fn float_native_vst3_resize_window(
    context: *mut std::ffi::c_void,
    width: i32,
    height: i32,
) -> i32 {
    i32::from(native_editor::NativeEditor::resize_raw(
        context, width, height,
    ))
}

#[cfg(feature = "vst3-child")]
extern "C" fn native_editor_event_callback(
    context: *mut std::ffi::c_void,
    kind: u32,
    parameter_id: u32,
    value: f64,
    gesture_id: u64,
) {
    // SAFETY: the callback is installed with the address of the child loop's
    // live SandboxTransport and is cleared when that processor is dropped.
    let transport = unsafe { context.cast::<SandboxTransport>().as_ref() };
    let Some(transport) = transport else {
        return;
    };
    let Some(kind) = SandboxEditorEventKind::from_raw(kind) else {
        // Unknown event kinds must invalidate any capture boundary instead of
        // silently disappearing from the sequence checked by the host.
        transport.push_unrecognized_editor_event(kind);
        return;
    };
    // Gesture boundaries do not use their value. Preserve them even if a
    // vendor supplies a non-finite placeholder; PerformEdit is also published
    // so the host can conservatively reject capture after seeing it.
    if kind.is_perform() && !value.is_finite() {
        transport.push_editor_event(SandboxEditorEvent {
            kind,
            parameter_id,
            value,
            gesture_id,
        });
        return;
    }
    transport.push_editor_event(SandboxEditorEvent {
        kind,
        parameter_id,
        value,
        gesture_id,
    });
}

#[cfg(feature = "au-child")]
struct AuEditorEvents<'a> {
    transport: &'a SandboxTransport,
    visible: std::cell::Cell<bool>,
}

#[cfg(feature = "au-child")]
extern "C" fn au_editor_event_callback(
    context: *mut std::ffi::c_void,
    kind: u32,
    _parameter_id: u32,
    value: f64,
    _gesture_id: u64,
) {
    // SAFETY: the AU callback runs on the main loop that owns this context.
    // The listener is disposed with the processor before the context drops.
    let events = unsafe { &*context.cast::<AuEditorEvents<'_>>() };
    if events.visible.get()
        && SandboxEditorEventKind::from_raw(kind).is_some_and(SandboxEditorEventKind::is_perform)
        && value.is_finite()
    {
        // The AU already applied the value. Treat the entire processor state as
        // authoritative instead of translating the callback into a project edit.
        events.transport.push_editor_event(SandboxEditorEvent {
            kind: SandboxEditorEventKind::ExternalState,
            parameter_id: 0,
            value: 0.0,
            gesture_id: 0,
        });
    }
}

/// Bounded work per child tick; the native counter keeps the remainder.
#[cfg(any(
    all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
    all(windows, feature = "vst3-child")
))]
const MAX_NATIVE_TOGGLES_PER_PUBLISH: u32 = 64;

/// Moves Space presses counted by the native editor window into the shared counter (child side).
#[cfg(any(
    all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
    all(windows, feature = "vst3-child")
))]
fn publish_native_transport_toggles(transport: &SandboxTransport) {
    let pressed =
        native_editor::NativeEditor::take_transport_toggles(MAX_NATIVE_TOGGLES_PER_PUBLISH);
    if pressed > 0 {
        transport
            .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
            .fetch_add(u64::from(pressed), Ordering::AcqRel);
    }
}

impl ParentWatch {
    const CHECK_PERIOD: Duration = Duration::from_millis(250);

    fn new() -> Self {
        Self {
            #[cfg(unix)]
            parent: std::os::unix::process::parent_id(),
            last_check: Instant::now(),
        }
    }

    /// Returns true once the process has been reparented, at most every 250 ms.
    fn parent_is_gone(&mut self) -> bool {
        if self.last_check.elapsed() < Self::CHECK_PERIOD {
            return false;
        }
        self.last_check = Instant::now();
        #[cfg(unix)]
        {
            let current_parent = std::os::unix::process::parent_id();
            current_parent != self.parent || current_parent == 1
        }
        #[cfg(not(unix))]
        {
            false
        }
    }
}

/// Ends a foreign plug-in child after its host loop returned.
///
/// Plug-in state has been handed back and the processor torn down by then, so
/// nothing is lost by skipping static destructors. Running them is what left
/// Kontakt 8 children crashing in `QApplication::~QApplication` or blocked
/// forever in `BAppModule::deInit` after the DAW had exited.
pub fn exit_plugin_child(result: Result<(), SandboxError>) -> ! {
    use std::io::Write as _;
    let code = match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("float-plugin-host: {error}");
            1
        }
    };
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    native_editor::NativeEditor::fast_exit(code)
}

/// One parameter event copied out of the shared input ring.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct InputParamEvent {
    parameter_id: u32,
    sample_offset: i32,
    value: f64,
}

/// Counters produced by one [`InputEventCollector::collect`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InputCollectStats {
    recovered_blocks: u64,
    lost_blocks: u64,
    dropped_events: u64,
}

/// Cumulative input-event recovery counters reported by a sandbox child.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandboxInputEventDiagnostics {
    /// Skipped input blocks whose events were recovered and replayed late.
    pub recovered_blocks: u64,
    /// Skipped input blocks whose events could not be recovered. Every such
    /// loss releases all notes the child had delivered and still held.
    pub lost_blocks: u64,
    /// Non-release events dropped because one processed block was full.
    pub dropped_events: u64,
    /// Explicit all-voice releases caused by event loss.
    pub forced_releases: u64,
}

/// Kind of a MIDI channel message as far as voice bookkeeping is concerned.
enum MidiVoiceEffect {
    NoteOn { channel: usize, key: u8 },
    NoteOff { channel: usize, key: u8 },
    SustainOn { channel: usize },
    SustainOff { channel: usize },
    AllNotesOff { channel: usize },
    Other,
}

fn midi_voice_effect(data: [u8; 3]) -> MidiVoiceEffect {
    let channel = usize::from(data[0] & 0x0f);
    let key = data[1] & 0x7f;
    match data[0] & 0xf0 {
        0x90 if data[2] != 0 => MidiVoiceEffect::NoteOn { channel, key },
        0x80 | 0x90 => MidiVoiceEffect::NoteOff { channel, key },
        0xb0 if data[1] == 64 && data[2] >= 64 => MidiVoiceEffect::SustainOn { channel },
        0xb0 if data[1] == 64 => MidiVoiceEffect::SustainOff { channel },
        // All Sound Off, All Notes Off and the mode messages that imply it.
        0xb0 if data[1] == 120 || (123..=127).contains(&data[1]) => {
            MidiVoiceEffect::AllNotesOff { channel }
        }
        _ => MidiVoiceEffect::Other,
    }
}

/// Child-side reader that turns the published input ring into one block's events.
///
/// Children process only the latest published input block; when they fall
/// behind, the blocks in between are never processed. Their events must still
/// reach the plug-in, or a skipped note-off leaves a voice sounding forever.
/// This collector therefore:
///
/// - replays the events of skipped blocks that are still intact (generation
///   validated, at most [`INPUT_CATCH_UP_WINDOW`] behind) at offset 0, in
///   order, followed by the latest block's own events at their offsets;
/// - coalesces skipped parameter changes to the last value per parameter;
/// - tracks the notes and sustain it has delivered, and when a skipped block
///   is unrecoverable releases all of them explicitly (VST3 receives MIDI CCs
///   only through its controller mapping, so CC 120/123 alone is not enough);
/// - never drops a release: one that does not fit the fixed block capacity is
///   owed and delivered first in the next block, and a note-on for an owed key
///   is dropped instead.
///
/// All storage is fixed-size; `collect` neither allocates nor blocks.
struct InputEventCollector {
    midi: [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
    midi_len: usize,
    params: [InputParamEvent; 2 * MAX_BLOCK_PARAM_EVENTS],
    param_len: usize,
    current_notes: [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
    current_params: [InputParamEvent; MAX_BLOCK_PARAM_EVENTS],
    skipped_notes: [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
    skipped_params: [InputParamEvent; MAX_BLOCK_PARAM_EVENTS],
    held: [u128; 16],
    sustained: u16,
    owed_note_offs: [u128; 16],
    owed_sustain_offs: u16,
    instrument_reset: bool,
    dropped: u64,
}

#[cfg(any(feature = "vst3-child", test))]
#[derive(Default)]
struct Vst3EventCursor {
    delivered: u64,
    recover_retired: bool,
    control_generation: u64,
}

#[cfg(any(feature = "vst3-child", test))]
impl Vst3EventCursor {
    fn epoch_reset_requested(&mut self, control_generation: u64) {
        self.recover_retired = true;
        self.control_generation = control_generation;
    }

    fn audio_retired(&mut self, sequence: u64) {
        if !self.recover_retired {
            self.delivered = sequence;
        }
    }

    fn invalidate_after_control_change(&mut self, control_generation: u64, retired: u64) -> bool {
        if self.recover_retired && self.control_generation != control_generation {
            self.recover_retired = false;
            self.delivered = retired;
            true
        } else {
            false
        }
    }

    fn collect(
        &mut self,
        collector: &mut InputEventCollector,
        transport: &SandboxTransport,
        sequence: u64,
    ) -> InputCollectStats {
        let result = collector.collect_with_retired(
            transport,
            self.delivered,
            sequence,
            self.recover_retired,
        );
        self.delivered = sequence;
        self.recover_retired = false;
        result
    }
}

impl InputEventCollector {
    const CAPACITY: usize = MAX_BLOCK_PARAM_EVENTS;

    fn new() -> Self {
        let empty_midi = SandboxMidiEvent {
            sample_offset: 0,
            data: [0; 3],
        };
        Self {
            midi: [empty_midi; MAX_BLOCK_PARAM_EVENTS],
            midi_len: 0,
            params: [InputParamEvent::default(); 2 * MAX_BLOCK_PARAM_EVENTS],
            param_len: 0,
            current_notes: [empty_midi; MAX_BLOCK_PARAM_EVENTS],
            current_params: [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS],
            skipped_notes: [empty_midi; MAX_BLOCK_PARAM_EVENTS],
            skipped_params: [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS],
            held: [0; 16],
            sustained: 0,
            owed_note_offs: [0; 16],
            owed_sustain_offs: 0,
            instrument_reset: false,
            dropped: 0,
        }
    }

    /// MIDI events to deliver for the block just collected, in delivery order.
    fn midi_events(&self) -> &[SandboxMidiEvent] {
        &self.midi[..self.midi_len]
    }

    /// Parameter changes to apply for the block just collected, in order.
    fn parameter_events(&self) -> &[InputParamEvent] {
        &self.params[..self.param_len]
    }

    /// Collects the events for processing `latest` after `last` was processed.
    fn collect(
        &mut self,
        transport: &SandboxTransport,
        last: u64,
        latest: u64,
    ) -> InputCollectStats {
        self.collect_with_retired(transport, last, latest, cfg!(test))
    }

    fn collect_with_retired(
        &mut self,
        transport: &SandboxTransport,
        last: u64,
        latest: u64,
        recover_retired: bool,
    ) -> InputCollectStats {
        self.midi_len = 0;
        self.param_len = 0;
        self.dropped = 0;
        let mut stats = InputCollectStats::default();

        let current = transport.read_input_events_allow_retired(
            latest,
            &mut self.current_notes,
            &mut self.current_params,
            recover_retired,
            true,
        );
        let (current_note_count, current_param_count, current_release_all) =
            current.unwrap_or((0, 0, false));
        if std::mem::take(&mut self.instrument_reset) {
            self.owe_all_releases();
            // The parent prefixes the chase with releases. Only those at frame
            // zero before any new input can replace a reset release.
            for event in &self.current_notes[..current_note_count] {
                if event.sample_offset != 0 {
                    break;
                }
                match midi_voice_effect(event.data) {
                    MidiVoiceEffect::NoteOff { channel, key } => {
                        self.owed_note_offs[channel] &= !(1_u128 << key);
                    }
                    MidiVoiceEffect::SustainOff { channel } => {
                        self.owed_sustain_offs &= !(1 << channel);
                    }
                    _ => break,
                }
            }
        }
        self.flush_owed(0);

        let first = last.saturating_add(1);
        let recover_from = first.max(latest.saturating_sub(INPUT_CATCH_UP_WINDOW).max(1));
        if recover_from > first {
            stats.lost_blocks += recover_from - first;
            self.release_all(0);
        }
        // Skipped parameter changes collapse to the last value per parameter.
        // They occupy the front of `params` and are applied at offset 0.
        for sequence in recover_from..latest {
            let Some((note_count, param_count, release_all)) = transport
                .read_input_events_allow_retired(
                    sequence,
                    &mut self.skipped_notes,
                    &mut self.skipped_params,
                    recover_retired,
                    false,
                )
            else {
                stats.lost_blocks += 1;
                self.release_all(0);
                continue;
            };
            if release_all {
                self.release_all(0);
            }
            stats.recovered_blocks += 1;
            for index in 0..note_count {
                let mut event = self.skipped_notes[index];
                event.sample_offset = 0;
                // Leave room for the latest block's own events; releases may
                // still use it because they are never dropped.
                self.deliver(event, current_note_count);
            }
            // A state load can run after epoch reset but before this recovery.
            // Never replay retired parameter writes over that newer state.
            let discard_retired_params = recover_retired
                && sequence <= transport.retired_input_sequence().load(Ordering::Acquire);
            for index in 0..if discard_retired_params {
                0
            } else {
                param_count
            } {
                let event = self.skipped_params[index];
                if let Some(existing) = self.params[..self.param_len]
                    .iter_mut()
                    .find(|existing| existing.parameter_id == event.parameter_id)
                {
                    existing.value = event.value;
                } else if self.param_len < MAX_BLOCK_PARAM_EVENTS {
                    self.params[self.param_len] = InputParamEvent {
                        sample_offset: 0,
                        ..event
                    };
                    self.param_len += 1;
                } else {
                    self.dropped += 1;
                }
            }
        }

        if current.is_none() {
            // The latest block was overwritten while it was being copied.
            stats.lost_blocks += 1;
            self.release_all(0);
        }
        for index in 0..current_note_count {
            self.deliver(self.current_notes[index], 0);
        }
        for index in 0..current_param_count {
            self.params[self.param_len] = self.current_params[index];
            self.param_len += 1;
        }
        if current_release_all {
            self.release_all(0);
        }
        stats.dropped_events = self.dropped;
        stats
    }

    fn has_room(&self, reserved: usize) -> bool {
        self.midi_len + reserved < Self::CAPACITY
    }

    fn push_raw(&mut self, sample_offset: u32, data: [u8; 3]) {
        self.midi[self.midi_len] = SandboxMidiEvent {
            sample_offset,
            data,
        };
        self.midi_len += 1;
    }

    fn deliver(&mut self, event: SandboxMidiEvent, reserved: usize) {
        match midi_voice_effect(event.data) {
            MidiVoiceEffect::NoteOn { channel, key } => {
                let bit = 1_u128 << key;
                if self.owed_note_offs[channel] & bit != 0 || !self.has_room(reserved) {
                    self.dropped += 1;
                    return;
                }
                self.push_raw(event.sample_offset, event.data);
                self.held[channel] |= bit;
            }
            MidiVoiceEffect::NoteOff { channel, key } => {
                let bit = 1_u128 << key;
                if self.has_room(0) {
                    self.push_raw(event.sample_offset, event.data);
                    self.held[channel] &= !bit;
                    self.owed_note_offs[channel] &= !bit;
                } else if self.held[channel] & bit != 0 {
                    self.owed_note_offs[channel] |= bit;
                }
            }
            MidiVoiceEffect::SustainOn { channel } => {
                if self.owed_sustain_offs & (1 << channel) != 0 || !self.has_room(reserved) {
                    self.dropped += 1;
                    return;
                }
                self.push_raw(event.sample_offset, event.data);
                self.sustained |= 1 << channel;
            }
            MidiVoiceEffect::SustainOff { channel } => {
                if self.has_room(0) {
                    self.push_raw(event.sample_offset, event.data);
                    self.sustained &= !(1 << channel);
                    self.owed_sustain_offs &= !(1 << channel);
                } else if self.sustained & (1 << channel) != 0 {
                    self.owed_sustain_offs |= 1 << channel;
                }
            }
            MidiVoiceEffect::AllNotesOff { channel } => {
                if self.has_room(0) {
                    self.push_raw(event.sample_offset, event.data);
                } else {
                    self.dropped += 1;
                }
                // Plug-ins that ignore the CC (VST3 without a mapping) still
                // get explicit note-offs for every voice on the channel.
                self.owed_note_offs[channel] |= self.held[channel];
                self.flush_owed(event.sample_offset);
            }
            MidiVoiceEffect::Other => {
                if self.has_room(reserved) {
                    self.push_raw(event.sample_offset, event.data);
                } else {
                    self.dropped += 1;
                }
            }
        }
    }

    /// Owes a release for every delivered note and sustain, then emits what fits.
    fn release_all(&mut self, sample_offset: u32) {
        self.owe_all_releases();
        self.flush_owed(sample_offset);
    }

    fn owe_all_releases(&mut self) {
        for channel in 0..16 {
            self.owed_note_offs[channel] |= self.held[channel];
        }
        self.owed_sustain_offs |= self.sustained;
    }

    /// Emits owed releases while the block has room; the rest stay owed.
    fn flush_owed(&mut self, sample_offset: u32) {
        for channel in 0..16_usize {
            if self.owed_sustain_offs & (1 << channel) != 0 && self.has_room(0) {
                self.push_raw(sample_offset, [0xb0 | channel as u8, 64, 0]);
                self.sustained &= !(1 << channel);
                self.owed_sustain_offs &= !(1 << channel);
            }
            while self.owed_note_offs[channel] != 0 && self.has_room(0) {
                let key = self.owed_note_offs[channel].trailing_zeros() as u8;
                let bit = 1_u128 << key;
                self.push_raw(sample_offset, [0x80 | channel as u8, key, 0]);
                self.held[channel] &= !bit;
                self.owed_note_offs[channel] &= !bit;
            }
        }
    }
}

/// Runs the deterministic audio child loop.
pub fn run_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    run_audio_child_with_test_gate(path, None)
}

/// Runs the deterministic audio child with an optional test-only execution gate.
#[doc(hidden)]
pub fn run_quiescence_test_audio_child(
    path: impl AsRef<Path>,
    gate_path: impl AsRef<Path>,
) -> Result<(), SandboxError> {
    run_audio_child_with_test_gate(path, Some(gate_path.as_ref()))
}

fn run_audio_child_with_test_gate(
    path: impl AsRef<Path>,
    gate_path: Option<&Path>,
) -> Result<(), SandboxError> {
    run_audio_child_with_mode(path, gate_path, false)
}

/// Runs the bounded context and sample-accurate gain probe child.
///
/// This test tenant applies transport context to every subspan and consumes
/// validated V2 parameter events at their exact sample offsets. It is a
/// deterministic IPC probe, not native plug-in qualification.
#[doc(hidden)]
pub fn run_context_gain_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    run_audio_child_with_mode(path, None, true)
}

/// File inside a latency fixture bundle that holds the decimal latency to report.
#[cfg(feature = "vst3-latency-fixture")]
#[doc(hidden)]
pub const VST3_LATENCY_FIXTURE_MANIFEST: &str = "float-vst3-latency-fixture.txt";

fn protocol_fixture_ready(latency: u32, max_block_frames: usize) -> ReadyMessage {
    // Mirrors the SDK child's READY shape: raw latency, Audio IPC v2
    // acknowledgement and the default (fixed-size) subspan qualification.
    ReadyMessage {
        latency,
        parameters: [0, 1, 2, 7]
            .into_iter()
            .map(|id| SandboxParameterInfo {
                id,
                name: format!("owned protocol parameter {id}"),
                step_count: 0,
                default_value: 1.0,
                default_plain: 1.0,
                unit: "normalized".into(),
                min_plain: 0.0,
                max_plain: 1.0,
                value_domain: SandboxParameterDomain::Normalized,
                native_flags: if id == 2 {
                    None
                } else {
                    Some(if id == 1 { 2 } else { 1 })
                },
                automatable: id != 1 && id != 2,
                read_only: id == 1 || id == 2,
                can_ramp: false,
            })
            .collect(),
        bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
        bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
        accepts_midi: false,
        is_instrument: false,
        offline_rendering_enabled: None,
        ipc_v2: Some(protocol_v2::IpcHandshake::current(max_block_frames as u32)),
        subspan_qualification: SubspanQualification::default(),
    }
}

/// Runs the deterministic tenant that resets like a native plug-in.
///
/// A seek or stop changes the timeline epoch. This child then drops that block
/// without an output, clears its delay and acknowledges the reset, as the VST3
/// and AU workers do. `builtin-test:dev.floatdaw.sandbox-gain` never resets.
#[doc(hidden)]
pub fn run_reset_test_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let ready = protocol_fixture_ready(0, MAX_SANDBOX_BLOCK_FRAMES);
    run_audio_child_with_delay(path, None, false, Some(ready), |_| FixedDelay::new(0))
}

/// Upper bound on the physical delay a latency fixture allocates (about 21 s at 48 kHz).
#[cfg(feature = "vst3-latency-fixture")]
const VST3_LATENCY_FIXTURE_MAX_SAMPLES: u32 = 1 << 20;

/// Runs a test-only stand-in for the VST3 tenant protocol.
///
/// Compiled only with the non-default `vst3-latency-fixture` feature. The
/// parent spawns it exactly like an SDK-backed VST3 child (`--tenant
/// vst3:bundle --vst3-bundle <dir>`), so the production READY admission sees
/// the raw latency read from `<dir>/float-vst3-latency-fixture.txt`. The child
/// physically delays both stereo channels by that same number of samples with
/// a delay line allocated before its processing loop. It is a deterministic
/// protocol fixture, not native plug-in or SDK qualification, and only the
/// `vst3_latency_fixture_child` example calls it.
#[cfg(feature = "vst3-latency-fixture")]
#[doc(hidden)]
pub fn run_vst3_latency_fixture_child(
    path: impl AsRef<Path>,
    bundle: impl AsRef<Path>,
    max_block_frames: usize,
) -> Result<(), SandboxError> {
    let manifest = std::fs::read_to_string(bundle.as_ref().join(VST3_LATENCY_FIXTURE_MANIFEST))?;
    let latency = manifest
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|latency| *latency <= VST3_LATENCY_FIXTURE_MAX_SAMPLES)
        .ok_or_else(|| SandboxError::SharedMemory("invalid latency fixture manifest".to_owned()))?;
    let ready = protocol_fixture_ready(latency, max_block_frames);
    run_audio_child_with_delay(path, None, false, Some(ready), |_| ExactDelay::new(latency))
}

/// Stereo delay of an arbitrary prepared length; never resizes while processing.
#[cfg(feature = "vst3-latency-fixture")]
struct ExactDelay {
    cursor: usize,
    left: Vec<f32>,
    right: Vec<f32>,
}

#[cfg(feature = "vst3-latency-fixture")]
impl ExactDelay {
    fn new(latency: u32) -> Self {
        Self {
            cursor: 0,
            left: vec![0.0; latency as usize],
            right: vec![0.0; latency as usize],
        }
    }
}

#[cfg(feature = "vst3-latency-fixture")]
impl ChildDelayLine for ExactDelay {
    fn reset(&mut self, _: &SandboxTransport) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.cursor = 0;
    }

    fn process(&mut self, channel: usize, input: f32) -> f32 {
        if self.left.is_empty() {
            return input;
        }
        let index = self.cursor % self.left.len();
        if channel == 0 {
            std::mem::replace(&mut self.left[index], input)
        } else {
            let output = std::mem::replace(&mut self.right[index], input);
            self.cursor = self.cursor.wrapping_add(1);
            output
        }
    }
}

/// Per-sample interleaved stereo delay used by the deterministic child loop.
trait ChildDelayLine {
    fn reset(&mut self, transport: &SandboxTransport);
    fn process(&mut self, channel: usize, input: f32) -> f32;
}

impl ChildDelayLine for FixedDelay {
    fn reset(&mut self, transport: &SandboxTransport) {
        *self = FixedDelay::new(
            transport
                .child_delay_samples()
                .load(Ordering::Acquire)
                .min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
        );
    }

    fn process(&mut self, channel: usize, input: f32) -> f32 {
        FixedDelay::process(self, channel, input)
    }
}

// Shared by the child command handler and the allocation audit.
fn reset_child_delay<D: ChildDelayLine>(delay: &mut D, transport: &SandboxTransport) {
    delay.reset(transport);
}

/// Runs an audit around the same reset operation used by the fixture child.
#[cfg(feature = "vst3-latency-fixture")]
#[doc(hidden)]
pub fn audit_fixture_delay_reset(audit: impl FnOnce(&mut dyn FnMut())) {
    let transport = SandboxTransport::create(0).unwrap();
    let new_delay = |_: &SandboxTransport| ExactDelay::new(4113);
    let mut delay = new_delay(&transport);
    delay.process(0, 1.0);
    delay.process(1, -0.5);
    let mut reset = || reset_child_delay(&mut delay, &transport);
    audit(&mut reset);
    assert_eq!(delay.cursor, 0);
    assert_eq!(delay.process(0, 0.0), 0.0);
    assert_eq!(delay.process(1, 0.0), 0.0);
}

fn run_audio_child_with_mode(
    path: impl AsRef<Path>,
    gate_path: Option<&Path>,
    context_gain_probe: bool,
) -> Result<(), SandboxError> {
    run_audio_child_with_delay(path, gate_path, context_gain_probe, None, |transport| {
        FixedDelay::new(
            transport
                .child_delay_samples()
                .load(Ordering::Acquire)
                .min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
        )
    })
}

/// `ready_override` replaces the deterministic READY message; `new_delay`
/// builds the delay line at start-up; reset reuses its storage.
fn run_audio_child_with_delay<D: ChildDelayLine>(
    path: impl AsRef<Path>,
    gate_path: Option<&Path>,
    context_gain_probe: bool,
    ready_override: Option<ReadyMessage>,
    new_delay: impl Fn(&SandboxTransport) -> D,
) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    #[cfg(all(feature = "vst3-latency-fixture", feature = "vst3-child"))]
    let fixture_latency = ready_override.as_ref().map(|ready| ready.latency);
    let native_fixture = ready_override.is_some();
    let gate_file = gate_path
        .map(|path| OpenOptions::new().read(true).write(true).open(path))
        .transpose()?;
    let gate_map = gate_file.as_ref().map(map_file_mut).transpose()?;
    let ready = ready_override.unwrap_or_else(|| ReadyMessage {
        latency: transport.child_delay_samples().load(Ordering::Acquire),
        parameters: Vec::new(),
        bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
        bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
        accepts_midi: false,
        is_instrument: false,
        offline_rendering_enabled: None,
        ipc_v2: None,
        subspan_qualification: SubspanQualification {
            prepared_frames: DEFAULT_SANDBOX_BLOCK_FRAMES as u32,
            ..SubspanQualification::DETERMINISTIC_VARIABLE
        },
    });
    println!("ready {}", serde_json::to_string(&ready).unwrap());
    std::io::stdout().flush()?;
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut last_sequence = 0_u64;
    let mut last_heartbeat = Instant::now();
    let mut idle = ChildWait::new();
    let mut parent = ParentWatch::new();
    let mut delay = new_delay(&transport);
    let mut probe_gain = f64::from_bits(transport.gain_bits().load(Ordering::Acquire)) as f32;
    let mut probe_frame_gains = [probe_gain; MAX_SANDBOX_BLOCK_FRAMES];
    // Pending continuity checkpoint values, in wire protocol order.
    type PendingContinuity = (u64, u64, u64, u64, u64, u64, u64, u64);
    let mut pending_continuity: Option<PendingContinuity> = None;
    let mut last_continuity_generation = 0_u64;
    let _scheduling = AudioWorkerScheduling::enter_pro_audio(&transport);
    'audio: while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            break;
        }
        while let Ok(cmd) = cmd_rx.try_recv() {
            let mut parts = cmd.trim().splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let arg = parts.next().unwrap_or("");
            let response = if action.starts_with('{') {
                let parsed: Result<serde_json::Value, _> = serde_json::from_str(cmd.trim());
                match parsed {
                    Ok(request)
                        if request.get("version").and_then(|v| v.as_u64()) == Some(1)
                            && request.get("action").and_then(|v| v.as_str())
                                == Some("continuity_rebase") =>
                    {
                        let get = |name: &str| request.get(name).and_then(|v| v.as_u64());
                        let generation = get("generation").unwrap_or(0);
                        let sequence = get("sequence").unwrap_or(0);
                        let session = get("session").unwrap_or(0);
                        let stream = get("stream").unwrap_or(0);
                        let transport_epoch = get("transport").unwrap_or(0);
                        let plan = get("plan").unwrap_or(0);
                        let state = get("state").unwrap_or(0);
                        let old_end = get("render_end").unwrap_or(0);
                        let next_sequence = get("next_sequence").unwrap_or(0);
                        let minimum_render_start = get("minimum_render_start").unwrap_or(0);
                        let checkpoint = transport.producer_initialized.load(Ordering::Acquire)
                            && transport.producer_last_sequence.load(Ordering::Acquire) == sequence
                            && transport.producer_last_render_end.load(Ordering::Acquire)
                                == old_end
                            && transport.producer_stream_epoch.load(Ordering::Acquire) == stream
                            && transport.producer_transport_epoch.load(Ordering::Acquire)
                                == transport_epoch
                            && transport.producer_state_epoch.load(Ordering::Acquire) == state;
                        if generation > last_continuity_generation
                            && sequence > 0
                            && sequence.checked_add(1) == Some(next_sequence)
                            && old_end == minimum_render_start
                            && session == transport.session_id
                            && checkpoint
                        {
                            last_continuity_generation = generation;
                            pending_continuity = Some((
                                generation,
                                next_sequence,
                                minimum_render_start,
                                session,
                                stream,
                                transport_epoch,
                                plan,
                                state,
                            ));
                            serde_json::json!({"version":1,"generation":generation,"sequence":sequence,"next_sequence":next_sequence,"minimum_render_start":minimum_render_start,"session":session,"stream":stream,"transport":transport_epoch,"plan":plan,"state":state,"status":"armed"}).to_string()
                        } else {
                            serde_json::json!({"version":1,"generation":generation,"sequence":sequence,"next_sequence":next_sequence,"minimum_render_start":minimum_render_start,"session":session,"stream":stream,"transport":transport_epoch,"plan":plan,"state":state,"status":"rejected"}).to_string()
                        }
                    }
                    _ => serde_json::json!({"version":1,"status":"unsupported"}).to_string(),
                }
            } else {
                match action {
                    "quit" => {
                        transport
                            .health()
                            .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                        "ok".to_owned()
                    }
                    #[cfg(all(feature = "vst3-latency-fixture", feature = "vst3-child"))]
                    "fixture_renotify_latency" if fixture_latency.is_some() => {
                        publish_vst3_latency(&transport, fixture_latency.unwrap());
                        "ok".to_owned()
                    }
                    "reset" => {
                        transport
                            .producer_rebase_authorized
                            .store(true, Ordering::Release);
                        transport
                            .producer_initialized
                            .store(false, Ordering::Release);
                        reset_child_delay(&mut delay, &transport);
                        "ok".to_owned()
                    }
                    "param" | "params" => NO_QUERY.into(),
                    "save" => {
                        let mut state = Vec::with_capacity(12);
                        state.extend_from_slice(b"FDGS");
                        state.extend_from_slice(
                            &transport.gain_bits().load(Ordering::Acquire).to_le_bytes(),
                        );
                        match std::fs::write(arg, state) {
                            Ok(()) => "ok".to_owned(),
                            Err(error) => format!("error {error}"),
                        }
                    }
                    "load" => match std::fs::read(arg) {
                        Ok(state) if state.len() == 12 && &state[..4] == b"FDGS" => {
                            let mut gain = [0_u8; 8];
                            gain.copy_from_slice(&state[4..]);
                            transport
                                .gain_bits()
                                .store(u64::from_le_bytes(gain), Ordering::Release);
                            "ok".to_owned()
                        }
                        Ok(_) => "error invalid_state".to_owned(),
                        Err(error) => format!("error {error}"),
                    },
                    _ => "error unsupported_command".to_owned(),
                }
            };
            println!("{response}");
            std::io::stdout().flush()?;
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.next_pending_input_sequence(last_sequence);
        if sequence == last_sequence {
            idle.idle(&transport, last_sequence);
            continue;
        }
        let retired = transport.retired_input_sequence().load(Ordering::Acquire);
        if sequence <= retired {
            last_sequence = sequence;
            continue;
        }
        #[cfg(all(feature = "wake-latency-probe", unix))]
        transport.atomic_u64(DOORBELL_BASE + 32).store(
            probe_monotonic_ns().saturating_sub(
                transport
                    .atomic_u64(DOORBELL_BASE + 24)
                    .load(Ordering::Relaxed),
            ),
            Ordering::Release,
        );
        idle.woke();
        if !transport.begin_output_block(sequence) {
            idle.pause(&transport);
            continue;
        }
        if let Some(gate) = gate_map.as_ref()
            && mmap_owner_load(gate) == protocol_v2::SlotOwner::Empty as u32
        {
            mmap_owner_store(gate, protocol_v2::SlotOwner::Ready);
            while mmap_owner_load(gate) != protocol_v2::SlotOwner::Writing as u32 {
                if !child_process_health_allows_work(transport.health().load(Ordering::Acquire))
                    || parent.parent_is_gone()
                {
                    break 'audio;
                }
                std::thread::yield_now();
            }
        }
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let gain = if context_gain_probe || native_fixture {
            let mut notes = [SandboxMidiEvent {
                sample_offset: 0,
                data: [0; 3],
            }; MAX_BLOCK_PARAM_EVENTS];
            let mut params = [InputParamEvent {
                parameter_id: 0,
                sample_offset: 0,
                value: 1.0,
            }; MAX_BLOCK_PARAM_EVENTS];
            if let Some((_, count, _)) =
                transport.read_input_events(sequence, &mut notes, &mut params)
            {
                let mut event_index = 0;
                for (frame, frame_gain) in probe_frame_gains.iter_mut().take(frames).enumerate() {
                    while event_index < count && params[event_index].sample_offset as usize == frame
                    {
                        if params[event_index].parameter_id == 0 {
                            probe_gain = params[event_index].value as f32;
                        }
                        #[cfg(all(feature = "vst3-latency-fixture", feature = "vst3-child"))]
                        if native_fixture && params[event_index].parameter_id == 7 {
                            // Controlled reported-latency fault; never a claim of dynamic PDC.
                            admit_vst3_ready_latency(
                                &transport,
                                if params[event_index].value > 0.5 {
                                    64
                                } else {
                                    fixture_latency.unwrap_or(0)
                                },
                            );
                        }
                        event_index += 1;
                    }
                    // Encode the per-frame parameter as f32 bits in an RT-local
                    // stack buffer below; no shared final value is reread.
                    *frame_gain = probe_gain;
                }
            } else {
                transport.abort_output_block(sequence);
                continue;
            }
            1.0
        } else {
            f64::from_bits(transport.gain_bits().load(Ordering::Acquire)) as f32
        };
        let input_block = sequence as usize % SANDBOX_RING_BLOCKS;
        let output_block = sequence as usize % SANDBOX_RING_BLOCKS;
        // Match native epoch admission for the protocol fixture. Its delay has
        // no vendor thread-affinity requirement, so resetting it here is safe.
        if native_fixture {
            let epoch = transport
                .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + input_block * 8)
                .load(Ordering::Acquire);
            if transport.observe_timeline_epoch(epoch) {
                transport.abort_output_block_for_epoch_reset(sequence);
                if !transport.begin_epoch_barrier() {
                    return Err(SandboxError::SharedMemory(
                        "fixture epoch barrier busy".into(),
                    ));
                }
                transport.retire_ready_inputs();
                reset_child_delay(&mut delay, &transport);
                transport.complete_epoch_reset(epoch);
                transport.end_epoch_barrier();
                last_sequence = sequence;
                continue;
            }
        }
        let input_header_offset = v2_header_offset(input_block);
        let Ok(input_header) = protocol_v2::Header::decode(
            &transport.mmap[input_header_offset..input_header_offset + V2_HEADER_BYTES],
        ) else {
            transport.abort_output_block(sequence);
            continue;
        };
        if let Some((generation, target, minimum, session, stream, transport_epoch, plan, state)) =
            pending_continuity
        {
            if sequence != target
                || input_header.session_id != session
                || input_header.stream_epoch != stream
                || input_header.transport_epoch != transport_epoch
                || input_header.plan_revision != plan
                || input_header.state_epoch != state
                || input_header.input_render_start < minimum
                || generation == 0
            {
                transport.abort_output_block(sequence);
                continue;
            }
            transport
                .producer_last_sequence
                .store(sequence - 1, Ordering::Release);
            transport
                .producer_last_render_end
                .store(input_header.input_render_start, Ordering::Release);
            transport
                .producer_stream_epoch
                .store(stream, Ordering::Release);
            transport
                .producer_transport_epoch
                .store(transport_epoch, Ordering::Release);
            transport
                .producer_state_epoch
                .store(state, Ordering::Release);
            transport.producer_gap.store(false, Ordering::Release);
            pending_continuity = None;
        }
        let Some(subspans) = transport.read_v2_subspans(
            input_block,
            input_header.subspan_count,
            input_header.frames,
        ) else {
            transport.abort_output_block(sequence);
            continue;
        };
        let subspans = &subspans[..input_header.subspan_count as usize];
        let main_record = v2_bus_record_offset(input_block, false, 0);
        let main = protocol_v2::BusRecord::decode(&transport.mmap[main_record..main_record + 32])
            .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
        if main.bus_id != 0
            || main.channels != 2
            || main.capacity_frames < frames as u32
            || main.format != 1
            || main.audio_offset != v2_bus_audio_offset(input_block, false, 0) as u64
        {
            return Err(SandboxError::SharedMemory(
                "invalid profile-one main input bus".to_owned(),
            ));
        }
        let input_base = main.audio_offset as usize;
        for span in subspans {
            let start = span.frame_offset as usize;
            let end = start + span.frames as usize;
            let context_gain = if context_gain_probe {
                deterministic_subspan_gain(*span)
            } else if subspans.len() == 1 {
                1.0
            } else {
                deterministic_subspan_gain(*span)
            };
            let span_gain = gain * context_gain;
            for (frame, probe_frame_gain) in
                probe_frame_gains.iter().enumerate().take(end).skip(start)
            {
                for (channel, plane) in [input_base, input_base + V2_BUS_AUDIO_BYTES / 2]
                    .into_iter()
                    .enumerate()
                {
                    let sample = frame * CHANNELS + channel;
                    let input = transport.read_v2_f32(plane + frame * 4);
                    let sample_gain = if context_gain_probe || native_fixture {
                        *probe_frame_gain * context_gain
                    } else {
                        span_gain
                    };
                    let processed = delay.process(channel, input * sample_gain);
                    transport
                        .output_sample(output_block, sample)
                        .store(processed.to_bits(), Ordering::Release);
                }
            }
        }
        // The tenant advertises a default Main output bus, so typed bus reads
        // must see the same block as the legacy stereo transport. Without this
        // mirror every bus-API caller received silence.
        transport.mirror_legacy_output_to_bus(sequence, frames.min(MAX_SANDBOX_BLOCK_FRAMES), 0);
        if let Some(gate) = gate_map.as_ref() {
            // SAFETY: same aligned private test-control word as the host setter.
            let corrupt =
                unsafe { (&*(gate.as_ptr().add(4).cast::<AtomicU32>())).swap(0, Ordering::AcqRel) };
            if corrupt != 0 {
                let block = sequence as usize % SANDBOX_RING_BLOCKS;
                if let Ok(mut header) = transport.read_output_header(block) {
                    header.stream_epoch = header.stream_epoch.saturating_add(1);
                    let encoded = header.encode();
                    let offset = output_header_offset(block);
                    // SAFETY: the gated child still owns the output Writing slot.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            encoded.as_ptr().add(4),
                            transport.mmap.as_ptr().add(offset + 4).cast_mut(),
                            protocol_v2::HEADER_BYTES - 4,
                        );
                    }
                }
            }
        }
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

/// Runs the deterministic multi-bus regression tenant in a child process.
pub fn run_multibus_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    let inputs = vec![
        SandboxBusDescriptor {
            index: 0,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Main,
            channels: 2,
            active: true,
            name: "Main".to_owned(),
        },
        SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        },
    ];
    let outputs = vec![
        SandboxBusDescriptor {
            index: 0,
            direction: SandboxBusDirection::Output,
            role: SandboxBusRole::Main,
            channels: 2,
            active: true,
            name: "Main".to_owned(),
        },
        SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Output,
            role: SandboxBusRole::Auxiliary,
            channels: 1,
            active: true,
            name: "Auxiliary".to_owned(),
        },
    ];
    transport.initialize_bus_descriptors(&inputs, &outputs);
    let ready = ReadyMessage {
        latency: transport.child_delay_samples().load(Ordering::Acquire),
        parameters: Vec::new(),
        bus_inputs: inputs,
        bus_outputs: outputs,
        accepts_midi: false,
        is_instrument: false,
        offline_rendering_enabled: None,
        ipc_v2: None,
        subspan_qualification: SubspanQualification::default(),
    };
    println!("ready {}", serde_json::to_string(&ready).unwrap());
    std::io::stdout().flush()?;
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut main_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut main_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut side_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut side_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut output_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut output_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut auxiliary = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut last_sequence = 0_u64;
    let mut last_heartbeat = Instant::now();
    let mut idle = ChildWait::new();
    let mut parent = ParentWatch::new();
    let _scheduling = AudioWorkerScheduling::enter_pro_audio(&transport);
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            break;
        }
        while let Ok(command) = cmd_rx.try_recv() {
            let mut parts = command.trim().splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let argument = parts.next().unwrap_or("");
            let response = match action {
                "quit" => {
                    transport
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    "ok".to_owned()
                }
                "save" => match std::fs::write(argument, b"FDMB") {
                    Ok(()) => "ok".to_owned(),
                    Err(error) => format!("error {error}"),
                },
                "load" => match std::fs::read(argument) {
                    Ok(state) if state == b"FDMB" => "ok".to_owned(),
                    Ok(_) => "error invalid_state".to_owned(),
                    Err(error) => format!("error {error}"),
                },
                _ => "error unsupported_command".to_owned(),
            };
            println!("{response}");
            std::io::stdout().flush()?;
            if action == "quit" {
                return Ok(());
            }
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.next_pending_input_sequence(last_sequence);
        if sequence == last_sequence {
            idle.idle(&transport, last_sequence);
            continue;
        }
        let retired = transport.retired_input_sequence().load(Ordering::Acquire);
        if sequence <= retired {
            last_sequence = sequence;
            continue;
        }
        #[cfg(all(feature = "wake-latency-probe", unix))]
        transport.atomic_u64(DOORBELL_BASE + 32).store(
            probe_monotonic_ns().saturating_sub(
                transport
                    .atomic_u64(DOORBELL_BASE + 24)
                    .load(Ordering::Relaxed),
            ),
            Ordering::Release,
        );
        idle.woke();
        if !transport.begin_output_block(sequence) {
            idle.pause(&transport);
            continue;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let frames = transport
            .input_frame_count(block)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        transport.read_bus_input(sequence, 0, 2, frames, &mut main_left, &mut main_right);
        transport.read_bus_input(sequence, 1, 2, frames, &mut side_left, &mut side_right);
        for frame in 0..frames {
            output_left[frame] = main_left[frame] + 2.0 * side_left[frame];
            output_right[frame] = main_right[frame] + 2.0 * side_right[frame];
            auxiliary[frame] = 3.0 * main_left[frame];
        }
        transport.write_bus_output(sequence, 0, 2, frames, &output_left, &output_right);
        transport.write_bus_output(sequence, 1, 1, frames, &auxiliary, &[]);
        transport.write_legacy_output_from_bus(sequence, frames, &output_left, &output_right);
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

/// Parameter id that makes the MIDI probe tenant stall for `value` milliseconds.
#[doc(hidden)]
pub const MIDI_PROBE_STALL_PARAMETER: u32 = 0x7fff_0001;

/// Runs the MIDI regression tenant in a child process.
///
/// It consumes input events exactly like the VST3/AU workers, through
/// [`InputEventCollector`], and models a synthesizer: every output sample is
/// the number of notes sounding after the block's events, counting a note
/// released while the sustain pedal is down as still sounding. A parameter
/// event for [`MIDI_PROBE_STALL_PARAMETER`] sleeps (at most 400 ms) so tests
/// can make the host publish several blocks while the child is behind.
#[doc(hidden)]
pub fn run_midi_probe_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    let inputs = default_bus_descriptors(SandboxBusDirection::Input, true);
    let outputs = default_bus_descriptors(SandboxBusDirection::Output, true);
    transport.initialize_bus_descriptors(&inputs, &outputs);
    let ready = ReadyMessage {
        latency: transport.child_delay_samples().load(Ordering::Acquire),
        parameters: Vec::new(),
        bus_inputs: inputs,
        bus_outputs: outputs,
        accepts_midi: true,
        is_instrument: true,
        offline_rendering_enabled: None,
        ipc_v2: None,
        subspan_qualification: SubspanQualification::default(),
    };
    println!("ready {}", serde_json::to_string(&ready).unwrap());
    std::io::stdout().flush()?;
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut events = Box::new(InputEventCollector::new());
    let mut voices = [0_u128; 16];
    let mut sustained_voices = [0_u128; 16];
    let mut pedal = 0_u16;
    let mut output = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut last_sequence = 0_u64;
    let mut last_heartbeat = Instant::now();
    let mut idle = ChildWait::new();
    let mut parent = ParentWatch::new();
    let _scheduling = AudioWorkerScheduling::enter_pro_audio(&transport);
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            break;
        }
        while let Ok(command) = cmd_rx.try_recv() {
            let response = if command.trim() == "quit" {
                transport
                    .health()
                    .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                "ok"
            } else if command.trim() == "reset" {
                "ok"
            } else {
                "error unsupported_command"
            };
            println!("{response}");
            std::io::stdout().flush()?;
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.next_pending_input_sequence(last_sequence);
        if sequence == last_sequence {
            idle.idle(&transport, last_sequence);
            continue;
        }
        let retired = transport.retired_input_sequence().load(Ordering::Acquire);
        if sequence <= retired {
            last_sequence = sequence;
            continue;
        }
        #[cfg(all(feature = "wake-latency-probe", unix))]
        transport.atomic_u64(DOORBELL_BASE + 32).store(
            probe_monotonic_ns().saturating_sub(
                transport
                    .atomic_u64(DOORBELL_BASE + 24)
                    .load(Ordering::Relaxed),
            ),
            Ordering::Release,
        );
        idle.woke();
        if !transport.begin_output_block(sequence) {
            idle.pause(&transport);
            continue;
        }
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let stats = events.collect(&transport, last_sequence, sequence);
        transport.record_input_event_stats(stats);
        for event in events.midi_events() {
            match midi_voice_effect(event.data) {
                MidiVoiceEffect::NoteOn { channel, key } => {
                    voices[channel] |= 1 << key;
                    sustained_voices[channel] &= !(1 << key);
                }
                MidiVoiceEffect::NoteOff { channel, key } => {
                    if pedal & (1 << channel) != 0 && voices[channel] & (1 << key) != 0 {
                        sustained_voices[channel] |= 1 << key;
                    }
                    voices[channel] &= !(1 << key);
                }
                MidiVoiceEffect::SustainOn { channel } => pedal |= 1 << channel,
                MidiVoiceEffect::SustainOff { channel } => {
                    pedal &= !(1 << channel);
                    sustained_voices[channel] = 0;
                }
                // Deliberately ignored: a VST3 plug-in without a CC mapping
                // never sees these, so the probe must not rely on them.
                MidiVoiceEffect::AllNotesOff { .. } | MidiVoiceEffect::Other => {}
            }
        }
        let sounding: u32 = voices
            .iter()
            .zip(&sustained_voices)
            .map(|(held, sustained)| (held | sustained).count_ones())
            .sum();
        output[..frames].fill(sounding as f32);
        transport.write_legacy_output_from_bus(sequence, frames, &output, &output);
        transport.mirror_legacy_output_to_bus(sequence, frames, 0);
        transport.publish_output_block(sequence);
        last_sequence = sequence;
        for event in events.parameter_events() {
            if event.parameter_id == MIDI_PROBE_STALL_PARAMETER && event.value.is_finite() {
                std::thread::sleep(Duration::from_millis(event.value.clamp(0.0, 400.0) as u64));
            }
        }
    }
    Ok(())
}

/// Spawns an audio child that is orphaned on purpose and returns its pid.
///
/// Test-only. The child is started through a shell that exits immediately, so it
/// is reparented while its shared-memory `health` still says "run". That is the
/// state a crashed or killed supervisor leaves behind, and the child has to
/// notice it and stop by itself.
#[doc(hidden)]
pub fn spawn_orphaned_child_for_test(
    executable: impl AsRef<Path>,
    tenant: &str,
) -> Result<(u32, PathBuf), SandboxError> {
    let transport = SandboxTransport::create(0)?;
    let path = transport.path().to_path_buf();
    // The transport must outlive this call: dropping it deletes the backing file,
    // and the child would then fail to open it and exit for the wrong reason,
    // which would make the caller's test pass without proving anything. The
    // child's "ready" line is written to `<path>.ready` so the caller can tell
    // the two apart. The caller removes both files once the child is gone.
    std::mem::forget(transport);
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(
            // The shell outlives the spawn so the child records it as its parent,
            // then exits: that is what a supervisor crash looks like from the
            // child's side. A shell that exited first would already have handed
            // the child to init before it ever looked.
            "{} --tenant {} --audio-shm {} >{}.ready 2>&1 & echo $!; sleep 0.5",
            executable.as_ref().display(),
            tenant,
            path.display(),
            path.display(),
        ))
        .output()?;
    let pid = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(|_| SandboxError::Unhealthy)?;
    Ok((pid, path))
}

/// Runs a test child that stays alive but never heartbeats or processes audio.
pub fn run_hung_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    println!("ready");
    std::io::stdout().flush()?;
    let mut parent = ParentWatch::new();
    while transport.health().load(Ordering::Acquire) == 1 {
        if parent.parent_is_gone() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Runs an SDK-backed VST3 audio child loop.
#[cfg(feature = "vst3-child")]
pub fn run_vst3_audio_child(
    path: impl AsRef<Path>,
    bundle: impl AsRef<Path>,
    class_id: Option<&str>,
) -> Result<(), SandboxError> {
    run_vst3_audio_child_with_options(path, bundle, class_id, SandboxPrepareOptions::default())
}

#[cfg(any(feature = "vst3-child", test))]
trait Vst3EventQueue {
    type Error: std::fmt::Display;

    fn add_parameter_change(&mut self, id: u32, offset: i32, value: f64)
    -> Result<(), Self::Error>;
    fn add_midi_event(
        &mut self,
        offset: i32,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> Result<bool, Self::Error>;
}

#[cfg(feature = "vst3-child")]
impl Vst3EventQueue for float_vst3::Vst3Processor {
    type Error = float_vst3::Vst3Error;

    fn add_parameter_change(
        &mut self,
        id: u32,
        offset: i32,
        value: f64,
    ) -> Result<(), Self::Error> {
        float_vst3::Vst3Processor::add_parameter_change(self, id, offset, value)
    }

    fn add_midi_event(
        &mut self,
        offset: i32,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> Result<bool, Self::Error> {
        float_vst3::Vst3Processor::add_midi_event(self, offset, status, data1, data2)
    }
}

#[cfg(any(feature = "vst3-child", test))]
fn enqueue_vst3_block_events<P: Vst3EventQueue>(
    processor: &mut P,
    restores: &mut [Option<(u32, f64)>],
    parameters: &[InputParamEvent],
    midi: &[SandboxMidiEvent],
    span: protocol_v2::SubspanRecord,
    transport: &SandboxTransport,
    sequence: u64,
) -> Result<(), SandboxError> {
    for slot in restores {
        let Some((id, value)) = slot.take() else {
            continue;
        };
        enqueue_result(
            processor.add_parameter_change(id, 0, value),
            transport,
            sequence,
        )?;
    }
    for event in parameters {
        let offset = event.sample_offset.max(0) as usize;
        if let Some(offset) = rebased_subspan_event_offset(offset, span)
            && event.value.is_finite()
            && (0.0..=1.0).contains(&event.value)
        {
            enqueue_result(
                processor.add_parameter_change(event.parameter_id, offset as i32, event.value),
                transport,
                sequence,
            )?;
        }
    }
    for event in midi {
        let offset = event.sample_offset as usize;
        if let Some(offset) = rebased_subspan_event_offset(offset, span) {
            enqueue_vst3_midi_result(
                processor.add_midi_event(
                    offset as i32,
                    event.data[0],
                    event.data[1],
                    event.data[2],
                ),
                transport,
                sequence,
            )?;
        }
    }
    Ok(())
}

#[cfg(feature = "vst3-child")]
fn run_vst3_processor_worker(
    transport: Pin<Box<SandboxTransport>>,
    mut processor: float_vst3::Vst3Processor,
    command_rx: std::sync::mpsc::Receiver<PluginWorkerCommand>,
    control_generation: Arc<AtomicU64>,
    realtime_instrument: bool,
) -> Result<(), SandboxError> {
    let _scheduling = AudioWorkerScheduling::enter_pro_audio(&transport);
    let mut last_sequence = 0_u64;
    let mut event_cursor = Vst3EventCursor::default();
    let mut awaiting_epoch_reset = None;
    let mut silence_before_chase = false;
    let bus_descriptor = processor.audio_bus_descriptor();
    let mut bus_input_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_input_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut last_heartbeat = Instant::now();
    let mut idle = ChildWait::new();
    let mut parent = ParentWatch::new();
    // Coalesce restores by parameter while stopped. The fixed array keeps a
    // preset/Undo burst bounded and preserves every distinct parameter.
    let mut pending_restores: [Option<(u32, f64)>; MAX_BLOCK_PARAM_EVENTS] =
        std::array::from_fn(|_| None);
    let mut events = Box::new(InputEventCollector::new());
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                PluginWorkerCommand::Save(path, response) => {
                    let _ = path;
                    let _ = response.send("error state_main_thread_only".to_owned());
                }
                PluginWorkerCommand::Load(path, response) => {
                    let _ = path;
                    let _ = response.send("error state_main_thread_only".to_owned());
                }
                PluginWorkerCommand::Parameter(_, response)
                | PluginWorkerCommand::Parameters(_, response) => {
                    let _ = response.send("error unsupported_parameter_query".to_owned());
                }
                PluginWorkerCommand::RestoreProcessor(parameter_id, value, response) => {
                    let mut queued = false;
                    for slot in &mut pending_restores {
                        if slot.as_ref().is_some_and(|(id, _)| *id == parameter_id) {
                            *slot = Some((parameter_id, value));
                            queued = true;
                            break;
                        }
                    }
                    if !queued {
                        for slot in &mut pending_restores {
                            if slot.is_none() {
                                *slot = Some((parameter_id, value));
                                queued = true;
                                break;
                            }
                        }
                    }
                    let _ = response.send(if queued {
                        "ok".to_owned()
                    } else {
                        "error restore_queue_full".to_owned()
                    });
                }
                PluginWorkerCommand::AudioUnitReset(response) => {
                    let _ = response.send("error VST3 reset must run on control thread".to_owned());
                }
                PluginWorkerCommand::SilenceAndAuthorizeRebase(response) => {
                    let result = authorize_capture_rebase_after_silence(&transport, || {
                        // VST3 CC120/123 may have no MIDI mapping. Send explicit
                        // note-offs for every voice actually delivered by this worker.
                        let held = events.held;
                        let sustained = events.sustained;
                        events.midi_len = 0;
                        events.release_all(0);
                        let result = (|| {
                            while events.midi_len != 0 {
                                processor.clear_parameter_changes();
                                processor.clear_note_events();
                                for event in events.midi_events() {
                                    if !processor
                                        .add_midi_event(
                                            0,
                                            event.data[0],
                                            event.data[1],
                                            event.data[2],
                                        )
                                        .map_err(|e| e.to_string())?
                                    {
                                        return Err("VST3 rejected a release event".to_owned());
                                    }
                                }
                                // A queued VST3 event has no effect until process.
                                // Discard the silent block's output; the worker owns
                                // the processor and the publication barrier is held.
                                for samples in
                                    bus_input_left.iter_mut().chain(bus_input_right.iter_mut())
                                {
                                    samples[..64].fill(0.0);
                                }
                                let inputs: [float_vst3::Vst3InputBus<'_>; MAX_AUDIO_BUSES] =
                                    std::array::from_fn(|index| {
                                        let bus = bus_descriptor.inputs.get(index);
                                        let channels = bus.map_or(2, |bus| bus.channels);
                                        float_vst3::Vst3InputBus {
                                            channels,
                                            left: bus
                                                .is_some_and(|bus| bus.active)
                                                .then_some(&bus_input_left[index][..64]),
                                            right: (channels == 2
                                                && bus.is_some_and(|bus| bus.active))
                                            .then_some(&bus_input_right[index][..64]),
                                        }
                                    });
                                let mut left = bus_output_left.iter_mut();
                                let mut right = bus_output_right.iter_mut();
                                let mut outputs: [float_vst3::Vst3OutputBus<'_>; MAX_AUDIO_BUSES] =
                                    std::array::from_fn(|index| {
                                        let channels = bus_descriptor
                                            .outputs
                                            .get(index)
                                            .map_or(2, |bus| bus.channels);
                                        let left = &mut left.next().expect("fixed bus slot")[..64];
                                        let right =
                                            &mut right.next().expect("fixed bus slot")[..64];
                                        float_vst3::Vst3OutputBus {
                                            channels,
                                            left,
                                            right: if channels == 2 {
                                                right
                                            } else {
                                                &mut right[..0]
                                            },
                                        }
                                    });
                                processor
                                    .process_buses(
                                        &inputs[..bus_descriptor.inputs.len().min(MAX_AUDIO_BUSES)],
                                        &mut outputs
                                            [..bus_descriptor.outputs.len().min(MAX_AUDIO_BUSES)],
                                    )
                                    .map_err(|e| e.to_string())?;
                                events.midi_len = 0;
                                events.flush_owed(0);
                            }
                            Ok(())
                        })();
                        if result.is_err() {
                            for (channel, notes) in held.into_iter().enumerate() {
                                events.held[channel] |= notes;
                            }
                            events.sustained |= sustained;
                            events.owe_all_releases();
                        }
                        result
                    });
                    if result.is_ok() {
                        last_sequence = transport.retired_input_sequence().load(Ordering::Acquire);
                        event_cursor.delivered = last_sequence;
                        event_cursor.recover_retired = false;
                    }
                    let _ = response.send(
                        result.map_or_else(|error| format!("error {error}"), |_| "ok".to_owned()),
                    );
                }
                PluginWorkerCommand::WindowClosedSync(response) => {
                    transport.push_editor_event(SandboxEditorEvent {
                        kind: SandboxEditorEventKind::WindowClosed,
                        parameter_id: 0,
                        value: 0.0,
                        gesture_id: 0,
                    });
                    let _ = response.send("ok".to_owned());
                }
                PluginWorkerCommand::Quit(response) => {
                    transport
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    let _ = response.send("ok".to_owned());
                    return Ok(());
                }
            }
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let flags = transport.restart_component_flags().load(Ordering::Acquire);
        if flags & RESTART_PAUSE_REQUEST != 0 {
            transport
                .restart_component_flags()
                .fetch_or(RESTART_PAUSED, Ordering::AcqRel);
            while child_process_health_allows_work(transport.health().load(Ordering::Acquire))
                && transport.restart_component_flags().load(Ordering::Acquire)
                    & RESTART_PAUSE_REQUEST
                    != 0
            {
                if parent.parent_is_gone() {
                    transport.health().store(HEALTH_CRASHED, Ordering::Release);
                    break;
                }
                std::thread::yield_now();
            }
            transport
                .restart_component_flags()
                .fetch_and(!RESTART_PAUSED, Ordering::AcqRel);
            continue;
        }
        // Main owns the epoch barrier and component restart. After requesting
        // a reset, leave pause acknowledgement available but do not consume
        // another input until main has completed the deferred reset.
        if transport.pending_epoch_reset().is_some() {
            idle.pause(&transport);
            continue;
        }
        if let Some(epoch) = awaiting_epoch_reset {
            if !transport.rebase_producer_after_epoch_ack(epoch) {
                idle.pause(&transport);
                continue;
            }
            awaiting_epoch_reset = None;
        }
        let sequence = transport.next_pending_input_sequence(last_sequence);
        if sequence == last_sequence {
            idle.idle(&transport, last_sequence);
            continue;
        }
        let retired = transport.retired_input_sequence().load(Ordering::Acquire);
        if event_cursor
            .invalidate_after_control_change(control_generation.load(Ordering::Acquire), retired)
        {
            events.owe_all_releases();
        }
        if sequence <= retired {
            last_sequence = sequence;
            event_cursor.audio_retired(sequence);
            continue;
        }
        #[cfg(all(feature = "wake-latency-probe", unix))]
        transport.atomic_u64(DOORBELL_BASE + 32).store(
            probe_monotonic_ns().saturating_sub(
                transport
                    .atomic_u64(DOORBELL_BASE + 24)
                    .load(Ordering::Relaxed),
            ),
            Ordering::Release,
        );
        idle.woke();
        if !transport.begin_output_block(sequence) {
            idle.pause(&transport);
            continue;
        }
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let input_block = sequence as usize % SANDBOX_RING_BLOCKS;
        let Some(subspan_storage) = transport.input_subspans(sequence, frames) else {
            transport.abort_output_block(sequence);
            continue;
        };
        let subspans = &subspan_storage[..transport
            .read_output_header(input_block)
            .map_or(0, |header| header.subspan_count as usize)];
        let Some(transport_info) = transport.try_read_transport_info(input_block) else {
            // A ring-slot rewrite must not invent a tempo/position for the vendor.
            // Leave this block unpublished; the parent uses its normal underrun path.
            transport.abort_output_block(sequence);
            continue;
        };
        if transport.request_vst3_reset_if_changed(sequence, transport_info.timeline_epoch) {
            awaiting_epoch_reset = Some(transport_info.timeline_epoch);
            silence_before_chase |=
                realtime_instrument && transport_info.flags & TRANSPORT_FLAG_PLAYING != 0;
            event_cursor.epoch_reset_requested(control_generation.load(Ordering::Acquire));
            last_sequence = sequence;
            continue;
        }
        // Events of blocks skipped while this worker was behind are replayed
        // first; see `InputEventCollector`.
        let stats = event_cursor.collect(&mut events, &transport, sequence);
        transport.record_input_event_stats(stats);
        for bus in &bus_descriptor.inputs {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.read_bus_input(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &mut bus_input_left[bus.index as usize],
                    &mut bus_input_right[bus.index as usize],
                );
            }
        }
        let mut input_left_iter = bus_input_left.iter();
        let mut input_right_iter = bus_input_right.iter();
        let native_inputs: [float_vst3::Vst3InputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.inputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                float_vst3::Vst3InputBus {
                    channels,
                    left: bus
                        .is_some_and(|bus| bus.active)
                        .then_some(&input_left_iter.next().expect("fixed bus slot")[..frames]),
                    right: (bus.is_some_and(|bus| bus.active) && channels == 2)
                        .then_some(&input_right_iter.next().expect("fixed bus slot")[..frames]),
                }
            });
        let mut output_left_iter = bus_output_left.iter_mut();
        let mut output_right_iter = bus_output_right.iter_mut();
        let mut native_outputs: [float_vst3::Vst3OutputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.outputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                let left = &mut output_left_iter.next().expect("fixed bus slot")[..frames];
                let right = &mut output_right_iter.next().expect("fixed bus slot")[..frames];
                float_vst3::Vst3OutputBus {
                    channels,
                    left,
                    right: if channels == 2 {
                        right
                    } else {
                        &mut right[..0]
                    },
                }
            });
        for (span_index, span) in native_parameter_subspans(
            subspans,
            events.parameter_events(),
            transport_info.sample_rate,
        )
        .enumerate()
        {
            let start = span.frame_offset as usize;
            let end = start + span.frames as usize;
            let beat = f64::from_bits(span.beat_f64_bits);
            let bar_length =
                f64::from(span.signature_numerator) * 4.0 / f64::from(span.signature_denominator);
            let context = float_vst3::Vst3TransportContext {
                sample_rate: transport_info.sample_rate,
                tempo: f64::from_bits(span.tempo_f64_bits),
                project_time_samples: span.content_start,
                project_time_music: beat,
                bar_position_music: beat - beat.rem_euclid(bar_length),
                cycle_start_music: transport_info.cycle_start_music,
                cycle_end_music: transport_info.cycle_end_music,
                time_sig_numerator: span.signature_numerator as i32,
                time_sig_denominator: span.signature_denominator as i32,
                flags: span.transport_flags,
            };
            if !processor.set_transport_context(&context) {
                transport.abort_output_block(sequence);
                return Err(SandboxError::SharedMemory(
                    "VST3 rejected a subspan transport context".to_owned(),
                ));
            }
            processor.clear_parameter_changes();
            processor.clear_note_events();
            if std::mem::take(&mut silence_before_chase) {
                // Reactivation alone need not silence a releasing voice. Keep
                // the regular note/pedal releases for unmapped controllers.
                for channel in 0..16 {
                    let result = processor.add_midi_event(0, 0xb0 | channel, 120, 0);
                    enqueue_vst3_midi_result(result, &transport, sequence)?;
                }
            }
            let restores = if span_index == 0 {
                &mut pending_restores[..]
            } else {
                &mut []
            };
            enqueue_vst3_block_events(
                &mut processor,
                restores,
                events.parameter_events(),
                events.midi_events(),
                span,
                &transport,
                sequence,
            )?;
            let span_inputs: [float_vst3::Vst3InputBus<'_>; MAX_AUDIO_BUSES] =
                std::array::from_fn(|index| {
                    let bus = &native_inputs[index];
                    float_vst3::Vst3InputBus {
                        channels: bus.channels,
                        left: bus
                            .left
                            .map(|samples| native_span_channel(samples, start, end)),
                        right: bus
                            .right
                            .map(|samples| native_span_channel(samples, start, end)),
                    }
                });
            let mut output_iter = native_outputs.iter_mut();
            let mut span_outputs: [float_vst3::Vst3OutputBus<'_>; MAX_AUDIO_BUSES] =
                std::array::from_fn(|_| {
                    let bus = output_iter.next().expect("fixed VST3 bus slot");
                    float_vst3::Vst3OutputBus {
                        channels: bus.channels,
                        left: native_span_channel_mut(bus.left, start, end),
                        right: native_span_channel_mut(bus.right, start, end),
                    }
                });
            if let Err(error) = processor.process_buses(
                &span_inputs[..bus_descriptor.inputs.len().min(MAX_AUDIO_BUSES)],
                &mut span_outputs[..bus_descriptor.outputs.len().min(MAX_AUDIO_BUSES)],
            ) {
                transport.abort_output_block(sequence);
                return Err(SandboxError::SharedMemory(error.to_string()));
            }
        }
        for (bus, output) in bus_descriptor.outputs.iter().zip(native_outputs.iter_mut()) {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.write_bus_output(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &output.left[..frames],
                    &output.right[..if bus.channels == 2 { frames } else { 0 }],
                );
                if bus.role == float_vst3::Vst3BusRole::Main {
                    transport.write_legacy_output_from_bus(
                        sequence,
                        frames,
                        &output.left[..frames],
                        &output.right[..if bus.channels == 2 { frames } else { 0 }],
                    );
                }
            }
        }
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

// Internal native rendering boundaries, not parent transport/loop qualification.
// Some valid VST3 processors (including SDK AGain) consume only the last point
// in a process call. Preserve sample time by never spanning a parameter edge.
#[cfg(feature = "vst3-child")]
fn native_parameter_subspans<'a>(
    spans: &'a [protocol_v2::SubspanRecord],
    parameters: &'a [InputParamEvent],
    sample_rate: f64,
) -> impl Iterator<Item = protocol_v2::SubspanRecord> + 'a {
    spans.iter().flat_map(move |original| {
        let mut cursor = original.frame_offset;
        let end = cursor + original.frames;
        std::iter::from_fn(move || {
            if cursor >= end {
                return None;
            }
            let next = parameters
                .iter()
                .enumerate()
                .filter(|(index, event)| {
                    parameters[..*index]
                        .iter()
                        .rev()
                        .find(|previous| previous.parameter_id == event.parameter_id)
                        .is_none_or(|previous| previous.value.to_bits() != event.value.to_bits())
                })
                .map(|(_, e)| e.sample_offset.max(0) as u32)
                .filter(|offset| *offset > cursor && *offset < end)
                .min()
                .unwrap_or(end);
            let delta = cursor - original.frame_offset;
            let span = protocol_v2::SubspanRecord {
                frame_offset: cursor,
                frames: next - cursor,
                content_start: original.content_start.saturating_add(i64::from(delta)),
                beat_f64_bits: (f64::from_bits(original.beat_f64_bits)
                    + f64::from(delta) * f64::from_bits(original.tempo_f64_bits)
                        / (sample_rate * 60.0))
                    .to_bits(),
                ..*original
            };
            cursor = next;
            Some(span)
        })
    })
}

#[cfg(feature = "vst3-child")]
fn pause_vst3_worker(transport: &SandboxTransport) -> Result<(), SandboxError> {
    transport
        .restart_component_flags()
        .fetch_or(RESTART_PAUSE_REQUEST, Ordering::AcqRel);
    // The worker can sit inside the plug-in's process call for seconds while a
    // sample player loads an instrument; only a stall past the hang deadline
    // is a failure.
    let deadline = Instant::now() + SANDBOX_HANG_DEADLINE;
    while transport.restart_component_flags().load(Ordering::Acquire) & RESTART_PAUSED == 0 {
        native_editor::NativeEditor::pump_events();
        if !child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
            return Err(SandboxError::Unhealthy);
        }
        if Instant::now() >= deadline {
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            return Err(SandboxError::SharedMemory(
                "VST3 worker did not quiesce for control".to_owned(),
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

#[cfg(feature = "vst3-child")]
fn resume_vst3_worker(transport: &SandboxTransport) {
    transport
        .restart_component_flags()
        .fetch_and(!RESTART_PAUSE_REQUEST, Ordering::AcqRel);
    transport.end_epoch_barrier();
}

#[cfg(feature = "vst3-child")]
fn finish_vst3_control_operation_while_paused(
    transport: &SandboxTransport,
    operation: impl FnOnce() -> Result<(), SandboxError>,
) -> Result<(), SandboxError> {
    if transport.restart_component_flags().load(Ordering::Acquire) & RESTART_PAUSED == 0 {
        return Err(SandboxError::Unhealthy);
    }
    match operation() {
        Ok(()) => {
            resume_vst3_worker(transport);
            Ok(())
        }
        Err(error) => {
            // A failed lifecycle operation may leave the component inactive
            // or partially restarted. Do not let the worker resume it.
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            Err(error)
        }
    }
}

#[cfg(feature = "vst3-child")]
fn restart_vst3_component_on_main(
    editor_host: &float_vst3::Vst3EditorHost,
    transport: &SandboxTransport,
    control_generation: &AtomicU64,
) -> Result<(), SandboxError> {
    if !transport.begin_epoch_barrier() {
        return Err(SandboxError::SharedMemory(
            "audio publications did not quiesce for the epoch barrier".to_owned(),
        ));
    }
    pause_vst3_worker(transport)?;
    transport.retire_ready_inputs();
    finish_vst3_control_operation_while_paused(transport, || {
        editor_host
            .restart_component()
            .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
        publish_vst3_latency(transport, editor_host.latency_samples());
        control_generation.fetch_add(1, Ordering::Release);
        Ok(())
    })
}

#[cfg(feature = "vst3-child")]
fn restart_vst3_component_for_epoch_on_main(
    transport: &SandboxTransport,
    epoch: u64,
    restart: impl FnOnce() -> Result<(), SandboxError>,
) -> Result<(), SandboxError> {
    if !transport.begin_epoch_barrier() {
        return Err(SandboxError::SharedMemory(
            "audio publications did not quiesce for the epoch barrier".to_owned(),
        ));
    }
    pause_vst3_worker(transport)?;
    transport.retire_ready_inputs();
    match restart() {
        Ok(()) => {
            transport.complete_epoch_reset(epoch);
            resume_vst3_worker(transport);
            Ok(())
        }
        Err(error) => {
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            Err(error)
        }
    }
}

#[cfg(all(test, feature = "vst3-child"))]
mod vst3_control_reset_tests {
    use super::*;

    fn spawn_pausing_worker(
        path: PathBuf,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let observer = SandboxTransport::open_observer(path).expect("open transport observer");
            let flags = observer.restart_component_flags();
            loop {
                let current = flags.load(Ordering::Acquire);
                if current & RESTART_PAUSE_REQUEST != 0 {
                    flags.fetch_or(RESTART_PAUSED, Ordering::AcqRel);
                    while flags.load(Ordering::Acquire) & RESTART_PAUSE_REQUEST != 0 {
                        if stop.load(Ordering::Acquire)
                            || observer.health().load(Ordering::Acquire) == HEALTH_CRASHED
                        {
                            return;
                        }
                        std::thread::yield_now();
                    }
                    flags.fetch_and(!RESTART_PAUSED, Ordering::AcqRel);
                }
                if stop.load(Ordering::Acquire) {
                    return;
                }
                std::thread::yield_now();
            }
        })
    }

    fn pause_test_worker(transport: &SandboxTransport) {
        transport
            .restart_component_flags()
            .fetch_or(RESTART_PAUSE_REQUEST, Ordering::AcqRel);
        let deadline = Instant::now() + Duration::from_secs(2);
        while transport.restart_component_flags().load(Ordering::Acquire) & RESTART_PAUSED == 0 {
            assert!(
                Instant::now() < deadline,
                "worker did not acknowledge pause"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn control_reset_runs_after_worker_pause_on_calling_thread() {
        let transport = SandboxTransport::create(0).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = spawn_pausing_worker(transport.path().to_owned(), stop.clone());
        let control_thread = std::thread::current().id();
        let control_flags = transport.restart_component_flags();
        pause_test_worker(&transport);

        finish_vst3_control_operation_while_paused(&transport, || {
            assert_eq!(std::thread::current().id(), control_thread);
            assert_ne!(control_flags.load(Ordering::Acquire) & RESTART_PAUSED, 0);
            Ok(())
        })
        .unwrap();

        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        assert_eq!(
            control_flags.load(Ordering::Acquire) & (RESTART_PAUSE_REQUEST | RESTART_PAUSED),
            0
        );
    }

    #[test]
    fn failed_control_reset_crashes_child_without_resuming_worker() {
        let transport = SandboxTransport::create(0).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = spawn_pausing_worker(transport.path().to_owned(), stop.clone());
        let flags = transport.restart_component_flags();
        pause_test_worker(&transport);

        let result = finish_vst3_control_operation_while_paused(&transport, || {
            Err(SandboxError::SharedMemory("restart failed".to_owned()))
        });
        assert!(result.is_err());
        assert_eq!(transport.health().load(Ordering::Acquire), HEALTH_CRASHED);
        assert_ne!(flags.load(Ordering::Acquire) & RESTART_PAUSE_REQUEST, 0);
        stop.store(true, Ordering::Release);
        worker.join().unwrap();
    }
}

/// Publishes a VST3 child's startup READY latency to PDC without clamping.
///
/// The SDK plug-in itself applies its latency, so the 4096-sample bound of
/// the deterministic tenants' delay lines does not apply. The graph compares
/// the exact value with its PDC and history capacities and rejects the whole
/// compile with `PdcCapacityExceeded` when it cannot be represented.
/// Restart-time latency changes still use `publish_vst3_latency`.
fn admit_vst3_ready_latency(transport: &SandboxTransport, raw_latency: u32) {
    transport
        .child_delay_samples()
        .store(raw_latency, Ordering::Release);
    transport.latency_clamped().store(0, Ordering::Release);
    transport
        .raw_latency_samples()
        .store(raw_latency, Ordering::Release);
}

#[cfg(feature = "vst3-child")]
const VST3_RESTART_LATENCY_CHANGED: u32 = 1 << 3;

#[cfg(feature = "vst3-child")]
fn publish_vst3_latency(transport: &SandboxTransport, raw_latency: u32) {
    admit_vst3_ready_latency(transport, raw_latency);
}

#[cfg(feature = "vst3-child")]
fn service_vst3_parameter_changes_on_main(
    editor_host: &float_vst3::Vst3EditorHost,
) -> Result<(), SandboxError> {
    editor_host
        .drain_processor_parameter_changes()
        .map(|_| ())
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
}

#[cfg(feature = "vst3-child")]
fn service_vst3_restart_on_main(
    editor_host: &float_vst3::Vst3EditorHost,
    transport: &SandboxTransport,
) -> Result<(), SandboxError> {
    let flags = transport.restart_component_flags().load(Ordering::Acquire);
    if flags & VST3_RESTART_LATENCY_CHANGED == 0 || flags & RESTART_PAUSE_REQUEST != 0 {
        return Ok(());
    }
    let diagnostic_id = sandbox_diagnostics_enabled().then(next_sandbox_diagnostic_id);
    let started_at = diagnostic_id.map(|_| Instant::now());
    let started_epoch_ms = diagnostic_id.map(|_| diagnostic_epoch_millis());
    let pid = std::process::id();
    let old_latency = if diagnostic_id.is_some() {
        transport.raw_latency_samples().load(Ordering::Acquire)
    } else {
        0
    };
    if let Some(event_id) = diagnostic_id {
        eprintln!(
            "float_sandbox_diag event={} op=vst3_restart phase=start epoch_ms={} pid={} flags={} old_raw_latency={}",
            event_id,
            started_epoch_ms.unwrap_or_default(),
            pid,
            flags & VST3_RESTART_PLUGIN_MASK,
            old_latency,
        );
    }
    let pause_started = diagnostic_id.map(|_| Instant::now());
    if let Err(error) = pause_vst3_worker(transport) {
        if let (Some(event_id), Some(started_at), Some(pause_started)) =
            (diagnostic_id, started_at, pause_started)
        {
            eprintln!(
                "float_sandbox_diag event={} op=vst3_restart phase=end start_epoch_ms={} end_epoch_ms={} elapsed_ms={} pause_ms={} cycle_ms=0 pid={} flags={} old_raw_latency={} new_raw_latency={} result=pause_error",
                event_id,
                started_epoch_ms.unwrap_or_default(),
                diagnostic_epoch_millis(),
                started_at.elapsed().as_millis(),
                pause_started.elapsed().as_millis(),
                pid,
                flags & VST3_RESTART_PLUGIN_MASK,
                old_latency,
                transport.raw_latency_samples().load(Ordering::Acquire),
            );
        }
        return Err(error);
    }
    let pause_ms = pause_started.map_or(0, |started| started.elapsed().as_millis());
    // Consume only the request observed above. A callback raised during the
    // control-thread restart remains pending for the next main-loop turn.
    transport
        .restart_component_flags()
        .fetch_and(!VST3_RESTART_LATENCY_CHANGED, Ordering::AcqRel);
    let cycle_started = diagnostic_id.map(|_| Instant::now());
    let result = editor_host
        .restart_component()
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
        .map(|_| {
            publish_vst3_latency(transport, editor_host.latency_samples());
        });
    let cycle_ms = cycle_started.map_or(0, |started| started.elapsed().as_millis());
    resume_vst3_worker(transport);
    if let (Some(event_id), Some(started_at)) = (diagnostic_id, started_at) {
        eprintln!(
            "float_sandbox_diag event={} op=vst3_restart phase=end start_epoch_ms={} end_epoch_ms={} elapsed_ms={} pause_ms={} cycle_ms={} pid={} flags={} old_raw_latency={} new_raw_latency={} result={}",
            event_id,
            started_epoch_ms.unwrap_or_default(),
            diagnostic_epoch_millis(),
            started_at.elapsed().as_millis(),
            pause_ms,
            cycle_ms,
            pid,
            flags & VST3_RESTART_PLUGIN_MASK,
            old_latency,
            transport.raw_latency_samples().load(Ordering::Acquire),
            if result.is_ok() {
                "ok"
            } else {
                "restart_error"
            },
        );
    }
    result
}

#[cfg(feature = "vst3-child")]
fn detach_view_before_window_drop(
    attached: &mut bool,
    detach_view: impl FnOnce(),
    drop_window: impl FnOnce(),
) {
    if *attached {
        // Clear first so reentrant close handling cannot issue a second removed().
        *attached = false;
        detach_view();
    }
    drop_window();
}

#[cfg(any(
    all(feature = "vst3-child", any(target_os = "macos", windows)),
    all(test, feature = "vst3-child")
))]
fn finish_vst3_view_attach(
    attached: &mut bool,
    result: Result<(), float_vst3::Vst3Error>,
    detach_view: impl FnOnce(),
    clear_frame: impl FnOnce(),
) -> Result<(), float_vst3::Vst3Error> {
    match result {
        Ok(()) => {
            *attached = true;
            Ok(())
        }
        Err(error @ float_vst3::Vst3Error::UnsupportedEditorPlatform { .. }) => {
            // Platform preflight rejected the view before attached() ran. Drop
            // the IPlugFrame reference without sending an unmatched removed().
            clear_frame();
            Err(error)
        }
        Err(error) => {
            // Preserve the existing cleanup for a plug-in that was actually
            // asked to attach and then rejected the host view.
            *attached = true;
            detach_view_before_window_drop(attached, detach_view, || {});
            Err(error)
        }
    }
}

/// Tracks whether an IPlugView is attached to its child-owned native content view.
#[cfg(feature = "vst3-child")]
struct AttachedVst3View {
    view: float_vst3::Vst3View,
    attached: bool,
    #[cfg(windows)]
    native_window: *mut std::ffi::c_void,
}

#[cfg(feature = "vst3-child")]
impl AttachedVst3View {
    fn new(view: float_vst3::Vst3View) -> Self {
        Self {
            view,
            attached: false,
            #[cfg(windows)]
            native_window: std::ptr::null_mut(),
        }
    }

    #[cfg(windows)]
    fn create_windows_content(
        &self,
        width: i32,
        height: i32,
    ) -> Result<(*mut std::ffi::c_void, i32, i32), native_editor::NativeEditorError> {
        use native_editor::{EditorDpiMode, NativeEditor};
        // A hidden PMv2 parent identifies the actual initial monitor, rather
        // than assuming the system/primary monitor's DPI. No view is attached yet.
        let content = NativeEditor::create_content(width, height)?;
        let _probe_dpi = NativeEditor::dpi_scope_raw(content);
        let scale = NativeEditor::scale_factor_raw(content);
        let accepted = matches!(self.view.try_set_content_scale_factor(scale), Ok(true));
        let mode = EditorDpiMode::from_scale_acknowledgement(accepted);
        if mode == EditorDpiMode::PerMonitor {
            let (width, height) = self.view.size().unwrap_or((width, height));
            Ok((content, width, height))
        } else {
            NativeEditor::destroy_content(content);
            // A rejecting view may have partially applied the request. Restore
            // 1.0 before attaching in the 96-DPI context; never double-scale.
            let content = NativeEditor::create_content_with_dpi_mode(width, height, mode)?;
            let _dpi = NativeEditor::dpi_scope_raw(content);
            let _ = self.view.set_content_scale_factor(1.0);
            let (width, height) = self.view.size().unwrap_or((width, height));
            Ok((content, width, height))
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    fn attach_to_native_view(
        &mut self,
        native_view: *mut std::ffi::c_void,
        frame_context: *mut std::ffi::c_void,
    ) -> Result<(), float_vst3::Vst3Error> {
        #[cfg(windows)]
        let _dpi = native_editor::NativeEditor::dpi_scope_raw(frame_context);
        #[cfg(windows)]
        {
            self.native_window = frame_context;
        }
        // SAFETY: the window stays alive through `removed`; the frame is
        // deactivated there, and the callback rejects non-UI threads.
        unsafe {
            self.view
                .set_native_frame(frame_context, float_native_vst3_resize_window)?;
        }
        #[cfg(windows)]
        {
            let scale = native_editor::NativeEditor::scale_factor_raw(frame_context);
            let _ = self.view.set_content_scale_factor(scale);
        }
        let view = &self.view;
        finish_vst3_view_attach(
            &mut self.attached,
            view.attached_to_native_view(native_view),
            || {
                let _ = view.removed();
            },
            || {
                let _ = view.clear_native_frame();
            },
        )?;
        // Yamaha and other views finalize their scaled size only after attach.
        // Bitmap-hosted views receive 1.0 because Windows owns their stretching.
        #[cfg(windows)]
        {
            let scale = native_editor::NativeEditor::scale_factor_raw(frame_context);
            let _ = self.view.set_content_scale_factor(scale);
        }
        Ok(())
    }

    fn close_before_window_drop(&mut self, drop_window: impl FnOnce()) {
        #[cfg(windows)]
        let _dpi = (!self.native_window.is_null())
            .then(|| native_editor::NativeEditor::dpi_scope_raw(self.native_window));
        let view = &self.view;
        detach_view_before_window_drop(
            &mut self.attached,
            || {
                let _ = view.removed();
            },
            drop_window,
        );
        #[cfg(windows)]
        {
            self.native_window = std::ptr::null_mut();
        }
    }

    fn detach(&mut self) {
        self.close_before_window_drop(|| {});
    }
}

#[cfg(feature = "vst3-child")]
impl std::ops::Deref for AttachedVst3View {
    type Target = float_vst3::Vst3View;

    fn deref(&self) -> &Self::Target {
        &self.view
    }
}

#[cfg(feature = "vst3-child")]
impl Drop for AttachedVst3View {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(all(test, feature = "vst3-child"))]
mod vst3_native_view_lifecycle_tests {
    use super::*;

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn broken_vst3_response_pipe_still_stops_and_joins_the_worker() {
        const CHILD_SHM: &str = "FLOAT_VST3_BROKEN_RESPONSE_CHILD_SHM";
        const TEST: &str = "vst3_native_view_lifecycle_tests::broken_vst3_response_pipe_still_stops_and_joins_the_worker";
        let Some(bundle) =
            float_vst3::sdk_bundle_or_skip("AGain", float_vst3::discover_again_bundle())
        else {
            return;
        };
        if let Some(path) = std::env::var_os(CHILD_SHM) {
            assert!(matches!(
                run_vst3_audio_child_with_options(
                    PathBuf::from(path),
                    bundle,
                    None,
                    SandboxPrepareOptions::default()
                ),
                Err(SandboxError::Io(_))
            ));
            return;
        }

        let transport = SandboxTransport::create(0).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD_SHM, transport.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        contain_child(&child);
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(line)) = read_bounded_line(&mut reader) {
                if line.starts_with("ready ") {
                    // Closing the only reader makes the next response fail.
                    drop(reader);
                    let _ = ready_tx.send(());
                    break;
                }
            }
        });
        if ready_rx.recv_timeout(SANDBOX_STARTUP_TIMEOUT).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            reader.join().unwrap();
            panic!("isolated VST3 child did not become ready");
        }
        reader.join().unwrap();
        writeln!(stdin, "probe_broken_pipe").unwrap();
        stdin.flush().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("VST3 worker did not exit after response-pipe failure");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(status.success(), "isolated child failed: {status}");
        assert_eq!(
            transport.health().load(Ordering::Acquire),
            HEALTH_INTENTIONALLY_CLOSED,
            "response failure skipped the shared worker cleanup"
        );
    }

    #[test]
    fn shutdown_detaches_once_before_the_native_window_is_dropped() {
        let mut attached = true;
        let events = std::cell::RefCell::new(Vec::new());
        detach_view_before_window_drop(
            &mut attached,
            || events.borrow_mut().push("removed"),
            || events.borrow_mut().push("window_drop"),
        );
        detach_view_before_window_drop(
            &mut attached,
            || events.borrow_mut().push("duplicate_removed"),
            || events.borrow_mut().push("second_window_drop"),
        );

        assert_eq!(
            *events.borrow(),
            ["removed", "window_drop", "second_window_drop"]
        );
        assert!(!attached);
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn unsupported_view_releases_frame_without_unmatched_removed() {
        let mut attached = false;
        let events = std::cell::RefCell::new(Vec::new());
        let result = finish_vst3_view_attach(
            &mut attached,
            Err(float_vst3::Vst3Error::UnsupportedEditorPlatform {
                platform: "NSView".to_owned(),
            }),
            || events.borrow_mut().push("removed"),
            || events.borrow_mut().push("frame_release"),
        );
        assert!(matches!(
            result,
            Err(float_vst3::Vst3Error::UnsupportedEditorPlatform { .. })
        ));
        assert_eq!(*events.borrow(), ["frame_release"]);
        assert!(!attached);
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn successful_and_rejected_attach_keep_the_existing_removal_lifecycle() {
        let mut attached = false;
        let events = std::cell::RefCell::new(Vec::new());
        assert!(finish_vst3_view_attach(&mut attached, Ok(()), || {}, || {}).is_ok());
        assert!(attached);
        detach_view_before_window_drop(
            &mut attached,
            || events.borrow_mut().push("removed"),
            || events.borrow_mut().push("window_drop"),
        );
        assert_eq!(*events.borrow(), ["removed", "window_drop"]);

        let mut attached = false;
        let result = finish_vst3_view_attach(
            &mut attached,
            Err(float_vst3::Vst3Error::Runtime {
                reason: "attach rejected".to_owned(),
            }),
            || events.borrow_mut().push("attach_rejection_cleanup"),
            || events.borrow_mut().push("unexpected_frame_only_cleanup"),
        );
        assert!(result.is_err());
        assert!(!attached);
        assert_eq!(
            *events.borrow(),
            ["removed", "window_drop", "attach_rejection_cleanup"]
        );
    }
}

/// Runs an SDK-backed VST3 audio child with explicit project preparation settings.
#[cfg(feature = "vst3-child")]
pub fn run_vst3_audio_child_with_options(
    path: impl AsRef<Path>,
    bundle: impl AsRef<Path>,
    class_id: Option<&str>,
    options: SandboxPrepareOptions,
) -> Result<(), SandboxError> {
    #[cfg(any(target_os = "macos", windows))]
    native_editor::NativeEditor::prepare_appkit();
    let options = options.validated()?;
    let path = path.as_ref().to_path_buf();
    let transport = Box::pin(SandboxTransport::open(&path)?);
    let observer = SandboxTransport::open_observer(&path)?;
    // Sample players such as Kontakt 8 log to stdout while restoring state, and
    // Dexed 1.1.1 and OB-Xf print a banner while being created; the parent must
    // never read those lines as READY or as protocol responses.
    #[cfg(any(unix, windows))]
    let mut protocol_stdout = separate_plugin_stdout()?;
    #[cfg(not(any(unix, windows)))]
    let mut protocol_stdout = std::io::stdout();
    transport
        .restart_component_flags()
        .store(0, Ordering::Release);
    let restart_flags_ptr = transport.restart_component_flags() as *const AtomicU32 as *mut u32;
    let mut processor = float_vst3::Vst3Processor::load_class_with_process_mode(
        bundle.as_ref(),
        class_id,
        options.sample_rate,
        options.max_block_frames as i32,
        restart_flags_ptr,
        match options.vst3_process_mode {
            Vst3ProcessMode::Realtime => float_vst3::Vst3ProcessMode::Realtime,
            Vst3ProcessMode::Offline => float_vst3::Vst3ProcessMode::Offline,
        },
    )
    .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
    #[cfg(any(target_os = "macos", windows))]
    native_editor::NativeEditor::prepare_appkit();
    processor.set_editor_event_sink(
        transport.as_ref().get_ref() as *const SandboxTransport as *mut std::ffi::c_void,
        Some(native_editor_event_callback),
    );
    let editor_host = processor.editor_host();
    let mut params = Vec::new();
    for index in 0..processor.parameter_count() {
        if let Some(info) = processor.parameter_info(index) {
            let name = unsafe { std::ffi::CStr::from_ptr(info.name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            let unit = unsafe { std::ffi::CStr::from_ptr(info.units.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            params.push(SandboxParameterInfo {
                value_domain: SandboxParameterDomain::Normalized,
                native_flags: Some(info.flags as u32),
                automatable: info.flags & 1 != 0,
                read_only: info.flags & 2 != 0,
                can_ramp: false,
                id: info.id,
                name,
                step_count: info.step_count,
                default_value: info.default_value,
                default_plain: info.default_value,
                unit: if unit.is_empty() {
                    "normalized".to_owned()
                } else {
                    unit
                },
                min_plain: 0.0,
                max_plain: 1.0,
            });
        }
    }
    #[cfg(any(target_os = "macos", windows))]
    let (view_width, view_height) = (640, 480);
    let bus_inputs = vst3_ready_bus_descriptors(&processor, SandboxBusDirection::Input);
    let accepts_midi = processor.event_input_bus_count() > 0;
    let msg = ReadyMessage {
        latency: processor.latency_samples(),
        parameters: params,
        is_instrument: vst3_is_instrument(&bus_inputs, accepts_midi),
        bus_inputs,
        bus_outputs: vst3_ready_bus_descriptors(&processor, SandboxBusDirection::Output),
        accepts_midi,
        offline_rendering_enabled: (options.vst3_process_mode == Vst3ProcessMode::Offline)
            .then_some(true),
        ipc_v2: Some(protocol_v2::IpcHandshake::current(
            options.max_block_frames as u32,
        )),
        subspan_qualification: SubspanQualification::default(),
    };
    writeln!(
        protocol_stdout,
        "ready {}",
        serde_json::to_string(&msg).unwrap()
    )?;
    protocol_stdout.flush()?;
    let (worker_tx, worker_rx) = std::sync::mpsc::sync_channel(8);
    let control_generation = Arc::new(AtomicU64::new(0));
    let worker_control_generation = Arc::clone(&control_generation);
    let worker_path = observer.path().to_path_buf();
    let realtime_instrument = msg.bus_inputs.is_empty()
        && accepts_midi
        && options.vst3_process_mode == Vst3ProcessMode::Realtime;
    let worker = std::thread::spawn(move || {
        let result = run_vst3_processor_worker(
            transport,
            processor,
            worker_rx,
            worker_control_generation,
            realtime_instrument,
        );
        if let Err(error) = &result {
            eprintln!("float-plugin-host: processor worker stopped: {error}");
        }
        if result.is_err()
            && let Ok(observer) = SandboxTransport::open_observer(&worker_path)
        {
            finish_processor_worker(&result, observer.health());
        }
        result
    });
    let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel::<String>(64);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    // The one VST3 view/window pair is parked while the UI is closed. At child
    // shutdown, this declaration/drop order detaches the view before its parent.
    let mut active_editor: Option<native_editor::NativeEditor> = None;
    let mut active_view: Option<AttachedVst3View> = None;
    let mut editor_visible = false;
    let mut parent = ParentWatch::new();
    let mut protocol_error = None;
    while child_process_health_allows_work(observer.health().load(Ordering::Acquire)) {
        let loop_started = Instant::now();
        let mut stage_timings = Vst3EditorStageTimings::default();
        #[cfg(target_os = "macos")]
        {
            let started = Instant::now();
            native_editor::NativeEditor::maintain_accessory_policy();
            if sandbox_diagnostics_enabled() {
                stage_timings.accessory_policy = started.elapsed();
            }
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            let started = Instant::now();
            native_editor::NativeEditor::pump_main_run_loop();
            if sandbox_diagnostics_enabled() {
                stage_timings.main_run_loop = started.elapsed();
            }
        }
        if parent.parent_is_gone() {
            mark_crashed_unless_intentionally_closed(observer.health());
            break;
        }
        if worker.is_finished() {
            mark_crashed_unless_intentionally_closed(observer.health());
            break;
        }
        if let Some(epoch) = observer.pending_epoch_reset()
            && let Err(error) = restart_vst3_component_for_epoch_on_main(&observer, epoch, || {
                editor_host
                    .restart_component()
                    .map_err(|error| SandboxError::SharedMemory(error.to_string()))
                    .map(|_| publish_vst3_latency(&observer, editor_host.latency_samples()))
            })
        {
            eprintln!("float-plugin-host: VST3 epoch reset failed: {error}");
            mark_crashed_unless_intentionally_closed(observer.health());
            break;
        }
        // The controller is independent of the optional native view. Drain
        // before view creation and after close so host notifications remain
        // available to SDK control and latency tests.
        let restart_started = Instant::now();
        let restart_result = service_vst3_restart_on_main(&editor_host, &observer);
        if sandbox_diagnostics_enabled() {
            stage_timings.restart_service = restart_started.elapsed();
        }
        let parameter_service_started = Instant::now();
        let service_result =
            restart_result.and_then(|()| service_vst3_parameter_changes_on_main(&editor_host));
        if sandbox_diagnostics_enabled() {
            stage_timings.parameter_service = parameter_service_started.elapsed();
        }
        if let Err(error) = service_result {
            eprintln!("float-plugin-host: VST3 control service failed: {error}");
            mark_crashed_unless_intentionally_closed(observer.health());
            break;
        }
        #[cfg(any(target_os = "macos", windows))]
        if active_editor.is_some() && editor_visible {
            let editor_events_started = Instant::now();
            native_editor::NativeEditor::pump_events();
            publish_native_transport_toggles(&observer);
            if let Some(editor) = &active_editor {
                editor.layout_bar();
            }
            if active_editor
                .as_ref()
                .is_some_and(|editor| editor.status().is_none())
            {
                if let Some(editor) = active_editor.as_ref() {
                    let _ = editor.hide();
                }
                editor_visible = false;
                let _ = worker_request(&worker_tx, PluginWorkerCommand::WindowClosedSync);
            }
            if sandbox_diagnostics_enabled() {
                stage_timings.editor_events = editor_events_started.elapsed();
            }
        }
        let command_wait_started = Instant::now();
        if let Ok(command) = recv_vst3_command(&cmd_rx, Duration::from_millis(10)) {
            if sandbox_diagnostics_enabled() {
                stage_timings.loop_prefix = loop_started.elapsed();
                stage_timings.command_wait = command_wait_started.elapsed();
            }
            let command = command.trim();
            let mut parts = command.splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let arg = parts.next().unwrap_or("");
            let is_editor_operation =
                matches!(action, "editor_open" | "editor_open_bar" | "editor_close")
                    && sandbox_diagnostics_enabled();
            let diagnostic_id = is_editor_operation.then(next_sandbox_diagnostic_id);
            let operation_started = Instant::now();
            let response = match action {
                "quit" => {
                    observer
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    if let Some(view) = active_view.as_mut() {
                        view.close_before_window_drop(|| {
                            let _closed_window = active_editor.take();
                        });
                    } else {
                        active_editor = None;
                    }
                    drop(active_view.take());
                    editor_visible = false;
                    worker_request(&worker_tx, PluginWorkerCommand::Quit)
                }
                "silence_and_authorize_rebase" => worker_request_pumping(
                    &worker_tx,
                    PluginWorkerCommand::SilenceAndAuthorizeRebase,
                    SANDBOX_CONTROL_TIMEOUT,
                ),
                "reset" => {
                    restart_vst3_component_on_main(&editor_host, &observer, &control_generation)
                        .map_or_else(|error| format!("error {error}"), |_| "ok".to_owned())
                }
                "save" => match pause_vst3_worker(&observer) {
                    Ok(()) => {
                        let result = editor_host
                            .component_state()
                            .map_err(|error| error.to_string())
                            .and_then(|state| {
                                std::fs::write(arg, state).map_err(|error| error.to_string())
                            });
                        resume_vst3_worker(&observer);
                        result.map_or_else(|error| format!("error {error}"), |_| "ok".to_owned())
                    }
                    Err(_) => "error worker_quiesce_timeout".to_owned(),
                },
                "load" => match std::fs::read(arg) {
                    Ok(state) => match pause_vst3_worker(&observer) {
                        Ok(()) => {
                            let result = match editor_host.set_component_state(&state) {
                                Err(error) => Err(error.to_string()),
                                Ok(()) => {
                                    match editor_host.set_controller_component_state(&state) {
                                        Ok(()) => Ok("ok"),
                                        Err(_) => Ok("ok controller_state_rejected"),
                                    }
                                }
                            };
                            if result.is_ok() {
                                control_generation.fetch_add(1, Ordering::Release);
                            }
                            resume_vst3_worker(&observer);
                            result.map_or_else(|error| format!("error {error}"), str::to_owned)
                        }
                        Err(_) => "error worker_quiesce_timeout".to_owned(),
                    },
                    Err(error) => format!("error {error}"),
                },
                "params" => worker_request_pumping(
                    &worker_tx,
                    |tx| PluginWorkerCommand::Parameters(arg.into(), tx),
                    SANDBOX_STATE_TIMEOUT,
                ),
                "param" => arg.parse().map_or_else(
                    |_| "error invalid_parameter".to_owned(),
                    |id| worker_request(&worker_tx, |tx| PluginWorkerCommand::Parameter(id, tx)),
                ),
                "editor_restore" => {
                    let mut values = arg.split_whitespace();
                    match (
                        values.next().and_then(|v| v.parse::<u32>().ok()),
                        values.next().and_then(|v| v.parse::<f64>().ok()),
                    ) {
                        (Some(id), Some(value)) if value.is_finite() => {
                            match editor_host.restore_parameter_normalized(id, value) {
                                Ok(()) => worker_request(&worker_tx, |tx| {
                                    PluginWorkerCommand::RestoreProcessor(id, value, tx)
                                }),
                                Err(_) => "error restore_failed".to_owned(),
                            }
                        }
                        _ => "error invalid_parameter".to_owned(),
                    }
                }
                "view_create" => {
                    if active_view.is_none() {
                        active_view = editor_host.create_view().map(AttachedVst3View::new);
                    }
                    active_view
                        .as_ref()
                        .and_then(|view| view.size().ok())
                        .map(|(width, height)| format!("ok {width} {height}"))
                        .unwrap_or_else(|| "error not_supported".to_owned())
                }
                #[cfg(any(target_os = "macos", windows))]
                "editor_bar_poll" | "editor_bar_sync" => native_editor::NativeEditor::bar_command(
                    active_editor.as_ref().filter(|_| editor_visible),
                    action,
                    arg,
                ),
                "editor_open" | "editor_open_bar" => {
                    let settings = (action == "editor_open_bar")
                        .then(|| serde_json::from_str::<(String, EditorBar)>(arg).ok())
                        .flatten();
                    let arg = settings.as_ref().map_or(arg, |(title, _)| title.as_str());
                    #[cfg(any(target_os = "macos", windows))]
                    let bar = settings.as_ref().map(|(_, bar)| bar);
                    if action == "editor_open_bar" && settings.is_none() {
                        "error invalid_settings".to_owned()
                    } else if let Some(editor) = active_editor.as_ref() {
                        if editor_visible {
                            "error already_open".to_owned()
                        } else {
                            let started = Instant::now();
                            #[cfg(any(target_os = "macos", windows))]
                            let shown = bar.is_none_or(|bar| editor.sync_bar(bar, true).is_ok())
                                && editor.show().is_ok();
                            #[cfg(not(any(target_os = "macos", windows)))]
                            let shown = editor.show().is_ok();
                            if is_editor_operation {
                                stage_timings.show = started.elapsed();
                            }
                            if shown {
                                editor_visible = true;
                                #[cfg(windows)]
                                let size = editor.status();
                                #[cfg(not(windows))]
                                let size = active_view.as_ref().and_then(|view| view.size().ok());
                                size.map_or_else(
                                    || "error open_failed".to_owned(),
                                    |(width, height)| format!("ok {width} {height}"),
                                )
                            } else {
                                "error open_failed".to_owned()
                            }
                        }
                    } else {
                        #[cfg(any(target_os = "macos", windows))]
                        let view_setup_started = Instant::now();
                        if active_view.is_none() {
                            active_view = editor_host.create_view().map(AttachedVst3View::new);
                        }
                        if active_view.is_none() {
                            "error no_view".to_owned()
                        } else {
                            #[cfg(any(target_os = "macos", windows))]
                            {
                                let view = active_view.as_mut().expect("view was created above");
                                let (width, height) =
                                    view.size().unwrap_or((view_width, view_height));
                                #[cfg(windows)]
                                let (width, height, resizable) = if view.can_resize() {
                                    let (width, height) = view
                                        .constrain_size(width, height)
                                        .unwrap_or((width, height));
                                    (width, height, true)
                                } else {
                                    (width, height, false)
                                };
                                if is_editor_operation {
                                    stage_timings.view_setup = view_setup_started.elapsed();
                                }
                                let mut opened = None;
                                let window_setup_started = Instant::now();
                                #[cfg(target_os = "macos")]
                                let content_setup =
                                    native_editor::NativeEditor::create_content(width, height)
                                        .map(|content| (content, width, height));
                                #[cfg(windows)]
                                let content_setup = view.create_windows_content(width, height);
                                if let Ok((content, width, height)) = content_setup {
                                    #[cfg(target_os = "macos")]
                                    let editor =
                                        native_editor::NativeEditor::open_hidden_with_resize_callback(
                                            content,
                                            width,
                                            height,
                                            arg,
                                            view.as_raw(),
                                            Some(float_native_vst3_resize),
                                        );
                                    #[cfg(windows)]
                                    let editor =
                                        native_editor::NativeEditor::open_hidden_with_callbacks(
                                            content,
                                            width,
                                            height,
                                            arg,
                                            resizable,
                                            view.as_raw(),
                                            Some(float_native_vst3_resize),
                                            resizable.then_some(float_native_vst3_constrain),
                                            Some(float_native_vst3_scale),
                                        );
                                    if is_editor_operation {
                                        stage_timings.window_setup = window_setup_started.elapsed();
                                    }
                                    if let Ok(mut editor) = editor {
                                        let attach_started = Instant::now();
                                        let attached = editor
                                            .mount_bar(content, width, height, bar)
                                            .is_ok_and(|vendor| {
                                                view.attach_to_native_view(
                                                    vendor,
                                                    editor.raw_handle(),
                                                )
                                                .is_ok()
                                            });
                                        if is_editor_operation {
                                            stage_timings.frame_attach = attach_started.elapsed();
                                        }
                                        if attached {
                                            // Let any Metal-layer setup posted during `attached`
                                            // reach the main run loop before the window is shown.
                                            let pump_started = Instant::now();
                                            native_editor::NativeEditor::pump_main_run_loop();
                                            if is_editor_operation {
                                                stage_timings.attached_run_loop =
                                                    pump_started.elapsed();
                                            }
                                            let show_started = Instant::now();
                                            if editor.show().is_ok() {
                                                if is_editor_operation {
                                                    stage_timings.show = show_started.elapsed();
                                                }
                                                editor_visible = true;
                                                #[cfg(windows)]
                                                let (width, height) =
                                                    editor.status().unwrap_or((width, height));
                                                opened = Some((editor, width, height));
                                            } else {
                                                if is_editor_operation {
                                                    stage_timings.show = show_started.elapsed();
                                                }
                                                view.detach();
                                            }
                                        } else {
                                            view.detach();
                                        }
                                    }
                                }
                                match opened {
                                    Some((editor, width, height)) => {
                                        active_editor = Some(editor);
                                        format!("ok {width} {height}")
                                    }
                                    None => {
                                        active_view.take();
                                        "error open_failed".to_owned()
                                    }
                                }
                            }
                            #[cfg(not(any(target_os = "macos", windows)))]
                            {
                                let _ = arg;
                                active_view.take();
                                "error unavailable".to_owned()
                            }
                        }
                    }
                }
                "editor_focus" => active_editor
                    .as_ref()
                    .filter(|_| editor_visible)
                    .map(native_editor::NativeEditor::focus)
                    .map_or_else(
                        || "error no_editor".to_owned(),
                        |r| r.map_or_else(|_| "error focus_failed".to_owned(), |_| "ok".to_owned()),
                    ),
                "editor_resize" => {
                    let mut values = arg.split_whitespace();
                    let width = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let height = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    match (active_view.as_ref(), active_editor.as_ref()) {
                        (Some(_view), Some(editor))
                            if editor_visible && editor.resize(width, height).is_ok() =>
                        {
                            "ok".to_owned()
                        }
                        _ => "error resize_failed".to_owned(),
                    }
                }
                "editor_snapshot" | "editor_input" => {
                    native_computer::command(action, arg, active_editor.as_ref())
                }
                "editor_status" => active_editor
                    .as_ref()
                    .filter(|_| editor_visible)
                    .and_then(native_editor::NativeEditor::status)
                    .map_or_else(|| "closed".to_owned(), |(w, h)| format!("open {w} {h}")),
                "editor_policy" => native_editor::NativeEditor::activation_policy().map_or_else(
                    || "error unavailable".to_owned(),
                    |policy| format!("ok {policy}"),
                ),
                "editor_close" => {
                    if let Some(editor) = active_editor.as_ref() {
                        let hide_started = Instant::now();
                        let hidden = editor.hide().is_ok();
                        if is_editor_operation {
                            stage_timings.hide = hide_started.elapsed();
                        }
                        if !hidden {
                            "error editor_hide_failed".to_owned()
                        } else {
                            editor_visible = false;
                            let boundary_started = Instant::now();
                            let boundary =
                                worker_request(&worker_tx, PluginWorkerCommand::WindowClosedSync);
                            if is_editor_operation {
                                stage_timings.close_boundary = boundary_started.elapsed();
                            }
                            if boundary == "ok" {
                                "ok".to_owned()
                            } else {
                                "error editor_close_boundary".to_owned()
                            }
                        }
                    } else {
                        editor_visible = false;
                        let boundary_started = Instant::now();
                        let boundary =
                            worker_request(&worker_tx, PluginWorkerCommand::WindowClosedSync);
                        if is_editor_operation {
                            stage_timings.close_boundary = boundary_started.elapsed();
                        }
                        if boundary == "ok" {
                            "ok".to_owned()
                        } else {
                            "error editor_close_boundary".to_owned()
                        }
                    }
                }
                _ => "error unsupported_command".to_owned(),
            };
            // A broken response pipe must use the same main-thread teardown
            // as quit. Returning early would detach the JoinHandle and leave
            // the processing worker holding the final native owner.
            if let Err(error) =
                writeln!(protocol_stdout, "{response}").and_then(|()| protocol_stdout.flush())
            {
                protocol_error = Some(error);
                break;
            }
            if let Some(event_id) = diagnostic_id {
                let result = if response == "ok" || response.starts_with("ok ") {
                    "ok"
                } else {
                    "error"
                };
                eprintln!(
                    "float_sandbox_diag event={} op=vst3_editor phase=end action={} elapsed_ms={:.3} loop_prefix_ms={:.3} accessory_ms={:.3} run_loop_ms={:.3} restart_service_ms={:.3} parameter_service_ms={:.3} editor_events_ms={:.3} command_wait_ms={:.3} view_setup_ms={:.3} window_setup_ms={:.3} frame_attach_ms={:.3} attached_run_loop_ms={:.3} show_ms={:.3} hide_ms={:.3} close_boundary_ms={:.3} result={}",
                    event_id,
                    action,
                    diagnostic_ms(operation_started.elapsed()),
                    diagnostic_ms(stage_timings.loop_prefix),
                    diagnostic_ms(stage_timings.accessory_policy),
                    diagnostic_ms(stage_timings.main_run_loop),
                    diagnostic_ms(stage_timings.restart_service),
                    diagnostic_ms(stage_timings.parameter_service),
                    diagnostic_ms(stage_timings.editor_events),
                    diagnostic_ms(stage_timings.command_wait),
                    diagnostic_ms(stage_timings.view_setup),
                    diagnostic_ms(stage_timings.window_setup),
                    diagnostic_ms(stage_timings.frame_attach),
                    diagnostic_ms(stage_timings.attached_run_loop),
                    diagnostic_ms(stage_timings.show),
                    diagnostic_ms(stage_timings.hide),
                    diagnostic_ms(stage_timings.close_boundary),
                    result,
                );
            }
            if action == "quit" {
                break;
            }
        }
    }
    if let Some(view) = active_view.as_mut() {
        view.close_before_window_drop(|| {
            let _closed_window = active_editor.take();
        });
    } else {
        let _closed_window = active_editor.take();
    }
    // Release IPlugView while the controller handle is still retained by
    // editor_host, then join the worker that owns Vst3Processor.
    drop(active_view.take());
    if observer.health().load(Ordering::Acquire) == HEALTH_AVAILABLE {
        observer
            .health()
            .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
    }
    drop(worker_tx);
    // Keep the final native owner on the creating thread through worker join.
    // IConnectionPoint disconnect and controller terminate are UI-thread calls,
    // including for headless instances that never created an editor view.
    finish_native_worker(
        worker.join(),
        || drop(editor_host),
        protocol_error.map(Into::into),
    )
}

fn silence_and_authorize_capture_rebase(
    transport: &SandboxTransport,
    accepts_midi: bool,
    mut send_midi: impl FnMut(u8, u8, u8) -> Result<(), String>,
) -> Result<(), String> {
    authorize_capture_rebase_after_silence(transport, || {
        if accepts_midi {
            for channel in 0..16_u8 {
                for controller in [123, 120] {
                    send_midi(0xb0 | channel, controller, 0)?;
                }
            }
        }
        Ok(())
    })
}

fn authorize_capture_rebase_after_silence(
    transport: &SandboxTransport,
    silence: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !transport.begin_epoch_barrier() {
        return Err("audio publications did not quiesce for the epoch barrier".to_owned());
    }
    // Never reset a vendor processor: it may still be loading an instrument.
    let result = silence();
    if result.is_ok() {
        transport.retire_ready_inputs();
        transport
            .producer_rebase_authorized
            .store(true, Ordering::Release);
        transport
            .producer_initialized
            .store(false, Ordering::Release);
    }
    transport.end_epoch_barrier();
    result
}

/// Runs an AUv2 AudioComponent audio child loop.
#[cfg(feature = "au-child")]
pub fn run_au_audio_child(path: impl AsRef<Path>, component_id: &str) -> Result<(), SandboxError> {
    run_au_audio_child_with_options(path, component_id, SandboxPrepareOptions::default())
}

#[cfg(any(test, feature = "au-child", feature = "clap-child"))]
fn reset_audio_timeline_epoch(
    transport: &SandboxTransport,
    events: &mut InputEventCollector,
    sequence: u64,
    epoch: u64,
    reset: impl FnOnce() -> Result<(), String>,
) -> Result<(), SandboxError> {
    transport.abort_output_block_for_epoch_reset(sequence);
    if !transport.begin_epoch_barrier() {
        return Err(SandboxError::SharedMemory(
            "audio publications did not quiesce for the epoch barrier".to_owned(),
        ));
    }
    transport.retire_ready_inputs();
    if let Err(error) = reset() {
        transport.health().store(HEALTH_CRASHED, Ordering::Release);
        return Err(SandboxError::SharedMemory(error));
    }
    // AudioUnitReset clears DSP history, but instruments need not release MIDI
    // voices. The barrier retired the host's stop packet before MIDI delivery.
    // Carry releases for actually delivered notes/sustain into the next block;
    // the fixed-capacity collector retries any overflow without allocation.
    events.owe_all_releases();
    transport.complete_epoch_reset(epoch);
    transport.end_epoch_barrier();
    Ok(())
}

#[cfg(feature = "au-child")]
fn run_au_processor_worker(
    transport: Pin<Box<SandboxTransport>>,
    mut processor: float_au::AuProcessor,
    accepts_midi: bool,
    instrument: bool,
    command_rx: std::sync::mpsc::Receiver<PluginWorkerCommand>,
) -> Result<(), SandboxError> {
    let _scheduling = AudioWorkerScheduling::enter_pro_audio(&transport);
    let mut last_sequence = 0_u64;
    let mut events = Box::new(InputEventCollector::new());
    let bus_descriptor = processor.audio_bus_descriptor();
    let mut bus_input_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_input_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut last_heartbeat = Instant::now();
    let mut idle = ChildWait::new();
    let mut parent = ParentWatch::new();
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                PluginWorkerCommand::Save(path, response) => {
                    let result = processor
                        .state()
                        .map_err(|error| error.to_string())
                        .and_then(|state| {
                            std::fs::write(path, state).map_err(|error| error.to_string())
                        });
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::Load(path, response) => {
                    let result = std::fs::read(path)
                        .map_err(|error| error.to_string())
                        .and_then(|state| {
                            processor
                                .set_state(&state)
                                .map_err(|error| error.to_string())
                        });
                    // State can change the native latency. Publish before the
                    // load acknowledgement so a strict candidate cannot seal
                    // stale READY capabilities after a successful restore.
                    admit_vst3_ready_latency(&transport, processor.latency_samples());
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::Parameters(arg, response) => {
                    let reply = params_reply(&arg, |id| match processor.parameter(id) {
                        Ok(v) => Ok(Some(v)),
                        // kAudioUnitErr_InvalidParameter, unlike a transient AU failure.
                        Err(float_au::AuError::OsStatus { status: -10878, .. }) => Ok(None),
                        Err(_) => Err(()),
                    });
                    let _ = response.send(reply);
                }
                PluginWorkerCommand::Parameter(id, response) => {
                    let result = processor.parameter(id).map_err(|error| error.to_string());
                    let _ = response.send(match result {
                        Ok(value) => format!("ok {value}"),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::RestoreProcessor(id, value, response) => {
                    let result = processor
                        .set_parameter(id, value, 0)
                        .map_err(|error| error.to_string());
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::AudioUnitReset(response) => {
                    let result = if transport.begin_epoch_barrier() {
                        transport.retire_ready_inputs();
                        let result = processor.reset().map_err(|error| error.to_string());
                        transport.end_epoch_barrier();
                        result
                    } else {
                        Err("audio publications did not quiesce for the epoch barrier".to_owned())
                    };
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::SilenceAndAuthorizeRebase(response) => {
                    let result = silence_and_authorize_capture_rebase(
                        &transport,
                        accepts_midi,
                        |status, controller, value| {
                            processor
                                .send_midi_event(status, controller, value, 0)
                                .map_err(|error| error.to_string())
                        },
                    );
                    if result.is_ok() {
                        last_sequence = transport.retired_input_sequence().load(Ordering::Acquire);
                    }
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::WindowClosedSync(response) => {
                    transport.push_editor_event(SandboxEditorEvent {
                        kind: SandboxEditorEventKind::WindowClosed,
                        parameter_id: 0,
                        value: 0.0,
                        gesture_id: 0,
                    });
                    let _ = response.send("ok".to_owned());
                }
                PluginWorkerCommand::Quit(response) => {
                    transport
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    let _ = response.send("ok".to_owned());
                    return Ok(());
                }
            }
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.next_pending_input_sequence(last_sequence);
        if sequence == last_sequence {
            idle.idle(&transport, last_sequence);
            continue;
        }
        let retired = transport.retired_input_sequence().load(Ordering::Acquire);
        if sequence <= retired {
            last_sequence = sequence;
            continue;
        }
        #[cfg(all(feature = "wake-latency-probe", unix))]
        transport.atomic_u64(DOORBELL_BASE + 32).store(
            probe_monotonic_ns().saturating_sub(
                transport
                    .atomic_u64(DOORBELL_BASE + 24)
                    .load(Ordering::Relaxed),
            ),
            Ordering::Release,
        );
        idle.woke();
        if !transport.begin_output_block(sequence) {
            idle.pause(&transport);
            continue;
        }
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let input_block = sequence as usize % SANDBOX_RING_BLOCKS;
        let Some(subspan_storage) = transport.input_subspans(sequence, frames) else {
            transport.abort_output_block(sequence);
            continue;
        };
        let subspan_count = protocol_v2::Header::decode(
            &transport.mmap
                [v2_header_offset(input_block)..v2_header_offset(input_block) + V2_HEADER_BYTES],
        )
        .map_or(0, |header| header.subspan_count as usize);
        let subspans = &subspan_storage[..subspan_count];
        let Some(transport_info) = transport.try_read_transport_info(input_block) else {
            // A ring-slot rewrite must not invent a tempo/position for the vendor.
            // Leave this block unpublished; the parent uses its normal underrun path.
            transport.abort_output_block(sequence);
            continue;
        };
        let changed = transport.observe_timeline_epoch(transport_info.timeline_epoch);
        if changed && instrument && accepts_midi {
            // This worker owns the first new block. Retiring it would lose the
            // only chase. Release surviving voices before its MIDI, not after.
            if processor.reset().is_err() {
                transport.abort_output_block(sequence);
                transport.health().store(HEALTH_CRASHED, Ordering::Release);
                return Err(SandboxError::Unhealthy);
            }
            // AudioUnitReset alone need not silence the release tail.
            for channel in 0..16 {
                // Optional controller: still send explicit releases if unsupported.
                let _ = processor.send_midi_event(0xb0 | channel, 120, 0, 0);
            }
            events.instrument_reset = true;
            transport.complete_epoch_reset(transport_info.timeline_epoch);
            last_sequence = sequence - 1;
        } else if changed {
            reset_audio_timeline_epoch(
                &transport,
                &mut events,
                sequence,
                transport_info.timeline_epoch,
                || processor.reset().map_err(|error| error.to_string()),
            )?;
            last_sequence = sequence;
            continue;
        }
        // Events of blocks skipped while this worker was behind are replayed
        // first; see `InputEventCollector`.
        let stats = events.collect(&transport, last_sequence, sequence);
        transport.record_input_event_stats(stats);
        for bus in &bus_descriptor.inputs {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.read_bus_input(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &mut bus_input_left[bus.index as usize],
                    &mut bus_input_right[bus.index as usize],
                );
            }
        }
        let mut input_left_iter = bus_input_left.iter();
        let mut input_right_iter = bus_input_right.iter();
        let native_inputs: [float_au::AuInputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.inputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                float_au::AuInputBus {
                    channels,
                    left: bus
                        .is_some_and(|bus| bus.active)
                        .then_some(&input_left_iter.next().expect("fixed bus slot")[..frames]),
                    right: (bus.is_some_and(|bus| bus.active) && channels == 2)
                        .then_some(&input_right_iter.next().expect("fixed bus slot")[..frames]),
                }
            });
        let mut output_left_iter = bus_output_left.iter_mut();
        let mut output_right_iter = bus_output_right.iter_mut();
        let mut native_outputs: [float_au::AuOutputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.outputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                let left = &mut output_left_iter.next().expect("fixed bus slot")[..frames];
                let right = &mut output_right_iter.next().expect("fixed bus slot")[..frames];
                float_au::AuOutputBus {
                    channels,
                    left,
                    right: if channels == 2 {
                        right
                    } else {
                        &mut right[..0]
                    },
                }
            });
        for span in subspans {
            let start = span.frame_offset as usize;
            let end = start + span.frames as usize;
            let beat = f64::from_bits(span.beat_f64_bits);
            let bar_length =
                f64::from(span.signature_numerator) * 4.0 / f64::from(span.signature_denominator);
            processor.set_transport_context(&float_au::AuTransportContext {
                sample_rate: transport_info.sample_rate,
                tempo: f64::from_bits(span.tempo_f64_bits),
                current_sample: span.content_start as f64,
                current_beat: beat,
                bar_start_beat: beat - beat.rem_euclid(bar_length),
                cycle_start_beat: transport_info.cycle_start_music,
                cycle_end_beat: transport_info.cycle_end_music,
                timeline_epoch: transport_info.timeline_epoch,
                time_sig_numerator: span.signature_numerator as f32,
                time_sig_denominator: span.signature_denominator,
                playing: span.transport_flags & TRANSPORT_FLAG_PLAYING != 0,
                recording: span.transport_flags & TRANSPORT_FLAG_RECORDING != 0,
                cycling: span.transport_flags & TRANSPORT_FLAG_CYCLING != 0,
            });
            for event in events.parameter_events() {
                let offset = event.sample_offset.max(0) as usize;
                if let Some(local_offset) = rebased_subspan_event_offset(offset, *span) {
                    enqueue_result(
                        processor.set_parameter(
                            event.parameter_id,
                            event.value,
                            local_offset as u32,
                        ),
                        &transport,
                        sequence,
                    )?;
                }
            }
            for event in events.midi_events() {
                let offset = event.sample_offset as usize;
                if let Some(local_offset) = rebased_subspan_event_offset(offset, *span) {
                    enqueue_result(
                        processor.send_midi_event(
                            event.data[0],
                            event.data[1],
                            event.data[2],
                            local_offset as u32,
                        ),
                        &transport,
                        sequence,
                    )?;
                }
            }
            let span_inputs: [float_au::AuInputBus<'_>; MAX_AUDIO_BUSES] =
                std::array::from_fn(|index| {
                    let bus = &native_inputs[index];
                    float_au::AuInputBus {
                        channels: bus.channels,
                        left: bus
                            .left
                            .map(|samples| native_span_channel(samples, start, end)),
                        right: bus
                            .right
                            .map(|samples| native_span_channel(samples, start, end)),
                    }
                });
            let mut output_iter = native_outputs.iter_mut();
            let mut span_outputs: [float_au::AuOutputBus<'_>; MAX_AUDIO_BUSES] =
                std::array::from_fn(|_| {
                    let bus = output_iter.next().expect("fixed AU bus slot");
                    float_au::AuOutputBus {
                        channels: bus.channels,
                        left: native_span_channel_mut(bus.left, start, end),
                        right: native_span_channel_mut(bus.right, start, end),
                    }
                });
            if let Err(error) = processor.process_buses(
                &span_inputs[..bus_descriptor.inputs.len().min(MAX_AUDIO_BUSES)],
                &mut span_outputs[..bus_descriptor.outputs.len().min(MAX_AUDIO_BUSES)],
            ) {
                transport.abort_output_block(sequence);
                return Err(SandboxError::SharedMemory(error.to_string()));
            }
        }
        // Query only in the isolated AU worker, never in the parent callback.
        // The shared value lets Music reject a changed prepared-latency seal.
        admit_vst3_ready_latency(&transport, processor.latency_samples());
        for (bus, output) in bus_descriptor.outputs.iter().zip(native_outputs.iter_mut()) {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.write_bus_output(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &output.left[..frames],
                    &output.right[..if bus.channels == 2 { frames } else { 0 }],
                );
                if bus.role == float_au::AuBusRole::Main {
                    transport.write_legacy_output_from_bus(
                        sequence,
                        frames,
                        &output.left[..frames],
                        &output.right[..if bus.channels == 2 { frames } else { 0 }],
                    );
                }
            }
        }
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

/// Preserves a child-process protocol pipe and redirects vendor stdout to stderr.
///
/// Some plug-ins start helper processes that inherit file descriptor 1 and
/// write logs there. The host supervisor reserves the original stdout pipe for
/// its line-based READY and command responses, so keep a close-on-exec copy for
/// that protocol and redirect plugin-inherited stdout to stderr before loading
/// the component. Call once, before loading any plug-in, in a dedicated child
/// process; this changes that process's global stdout destination.
#[cfg(unix)]
pub fn separate_plugin_stdout() -> io::Result<File> {
    use std::os::fd::FromRawFd;

    // SAFETY: `dup` only reads the valid stdout descriptor and returns a new
    // owned descriptor on success. No plugin code has been loaded yet.
    let protocol_fd = unsafe { libc::dup(libc::STDOUT_FILENO) };
    if protocol_fd < 0 {
        return Err(io::Error::last_os_error());
    }

    // Prevent a helper process launched by the AU from keeping the protocol
    // pipe open after the host exits. The descriptor is not shared with any
    // other thread or subprocess before this flag is set.
    // SAFETY: `fcntl` operates on the newly duplicated descriptor above.
    if unsafe { libc::fcntl(protocol_fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        let error = io::Error::last_os_error();
        // SAFETY: this function owns `protocol_fd` and closes it on setup error.
        unsafe { libc::close(protocol_fd) };
        return Err(error);
    }

    // SAFETY: both descriptors are valid process standard streams. This
    // redirects only this isolated AU child; protocol writes use `protocol_fd`.
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
        let error = io::Error::last_os_error();
        // SAFETY: this function owns `protocol_fd` and closes it on setup error.
        unsafe { libc::close(protocol_fd) };
        return Err(error);
    }

    // SAFETY: `protocol_fd` is a newly duplicated, exclusively owned descriptor.
    Ok(unsafe { File::from_raw_fd(protocol_fd) })
}

/// Windows counterpart of the macOS stdout split.
///
/// The protocol keeps a private, non-inheritable duplicate of the stdout pipe.
/// Both the Win32 standard handle and the C runtime's descriptor 1 are then
/// pointed at stderr, so `printf`/`std::cout` diagnostics from vendor DLLs
/// (Kontakt logs while restoring state) can never be read as READY or as a
/// command response.
#[cfg(windows)]
pub fn separate_plugin_stdout() -> io::Result<File> {
    use std::os::windows::io::AsHandle;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };

    let protocol = File::from(std::io::stdout().as_handle().try_clone_to_owned()?);
    // SAFETY: GetStdHandle/SetStdHandle take no pointers; this only swaps the
    // process's STD_OUTPUT_HANDLE slot for the stderr handle before any plug-in
    // code is loaded. `_dup2` on the CRT's own descriptors 2 -> 1 is defined
    // for valid descriptors and reports failure through its return value.
    unsafe {
        let stderr = GetStdHandle(STD_ERROR_HANDLE);
        if SetStdHandle(STD_OUTPUT_HANDLE, stderr) == 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::dup2(2, 1) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(protocol)
}

/// Runs an AUv2 audio child with explicit project preparation settings.
#[cfg(feature = "au-child")]
pub fn run_au_audio_child_with_options(
    path: impl AsRef<Path>,
    component_id: &str,
    options: SandboxPrepareOptions,
) -> Result<(), SandboxError> {
    #[cfg(target_os = "macos")]
    native_editor::NativeEditor::prepare_appkit();
    let options = options.validated()?;
    let path = path.as_ref().to_path_buf();
    let transport = Box::pin(SandboxTransport::open(&path)?);
    let observer = Box::pin(SandboxTransport::open_observer(&path)?);
    #[cfg(target_os = "macos")]
    let mut protocol_stdout = separate_plugin_stdout()?;
    #[cfg(not(target_os = "macos"))]
    let mut protocol_stdout = std::io::stdout();
    // Declare the callback context before the AU, including on early returns.
    let editor_events = AuEditorEvents {
        transport: &observer,
        visible: std::cell::Cell::new(false),
    };
    let descriptor = float_au::AuDescriptor::from_stable_id(component_id)
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
    let (mut processor, offline_rendering_enabled) = if options.offline_rendering {
        let (processor, outcome) = float_au::AuProcessor::instantiate_with_render_mode(
            &descriptor,
            options.sample_rate,
            options.max_block_frames as u32,
            float_au::AuRenderMode::Offline,
        )
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
        let enabled = match outcome {
            float_au::AuRenderModeOutcome::OfflineEnabled => Some(true),
            float_au::AuRenderModeOutcome::OfflineUnsupported { .. } => Some(false),
            float_au::AuRenderModeOutcome::Realtime => Some(false),
        };
        (processor, enabled)
    } else {
        (
            float_au::AuProcessor::instantiate(
                &descriptor,
                options.sample_rate,
                options.max_block_frames as u32,
            )
            .map_err(|error| SandboxError::SharedMemory(error.to_string()))?,
            None,
        )
    };
    #[cfg(target_os = "macos")]
    native_editor::NativeEditor::prepare_appkit();
    let editor_context = std::ptr::from_ref(&editor_events).cast_mut().cast();
    processor.set_editor_event_sink(editor_context, Some(au_editor_event_callback));
    // The host retains the listener handle so controller restores performed on
    // the child main thread can suppress their matching AU callback.
    #[cfg(target_os = "macos")]
    let editor_host = processor.editor_host();
    let parameters = processor
        .parameters()
        .iter()
        .map(|parameter| SandboxParameterInfo {
            value_domain: SandboxParameterDomain::Plain,
            native_flags: parameter.native_flags,
            automatable: parameter
                .native_flags
                .is_some_and(|flags| flags & (1 << 31) != 0 && flags & (1 << 24) == 0),
            read_only: parameter
                .native_flags
                .is_none_or(|flags| flags & (1 << 31) == 0),
            can_ramp: parameter
                .native_flags
                .is_some_and(|flags| flags & (1 << 25) != 0),
            id: parameter.id,
            name: parameter.name.clone(),
            step_count: 0,
            default_value: parameter.default,
            default_plain: parameter.default,
            unit: parameter.unit.clone(),
            min_plain: parameter.min,
            max_plain: parameter.max,
        })
        .collect::<Vec<_>>();
    transport.initialize_plain_parameter_domains(&parameters)?;
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut active_view: Option<float_au::AuView> = None;
    #[cfg(target_os = "macos")]
    let (view_width, view_height) = (640, 480);
    let msg = ReadyMessage {
        latency: processor.latency_samples(),
        parameters,
        bus_inputs: au_ready_bus_descriptors(&processor, SandboxBusDirection::Input),
        bus_outputs: au_ready_bus_descriptors(&processor, SandboxBusDirection::Output),
        accepts_midi: descriptor.accepts_midi(),
        is_instrument: descriptor.is_instrument(),
        offline_rendering_enabled,
        ipc_v2: Some(protocol_v2::IpcHandshake::current(
            options.max_block_frames as u32,
        )),
        subspan_qualification: SubspanQualification::default(),
    };
    writeln!(
        protocol_stdout,
        "ready {}",
        serde_json::to_string(&msg).unwrap()
    )?;
    protocol_stdout.flush()?;
    let (worker_tx, worker_rx) = std::sync::mpsc::sync_channel(8);
    let worker_path = observer.path().to_path_buf();
    let worker = std::thread::spawn(move || {
        let result = run_au_processor_worker(
            transport,
            processor,
            descriptor.accepts_midi(),
            descriptor.is_instrument(),
            worker_rx,
        );
        if let Err(error) = &result {
            eprintln!("float-plugin-host: processor worker stopped: {error}");
        }
        if result.is_err()
            && let Ok(observer) = SandboxTransport::open_observer(&worker_path)
        {
            finish_processor_worker(&result, observer.health());
        }
        result
    });
    let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel::<String>(64);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut active_editor: Option<native_editor::NativeEditor> = None;
    let mut protocol_error = None;
    let mut parent = ParentWatch::new();
    while child_process_health_allows_work(observer.health().load(Ordering::Acquire)) {
        #[cfg(target_os = "macos")]
        native_editor::NativeEditor::maintain_accessory_policy();
        // Audio Units may dispatch asynchronous instrument work from their
        // processing worker onto this child's main queue, even with no editor open.
        #[cfg(target_os = "macos")]
        native_editor::NativeEditor::pump_main_run_loop();
        if parent.parent_is_gone() {
            observer.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        if worker.is_finished() {
            observer.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        #[cfg(target_os = "macos")]
        if let Some(editor) = &active_editor {
            native_editor::NativeEditor::pump_events();
            editor.layout_bar();
            publish_native_transport_toggles(&observer);
            if editor.status().is_none() {
                editor_events.visible.set(false);
                active_editor = None;
                observer.publish_au_editor_closed();
            }
        }
        if let Ok(command) = cmd_rx.recv_timeout(Duration::from_millis(10)) {
            let command = command.trim();
            let mut parts = command.splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let arg = parts.next().unwrap_or("");
            let response = match action {
                "quit" => {
                    let response = worker_request(&worker_tx, PluginWorkerCommand::Quit);
                    observer
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    active_editor = None;
                    response
                }
                "reset" => worker_request_pumping(
                    &worker_tx,
                    PluginWorkerCommand::AudioUnitReset,
                    SANDBOX_CONTROL_TIMEOUT,
                ),
                "silence_and_authorize_rebase" => worker_request_pumping(
                    &worker_tx,
                    PluginWorkerCommand::SilenceAndAuthorizeRebase,
                    SANDBOX_CONTROL_TIMEOUT,
                ),
                "save" => worker_request_pumping(
                    &worker_tx,
                    |tx| PluginWorkerCommand::Save(PathBuf::from(arg), tx),
                    SANDBOX_STATE_TIMEOUT,
                ),
                "load" => worker_request_pumping(
                    &worker_tx,
                    |tx| PluginWorkerCommand::Load(PathBuf::from(arg), tx),
                    SANDBOX_STATE_TIMEOUT,
                ),
                "params" => worker_request_pumping(
                    &worker_tx,
                    |tx| PluginWorkerCommand::Parameters(arg.into(), tx),
                    SANDBOX_STATE_TIMEOUT,
                ),
                "param" => arg.parse().map_or_else(
                    |_| "error invalid_parameter".to_owned(),
                    |id| worker_request(&worker_tx, |tx| PluginWorkerCommand::Parameter(id, tx)),
                ),
                "editor_restore" => {
                    let mut values = arg.split_whitespace();
                    match (
                        values.next().and_then(|v| v.parse::<u32>().ok()),
                        values.next().and_then(|v| v.parse::<f64>().ok()),
                    ) {
                        (Some(id), Some(value)) if value.is_finite() => {
                            #[cfg(target_os = "macos")]
                            {
                                let controller = active_view
                                    .as_ref()
                                    .map(|view| view.restore_parameter(id, value));
                                match controller {
                                    Some(Ok(())) => worker_request(&worker_tx, |tx| {
                                        PluginWorkerCommand::RestoreProcessor(id, value, tx)
                                    }),
                                    Some(Err(_)) => "error restore_failed".to_owned(),
                                    None => "error no_view".to_owned(),
                                }
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                let _ = (id, value);
                                "error no_view".to_owned()
                            }
                        }
                        _ => "error invalid_parameter".to_owned(),
                    }
                }
                "view_create" => {
                    #[cfg(target_os = "macos")]
                    if active_view.is_none() {
                        active_view = editor_host.create_view();
                    }
                    active_view
                        .as_ref()
                        .and_then(|view| view.size().ok())
                        .map(|(width, height)| format!("ok {width} {height}"))
                        .unwrap_or_else(|| "error not_supported".to_owned())
                }
                #[cfg(target_os = "macos")]
                "editor_bar_poll" | "editor_bar_sync" => {
                    native_editor::NativeEditor::bar_command(active_editor.as_ref(), action, arg)
                }
                "editor_open" | "editor_open_bar" => {
                    #[cfg(target_os = "macos")]
                    {
                        let settings = (action == "editor_open_bar")
                            .then(|| serde_json::from_str::<(String, EditorBar)>(arg).ok())
                            .flatten();
                        if action == "editor_open_bar" && settings.is_none() {
                            "error invalid_settings".to_owned()
                        } else if active_editor.is_some() {
                            "error already_open".to_owned()
                        } else if let Some(view) = {
                            if active_view.is_none() {
                                active_view = editor_host.create_view();
                            }
                            active_view.as_ref()
                        } {
                            let (width, height) = view.size().unwrap_or((view_width, view_height));
                            let title = settings.as_ref().map_or(arg, |(title, _)| title.as_str());
                            let bar = settings.as_ref().map(|(_, bar)| bar);
                            match native_editor::NativeEditor::open_au(
                                view, width, height, title, bar,
                            ) {
                                Ok(editor) => {
                                    active_editor = Some(editor);
                                    editor_events.visible.set(true);
                                    format!("ok {width} {height}")
                                }
                                Err(_) => "error open_failed".to_owned(),
                            }
                        } else {
                            "error no_view".to_owned()
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = arg;
                        "error unavailable".to_owned()
                    }
                }
                "editor_focus" => active_editor
                    .as_ref()
                    .map(native_editor::NativeEditor::focus)
                    .map_or_else(
                        || "error no_editor".to_owned(),
                        |r| r.map_or_else(|_| "error focus_failed".to_owned(), |_| "ok".to_owned()),
                    ),
                "editor_resize" => {
                    let mut values = arg.split_whitespace();
                    let width = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let height = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    active_editor
                        .as_ref()
                        .map(|editor| editor.resize(width, height))
                        .map_or_else(
                            || "error no_editor".to_owned(),
                            |r| {
                                r.map_or_else(
                                    |_| "error resize_failed".to_owned(),
                                    |_| "ok".to_owned(),
                                )
                            },
                        )
                }
                "editor_snapshot" | "editor_input" => {
                    native_computer::command(action, arg, active_editor.as_ref())
                }
                "editor_status" => active_editor
                    .as_ref()
                    .and_then(native_editor::NativeEditor::status)
                    .map_or_else(|| "closed".to_owned(), |(w, h)| format!("open {w} {h}")),
                "editor_policy" => native_editor::NativeEditor::activation_policy().map_or_else(
                    || "error unavailable".to_owned(),
                    |policy| format!("ok {policy}"),
                ),
                "editor_close" => {
                    editor_events.visible.set(false);
                    active_editor = None;
                    observer.publish_au_editor_closed();
                    "ok".to_owned()
                }
                _ => "error unsupported_command".to_owned(),
            };
            if let Err(error) =
                writeln!(protocol_stdout, "{response}").and_then(|()| protocol_stdout.flush())
            {
                protocol_error = Some(error.into());
                break;
            }
            if action == "quit" {
                break;
            }
        }
    }
    if observer.health().load(Ordering::Acquire) == HEALTH_AVAILABLE {
        observer
            .health()
            .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
    }
    editor_events.visible.set(false);
    drop(worker_tx);
    #[cfg(target_os = "macos")]
    drop(active_editor.take());
    finish_native_worker(
        worker.join(),
        || {
            drop(active_view.take());
            #[cfg(target_os = "macos")]
            drop(editor_host);
        },
        protocol_error,
    )
}

struct FixedDelay {
    latency: usize,
    cursor: usize,
    left: [f32; MAX_SANDBOX_LATENCY_SAMPLES],
    right: [f32; MAX_SANDBOX_LATENCY_SAMPLES],
}

impl FixedDelay {
    fn new(latency: u32) -> Self {
        Self {
            latency: latency as usize,
            cursor: 0,
            left: [0.0; MAX_SANDBOX_LATENCY_SAMPLES],
            right: [0.0; MAX_SANDBOX_LATENCY_SAMPLES],
        }
    }

    fn process(&mut self, channel: usize, input: f32) -> f32 {
        if self.latency == 0 {
            return input;
        }
        let index = self.cursor % self.latency;
        if channel == 0 {
            std::mem::replace(&mut self.left[index], input)
        } else {
            let output = std::mem::replace(&mut self.right[index], input);
            self.cursor = self.cursor.wrapping_add(1);
            output
        }
    }
}

struct SandboxTransport {
    wake_target: Option<Arc<wake_fanout::Target>>,
    wait_primitive: Arc<audio_wait::Primitive>,
    _file: File,
    mmap: Arc<MmapMut>,
    path: PathBuf,
    session_id: u64,
    remove_on_drop: bool,
    producer_last_sequence: AtomicU64,
    producer_last_render_end: AtomicU64,
    producer_stream_epoch: AtomicU64,
    producer_transport_epoch: AtomicU64,
    producer_state_epoch: AtomicU64,
    producer_initialized: std::sync::atomic::AtomicBool,
    producer_rebase_authorized: std::sync::atomic::AtomicBool,
    producer_gap: std::sync::atomic::AtomicBool,
}

#[cfg(all(feature = "wake-latency-probe", unix))]
fn probe_monotonic_ns() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid initialized out pointer; monotonic clock is shared by all
    // processes. This optional probe is absent from normal production builds.
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now);
    }
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

fn transport_session_id(path: &Path) -> u64 {
    // Stable across the host and helper because both derive it from the same
    // shared-memory path; calculated only during mapping setup, not in audio.
    path.to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

struct EpochPublicationGuard<'a>(&'a AtomicU32);

impl Drop for EpochPublicationGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

impl SandboxTransport {
    fn create(latency_samples: u32) -> Result<Self, SandboxError> {
        let (path, file) = create_transport_file(false)?;
        let mmap = Arc::new(map_file_mut(&file)?);
        let mut transport = Self {
            wake_target: None,
            wait_primitive: Arc::new(audio_wait::Primitive::new(
                transport_session_id(&path),
                true,
            )?),
            _file: file,
            mmap,
            session_id: transport_session_id(&path),
            path,
            remove_on_drop: true,
            producer_last_sequence: AtomicU64::new(0),
            producer_last_render_end: AtomicU64::new(0),
            producer_stream_epoch: AtomicU64::new(0),
            producer_transport_epoch: AtomicU64::new(0),
            producer_state_epoch: AtomicU64::new(0),
            producer_initialized: std::sync::atomic::AtomicBool::new(false),
            producer_rebase_authorized: std::sync::atomic::AtomicBool::new(false),
            producer_gap: std::sync::atomic::AtomicBool::new(false),
        };
        transport.initialize(latency_samples);
        if transport.wait_primitive.available() {
            transport.wake_target = Some(wake_fanout::register(
                transport.wait_primitive.clone(),
                transport.mmap.clone(),
            )?);
        }
        Ok(transport)
    }

    fn anonymous(latency_samples: u32) -> Result<Self, SandboxError> {
        let (path, file) = create_transport_file(true)?;
        let mmap = Arc::new(map_file_mut(&file)?);
        let transport = Self {
            wake_target: None,
            wait_primitive: Arc::new(audio_wait::Primitive::new(
                transport_session_id(&path),
                true,
            )?),
            _file: file,
            mmap,
            session_id: transport_session_id(&path),
            path,
            remove_on_drop: true,
            producer_last_sequence: AtomicU64::new(0),
            producer_last_render_end: AtomicU64::new(0),
            producer_stream_epoch: AtomicU64::new(0),
            producer_transport_epoch: AtomicU64::new(0),
            producer_state_epoch: AtomicU64::new(0),
            producer_initialized: std::sync::atomic::AtomicBool::new(false),
            producer_rebase_authorized: std::sync::atomic::AtomicBool::new(false),
            producer_gap: std::sync::atomic::AtomicBool::new(false),
        };
        transport.initialize(latency_samples);
        Ok(transport)
    }

    fn open(path: impl AsRef<Path>) -> Result<Self, SandboxError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.as_ref())?;
        // A host built from an older layout creates a shorter file. Mapping
        // past its end would fault on the first access to the newer fields.
        if file.metadata()?.len() != MAPPED_LEN as u64 {
            return Err(SandboxError::SharedMemory(
                "shared-memory length does not match the validated Audio IPC v2 manifest"
                    .to_owned(),
            ));
        }
        let mmap = Arc::new(map_file_mut(&file)?);
        Ok(Self {
            wake_target: None,
            wait_primitive: Arc::new(audio_wait::Primitive::new(
                transport_session_id(path.as_ref()),
                false,
            )?),
            _file: file,
            mmap,
            session_id: transport_session_id(path.as_ref()),
            path: path.as_ref().to_path_buf(),
            remove_on_drop: true,
            producer_last_sequence: AtomicU64::new(0),
            producer_last_render_end: AtomicU64::new(0),
            producer_stream_epoch: AtomicU64::new(0),
            producer_transport_epoch: AtomicU64::new(0),
            producer_state_epoch: AtomicU64::new(0),
            producer_initialized: std::sync::atomic::AtomicBool::new(false),
            producer_rebase_authorized: std::sync::atomic::AtomicBool::new(false),
            producer_gap: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn open_observer(path: impl AsRef<Path>) -> Result<Self, SandboxError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.as_ref())?;
        if file.metadata()?.len() != MAPPED_LEN as u64 {
            return Err(SandboxError::SharedMemory(
                "shared-memory length does not match the validated Audio IPC v2 manifest"
                    .to_owned(),
            ));
        }
        // Linux charges mlock per mapping even for the same physical pages.
        #[cfg(target_os = "linux")]
        let mmap = Arc::new(map_unlocked(&file)?);
        #[cfg(not(target_os = "linux"))]
        let mmap = Arc::new(map_file_mut(&file)?);
        Ok(Self {
            wake_target: None,
            wait_primitive: Arc::new(audio_wait::Primitive::new(
                transport_session_id(path.as_ref()),
                false,
            )?),
            _file: file,
            mmap,
            session_id: transport_session_id(path.as_ref()),
            path: path.as_ref().to_path_buf(),
            remove_on_drop: false,
            producer_last_sequence: AtomicU64::new(0),
            producer_last_render_end: AtomicU64::new(0),
            producer_stream_epoch: AtomicU64::new(0),
            producer_transport_epoch: AtomicU64::new(0),
            producer_state_epoch: AtomicU64::new(0),
            producer_initialized: std::sync::atomic::AtomicBool::new(false),
            producer_rebase_authorized: std::sync::atomic::AtomicBool::new(false),
            producer_gap: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn set_worker_preparation(&self, options: SandboxPrepareOptions) {
        self.atomic_u64(DOORBELL_BASE + 8)
            .store(options.sample_rate.to_bits(), Ordering::Release);
        self.atomic_u32(DOORBELL_BASE + 16)
            .store(options.max_block_frames as u32, Ordering::Release);
    }

    #[cfg(target_os = "macos")]
    fn worker_period_ns(&self) -> u64 {
        let rate = f64::from_bits(self.atomic_u64(DOORBELL_BASE + 8).load(Ordering::Acquire));
        let frames = self.atomic_u32(DOORBELL_BASE + 16).load(Ordering::Acquire);
        let period = (f64::from(frames) * 1_000_000_000.0 / rate) as u64;
        period.clamp(100_000, 50_000_000)
    }

    /// Non-RT only: deliver a pending fan-out wake to this child immediately.
    fn wake_audio_worker_now(&self) {
        if let Some(target) = &self.wake_target {
            target.wake_now();
        }
    }

    fn ring_audio_doorbell(&self) -> bool {
        if let Some(target) = &self.wake_target {
            target.publish();
            true
        } else {
            audio_wait::publish(
                &self.wait_primitive,
                self.atomic_u32(DOORBELL_BASE),
                self.atomic_u32(WAITER_OFFSET),
            )
        }
    }

    fn initialize(&self, latency_samples: u32) {
        self.set_worker_preparation(SandboxPrepareOptions::default());
        self.atomic_u32(DOORBELL_BASE).store(0, Ordering::Relaxed);
        self.atomic_u32(WAITER_OFFSET).store(0, Ordering::Relaxed);
        self.uncertain_parameter_sequence()
            .store(0, Ordering::Release);
        self.input_sequence().store(0, Ordering::Release);
        self.output_sequence().store(0, Ordering::Release);
        self.input_frames()
            .store(DEFAULT_SANDBOX_BLOCK_FRAMES as u32, Ordering::Release);
        self.gain_bits().store(1.0_f64.to_bits(), Ordering::Release);
        self.health()
            .store(PluginHealth::Available.code(), Ordering::Release);
        self.heartbeat_sequence().store(1, Ordering::Release);
        let is_clamped = latency_samples > MAX_SANDBOX_LATENCY_SAMPLES as u32;
        self.child_delay_samples().store(
            latency_samples.min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
            Ordering::Release,
        );
        self.latency_clamped()
            .store(if is_clamped { 1 } else { 0 }, Ordering::Release);
        self.raw_latency_samples()
            .store(latency_samples, Ordering::Release);
        self.restart_component_flags().store(0, Ordering::Release);
        self.editor_event_sequence().store(0, Ordering::Release);
        for offset in [
            EDITOR_PROTECTED_SEQUENCE,
            EDITOR_VENDOR_SEQUENCE,
            EDITOR_ACTIVE_GESTURES,
            EDITOR_TRANSPORT_TOGGLES,
        ] {
            self.atomic_u64(offset).store(0, Ordering::Release);
        }
        for sequence in 0..MAX_EDITOR_EVENTS as u64 {
            self.editor_event_slot_sequence(sequence)
                .store(0, Ordering::Release);
        }
        for block in 0..SANDBOX_RING_BLOCKS {
            self.output_owner_store(block, protocol_v2::SlotOwner::Empty);
            self.input_owner_store(block, protocol_v2::SlotOwner::Empty);
            self.input_stream_epoch(block).store(0, Ordering::Release);
            self.input_render_start(block).store(0, Ordering::Release);
            for base in [
                INPUT_TRANSPORT_EPOCH_BASE,
                INPUT_PLAN_REVISION_BASE,
                INPUT_STATE_EPOCH_BASE,
                INPUT_DELIVERY_RENDER_BASE,
            ] {
                self.atomic_u64(base + block * 8)
                    .store(0, Ordering::Release);
            }
            self.param_event_count(block).store(0, Ordering::Release);
            self.note_event_count(block).store(0, Ordering::Release);
            self.input_frame_count(block).store(0, Ordering::Release);
            self.write_transport_info(block, &SandboxTransportInfo::default());
            self.output_block_sequence(block)
                .store(0, Ordering::Release);
            self.input_generation(block).store(0, Ordering::Release);
            // SAFETY: this transport is newly created and no peer has opened
            // it yet; each header lies within the appended mapped region.
            unsafe {
                std::ptr::write_bytes(
                    self.mmap
                        .as_ptr()
                        .add(output_header_offset(block) + 4)
                        .cast_mut(),
                    0,
                    protocol_v2::HEADER_BYTES - 4,
                );
            }
        }
        for stat in 0..INPUT_EVENT_STAT_COUNT {
            self.input_event_stat(stat).store(0, Ordering::Release);
        }
        for sample in 0..RING_SAMPLES {
            self.input_sample(0, sample)
                .store(0.0_f32.to_bits(), Ordering::Relaxed);
            self.output_sample(0, sample)
                .store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
    }

    fn initialize_bus_descriptors(
        &self,
        inputs: &[SandboxBusDescriptor],
        outputs: &[SandboxBusDescriptor],
    ) {
        let input_count = inputs.len().min(MAX_AUDIO_BUSES);
        let output_count = outputs.len().min(MAX_AUDIO_BUSES);
        self.bus_input_count()
            .store(input_count as u32, Ordering::Release);
        self.bus_output_count()
            .store(output_count as u32, Ordering::Release);
        self.main_bus_index(SandboxBusDirection::Input).store(
            inputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
                .map_or(u32::MAX, |descriptor| descriptor.index),
            Ordering::Release,
        );
        self.main_bus_index(SandboxBusDirection::Output).store(
            outputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
                .map_or(u32::MAX, |descriptor| descriptor.index),
            Ordering::Release,
        );
        for index in 0..MAX_AUDIO_BUSES {
            self.clear_bus_descriptor(index, SandboxBusDirection::Input);
            self.clear_bus_descriptor(index, SandboxBusDirection::Output);
        }
        for bus in inputs
            .iter()
            .filter(|bus| (bus.index as usize) < MAX_AUDIO_BUSES)
        {
            self.write_bus_descriptor(bus.index as usize, bus);
        }
        for bus in outputs
            .iter()
            .filter(|bus| (bus.index as usize) < MAX_AUDIO_BUSES)
        {
            self.write_bus_descriptor(bus.index as usize, bus);
        }
    }

    fn write_bus_descriptor(&self, index: usize, descriptor: &SandboxBusDescriptor) {
        let offset = bus_descriptor_offset(descriptor.direction, index);
        self.atomic_u32(offset)
            .store(descriptor.index, Ordering::Release);
        self.atomic_u32(offset + 4)
            .store(descriptor.role as u32, Ordering::Release);
        self.atomic_u32(offset + 8)
            .store(descriptor.channels, Ordering::Release);
        self.atomic_u32(offset + 12)
            .store(u32::from(descriptor.active), Ordering::Release);
    }

    fn clear_bus_descriptor(&self, index: usize, direction: SandboxBusDirection) {
        let offset = bus_descriptor_offset(direction, index);
        self.atomic_u32(offset + 12).store(0, Ordering::Release);
    }

    fn bus_input_count(&self) -> &AtomicU32 {
        self.atomic_u32(BUS_HEADER_BASE)
    }

    fn input_frame_count(&self, block: usize) -> &AtomicU32 {
        self.atomic_u32(BUS_FRAME_COUNTS_BASE + block * std::mem::size_of::<AtomicU32>())
    }

    fn bus_output_count(&self) -> &AtomicU32 {
        self.atomic_u32(BUS_HEADER_BASE + 4)
    }

    fn main_bus_index(&self, direction: SandboxBusDirection) -> &AtomicU32 {
        self.atomic_u32(
            BUS_HEADER_BASE
                + if direction == SandboxBusDirection::Input {
                    8
                } else {
                    12
                },
        )
    }

    fn bus_input_sample(&self, bus: usize, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(
            BUS_INPUT_BASE
                + (bus * BUS_RING_SAMPLES
                    + block * MAX_SANDBOX_BLOCK_FRAMES * MAX_BUS_CHANNELS
                    + sample)
                    * std::mem::size_of::<u32>(),
        )
    }

    fn bus_output_sample(&self, bus: usize, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(
            BUS_OUTPUT_BASE
                + (bus * BUS_RING_SAMPLES
                    + block * MAX_SANDBOX_BLOCK_FRAMES * MAX_BUS_CHANNELS
                    + sample)
                    * std::mem::size_of::<u32>(),
        )
    }

    fn write_bus_input(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: Option<&[f32]>,
        right: Option<&[f32]>,
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames {
            let sample = frame * MAX_BUS_CHANNELS;
            self.bus_input_sample(bus, block, sample).store(
                left.map_or(0.0, |samples| samples[frame]).to_bits(),
                Ordering::Relaxed,
            );
            self.bus_input_sample(bus, block, sample + 1).store(
                if channels == 2 {
                    right.map_or(0.0, |samples| samples[frame])
                } else {
                    0.0
                }
                .to_bits(),
                Ordering::Relaxed,
            );
        }
        self.write_v2_bus_input(sequence, bus, channels, frames, left, right);
    }

    fn write_bus_input_with(
        &self,
        sequence: u64,
        bus: usize,
        frames: usize,
        sample: impl Fn(usize) -> (f32, f32),
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames.min(MAX_SANDBOX_BLOCK_FRAMES) {
            let (left, right) = sample(frame);
            let offset = frame * MAX_BUS_CHANNELS;
            self.bus_input_sample(bus, block, offset)
                .store(left.to_bits(), Ordering::Relaxed);
            self.bus_input_sample(bus, block, offset + 1)
                .store(right.to_bits(), Ordering::Relaxed);
        }
        let channels = self
            .atomic_u32(bus_descriptor_offset(SandboxBusDirection::Input, bus) + 8)
            .load(Ordering::Acquire);
        if channels == 1 || channels == 2 {
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            let audio_offset = v2_bus_audio_offset(block, false, bus);
            let record = protocol_v2::BusRecord {
                bus_id: bus as u32,
                channels,
                capacity_frames: frames.min(MAX_SANDBOX_BLOCK_FRAMES) as u32,
                format: 1,
                audio_offset: audio_offset as u64,
                channel_stride_bytes: (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32,
                flags: 1,
            }
            .encode();
            self.write_v2_bytes(v2_bus_record_offset(block, false, bus), &record);
            for frame in 0..frames.min(MAX_SANDBOX_BLOCK_FRAMES) {
                let (left, right) = sample(frame);
                self.write_v2_f32(audio_offset + frame * 4, left);
                if channels == 2 {
                    self.write_v2_f32(audio_offset + V2_BUS_AUDIO_BYTES / 2 + frame * 4, right);
                }
            }
        }
    }

    fn write_v2_bus_input(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: Option<&[f32]>,
        right: Option<&[f32]>,
    ) {
        if bus >= MAX_AUDIO_BUSES || !(channels == 1 || channels == 2) {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let audio_offset = v2_bus_audio_offset(block, false, bus);
        let record = protocol_v2::BusRecord {
            bus_id: bus as u32,
            channels,
            capacity_frames: frames.min(MAX_SANDBOX_BLOCK_FRAMES) as u32,
            format: 1,
            audio_offset: audio_offset as u64,
            channel_stride_bytes: (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32,
            flags: 1,
        }
        .encode();
        self.write_v2_bytes(v2_bus_record_offset(block, false, bus), &record);
        for frame in 0..frames.min(MAX_SANDBOX_BLOCK_FRAMES) {
            self.write_v2_f32(
                audio_offset + frame * 4,
                left.map_or(0.0, |samples| samples[frame]),
            );
            if channels == 2 {
                self.write_v2_f32(
                    audio_offset + V2_BUS_AUDIO_BYTES / 2 + frame * 4,
                    right.map_or(0.0, |samples| samples[frame]),
                );
            }
        }
    }

    /// Returns validated immutable channel bytes while the output slot is owned
    /// by the reader. An absent/malformed bus is represented by empty planes.
    fn bus_output_planes(&self, sequence: u64, bus: usize, frames: usize) -> (&[u8], &[u8]) {
        if bus >= MAX_AUDIO_BUSES {
            return (&[], &[]);
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let record_offset = v2_bus_record_offset(block, true, bus);
        let Ok(record) =
            protocol_v2::BusRecord::decode(&self.mmap[record_offset..record_offset + 32])
        else {
            return (&[], &[]);
        };
        let expected_channels = self
            .atomic_u32(bus_descriptor_offset(SandboxBusDirection::Output, bus) + 8)
            .load(Ordering::Acquire);
        if record.bus_id != bus as u32
            || record.channels != expected_channels
            || record.format != 1
            || record.flags != 2
            || record.audio_offset != v2_bus_audio_offset(block, true, bus) as u64
            || record.channel_stride_bytes != (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32
        {
            return (&[], &[]);
        }
        let bytes = frames
            .min(MAX_SANDBOX_BLOCK_FRAMES)
            .min(record.capacity_frames as usize)
            * 4;
        let base = record.audio_offset as usize;
        let right = base + V2_BUS_AUDIO_BYTES / 2;
        (
            &self.mmap[base..base + bytes],
            &self.mmap[right..right + bytes],
        )
    }

    #[cfg(test)]
    fn bus_output_frame(&self, sequence: u64, bus: usize, frame: usize) -> (f32, f32) {
        if bus >= MAX_AUDIO_BUSES || frame >= MAX_SANDBOX_BLOCK_FRAMES {
            return (0.0, 0.0);
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let record_offset = v2_bus_record_offset(block, true, bus);
        let Ok(record) =
            protocol_v2::BusRecord::decode(&self.mmap[record_offset..record_offset + 32])
        else {
            return (0.0, 0.0);
        };
        let expected_channels = self
            .atomic_u32(bus_descriptor_offset(SandboxBusDirection::Output, bus) + 8)
            .load(Ordering::Acquire);
        if record.bus_id != bus as u32
            || record.channels != expected_channels
            || record.capacity_frames <= frame as u32
            || record.format != 1
            || record.flags != 2
            || record.audio_offset != v2_bus_audio_offset(block, true, bus) as u64
            || record.channel_stride_bytes != (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32
        {
            return (0.0, 0.0);
        }
        let base = record.audio_offset as usize;
        let left = self.read_v2_f32(base + frame * 4);
        let right = self.read_v2_f32(base + V2_BUS_AUDIO_BYTES / 2 + frame * 4);
        (left, right)
    }

    #[cfg(test)]
    fn read_bus_output(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        for frame in 0..frames {
            let (sample_left, sample_right) = self.bus_output_frame(sequence, bus, frame);
            left[frame] = sample_left;
            if channels == 2 {
                right[frame] = sample_right;
            }
        }
    }

    fn clear_bus_input(&self, sequence: u64, bus: usize, frames: usize) {
        self.write_bus_input(sequence, bus, 2, frames, None, None);
    }

    fn read_bus_input(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let record_offset = v2_bus_record_offset(block, false, bus);
        let record = protocol_v2::BusRecord::decode(&self.mmap[record_offset..record_offset + 32]);
        let Ok(record) = record else {
            return;
        };
        if record.bus_id != bus as u32
            || record.channels != channels
            || record.capacity_frames < frames as u32
            || record.format != 1
            || record.flags != 1
            || record.audio_offset != v2_bus_audio_offset(block, false, bus) as u64
            || record.channel_stride_bytes != (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32
        {
            return;
        }
        let base = record.audio_offset as usize;
        for frame in 0..frames {
            left[frame] = self.read_v2_f32(base + frame * 4);
            if channels == 2 {
                right[frame] = self.read_v2_f32(base + V2_BUS_AUDIO_BYTES / 2 + frame * 4);
            }
        }
    }

    fn write_bus_output(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: &[f32],
        right: &[f32],
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let descriptor_offset = bus_descriptor_offset(SandboxBusDirection::Output, bus);
        let configured_channels = self
            .atomic_u32(descriptor_offset + 8)
            .load(Ordering::Acquire);
        if channels != configured_channels || !(channels == 1 || channels == 2) {
            return;
        }
        let record = protocol_v2::BusRecord {
            bus_id: bus as u32,
            channels,
            capacity_frames: frames as u32,
            format: 1,
            audio_offset: v2_bus_audio_offset(block, true, bus) as u64,
            channel_stride_bytes: (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32,
            flags: 2,
        }
        .encode();
        let record_offset = v2_bus_record_offset(block, true, bus);
        self.write_v2_bytes(record_offset, &record);
        let base = v2_bus_audio_offset(block, true, bus);
        for frame in 0..frames {
            let sample = frame * MAX_BUS_CHANNELS;
            self.write_v2_f32(base + frame * 4, left[frame]);
            if channels == 2 {
                self.write_v2_f32(base + V2_BUS_AUDIO_BYTES / 2 + frame * 4, right[frame]);
            }
            self.bus_output_sample(bus, block, sample)
                .store(left[frame].to_bits(), Ordering::Relaxed);
            self.bus_output_sample(bus, block, sample + 1).store(
                if channels == 2 { right[frame] } else { 0.0 }.to_bits(),
                Ordering::Relaxed,
            );
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write_input(
        &self,
        sequence: u64,
        frames: usize,
        input: &[AtomicU32; BLOCK_SAMPLES],
        mirror_main_bus: bool,
        subspans: Option<&[protocol_v2::SubspanRecord]>,
    ) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for (sample, value) in input.iter().take(frames * CHANNELS).enumerate() {
            self.input_sample(block, sample)
                .store(value.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        if mirror_main_bus {
            let main_bus = self
                .main_bus_index(SandboxBusDirection::Input)
                .load(Ordering::Acquire);
            if main_bus < MAX_AUDIO_BUSES as u32 {
                for frame in 0..frames {
                    let sample = frame * CHANNELS;
                    self.bus_input_sample(main_bus as usize, block, sample)
                        .store(input[sample].load(Ordering::Relaxed), Ordering::Relaxed);
                    self.bus_input_sample(main_bus as usize, block, sample + 1)
                        .store(input[sample + 1].load(Ordering::Relaxed), Ordering::Relaxed);
                }
            }
        }
        self.input_frames().store(frames as u32, Ordering::Release);
        self.input_frame_count(block)
            .store(frames as u32, Ordering::Release);
        self.write_v2_input(sequence, frames, subspans);
        // The slot's events were queued before this call; tag them with their
        // generation before the sequence makes the block visible.
        self.input_generation(block)
            .store(sequence, Ordering::SeqCst);
        if !self.input_owner_cas(
            block,
            protocol_v2::SlotOwner::Reading,
            protocol_v2::SlotOwner::Ready,
        ) {
            return;
        }
        #[cfg(all(feature = "wake-latency-probe", unix))]
        self.atomic_u64(DOORBELL_BASE + 24)
            .store(probe_monotonic_ns(), Ordering::Relaxed);
        self.input_sequence().store(sequence, Ordering::Release);
        self.ring_audio_doorbell();
    }

    fn initialize_plain_parameter_domains(
        &self,
        parameters: &[SandboxParameterInfo],
    ) -> Result<(), SandboxError> {
        self.publish_domains(parameters, false)
    }
    fn publish_domains(
        &self,
        parameters: &[SandboxParameterInfo],
        clap: bool,
    ) -> Result<(), SandboxError> {
        if parameters.len() > AU_PARAMETER_DOMAIN_CAPACITY {
            return Err(SandboxError::SharedMemory(
                "plain parameter domain manifest capacity exceeded".to_owned(),
            ));
        }
        let mut domains: Vec<_> = parameters
            .iter()
            .map(|p| (p.id, p.min_plain, p.max_plain, p.automatable))
            .collect();
        domains.sort_unstable_by_key(|p| p.0);
        // Reject the whole manifest before touching the published table.
        for (index, &(id, min, max, _)) in domains.iter().enumerate() {
            if !min.is_finite()
                || !max.is_finite()
                || min > max
                || !(min as f32).is_finite()
                || !(max as f32).is_finite()
                || (index > 0 && domains[index - 1].0 == id)
            {
                return Err(SandboxError::SharedMemory(
                    "invalid plain parameter domain manifest".to_owned(),
                ));
            }
        }
        // A CLAP restart republishes the table while the parent keeps validating
        // values. `PARAMETER_DOMAIN_KIND` doubles as a sequence: zero means the
        // normalized domain, odd means a published table, and even means the single
        // writer is replacing it. Readers reject when it is even or has moved.
        let kind = self.atomic_u32(PARAMETER_DOMAIN_KIND);
        let mut writing = (kind.load(Ordering::SeqCst) | 1).wrapping_add(1);
        if writing == 0 {
            writing = 2;
        }
        kind.store(writing, Ordering::SeqCst);
        for (index, &(id, min, max, auto)) in domains.iter().enumerate() {
            let base = AU_PARAMETER_DOMAINS_BASE + index * 24;
            // CLAP only: use the reserved word of the existing 24-byte row.
            if clap {
                self.atomic_u32(base + 4)
                    .store(u32::from(auto), Ordering::SeqCst);
            }
            self.atomic_u32(base).store(id, Ordering::SeqCst);
            self.atomic_u64(base + 8)
                .store(min.to_bits(), Ordering::SeqCst);
            self.atomic_u64(base + 16)
                .store(max.to_bits(), Ordering::SeqCst);
        }
        self.atomic_u32(AU_PARAMETER_DOMAIN_COUNT)
            .store(domains.len() as u32, Ordering::SeqCst);
        kind.store(writing | 1, Ordering::SeqCst);
        Ok(())
    }

    fn parameter_value_is_valid(&self, parameter_id: u32, value: f64) -> bool {
        self.parameter_allowed(parameter_id, value, false)
    }
    fn parameter_allowed(&self, parameter_id: u32, value: f64, automation: bool) -> bool {
        if !value.is_finite() {
            return false;
        }
        let kind = self.atomic_u32(PARAMETER_DOMAIN_KIND);
        let published = kind.load(Ordering::SeqCst);
        if published != 0 {
            // Even: the child is replacing the table. Reject instead of waiting.
            if published & 1 == 0 || !(value as f32).is_finite() {
                return false;
            }
            let mut low = 0;
            let mut high = self
                .atomic_u32(AU_PARAMETER_DOMAIN_COUNT)
                .load(Ordering::SeqCst) as usize;
            if high > AU_PARAMETER_DOMAIN_CAPACITY {
                return false;
            }
            let mut valid = false;
            while low < high {
                let mid = low + (high - low) / 2;
                let base = AU_PARAMETER_DOMAINS_BASE + mid * 24;
                let id = self.atomic_u32(base).load(Ordering::SeqCst);
                if id < parameter_id {
                    low = mid + 1;
                } else if id > parameter_id {
                    high = mid;
                } else {
                    let min = f64::from_bits(self.atomic_u64(base + 8).load(Ordering::SeqCst));
                    let max = f64::from_bits(self.atomic_u64(base + 16).load(Ordering::SeqCst));
                    valid = (!automation || self.atomic_u32(base + 4).load(Ordering::SeqCst) == 1)
                        && min.is_finite()
                        && max.is_finite()
                        && min <= value
                        && value <= max;
                    break;
                }
            }
            // A table replaced during the search may have mixed old and new rows.
            return valid && kind.load(Ordering::SeqCst) == published;
        }
        (0.0..=1.0).contains(&value)
            || (parameter_id == MIDI_PROBE_STALL_PARAMETER && (0.0..=400.0).contains(&value))
    }

    fn write_v2_input(
        &self,
        sequence: u64,
        frames: usize,
        subspans: Option<&[protocol_v2::SubspanRecord]>,
    ) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let mut bus_count = 0_u32;
        for bus in 0..MAX_AUDIO_BUSES {
            let descriptor = bus_descriptor_offset(SandboxBusDirection::Input, bus);
            if self.atomic_u32(descriptor + 12).load(Ordering::Acquire) == 0 {
                continue;
            }
            let channels = self.atomic_u32(descriptor + 8).load(Ordering::Acquire);
            if !(channels == 1 || channels == 2) {
                continue;
            }
            let audio_offset = v2_bus_audio_offset(block, false, bus);
            let record = protocol_v2::BusRecord {
                bus_id: bus as u32,
                channels,
                capacity_frames: frames as u32,
                format: 1,
                audio_offset: audio_offset as u64,
                channel_stride_bytes: (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32,
                flags: 1,
            }
            .encode();
            self.write_v2_bytes(v2_bus_record_offset(block, false, bus), &record);
            for frame in 0..frames {
                let sample = frame * MAX_BUS_CHANNELS;
                self.write_v2_f32(
                    audio_offset + frame * 4,
                    f32::from_bits(
                        self.bus_input_sample(bus, block, sample)
                            .load(Ordering::Relaxed),
                    ),
                );
                if channels == 2 {
                    self.write_v2_f32(
                        audio_offset + V2_BUS_AUDIO_BYTES / 2 + frame * 4,
                        f32::from_bits(
                            self.bus_input_sample(bus, block, sample + 1)
                                .load(Ordering::Relaxed),
                        ),
                    );
                }
            }
            bus_count += 1;
        }
        let params = self
            .param_event_count(block)
            .load(Ordering::Acquire)
            .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
        let notes = self
            .note_event_count(block)
            .load(Ordering::Acquire)
            .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
        let mut event_count = 0_u32;
        let extra_base = v2_event_extra_offset(block);
        for index in 0..params {
            let offset = self
                .param_event_offset(block, index)
                .load(Ordering::Acquire);
            let value =
                f64::from_bits(self.param_event_value(block, index).load(Ordering::Acquire));
            let parameter_id = self.param_event_id(block, index).load(Ordering::Acquire);
            let valid_value = self.parameter_value_is_valid(parameter_id, value);
            if offset < 0 || offset as usize >= frames || !valid_value {
                continue;
            }
            let event = protocol_v2::EventRecord {
                sample_offset: offset as u32,
                kind: protocol_v2::EVENT_PARAMETER_POINT,
                port_id: 0,
                key: parameter_id,
                value_bits: value.to_bits(),
                extra_offset: 0,
                extra_bytes: 0,
                producer_sequence: index as u64,
            }
            .encode();
            self.write_v2_bytes(v2_event_record_offset(block, event_count as usize), &event);
            event_count += 1;
        }
        for index in 0..notes {
            let offset = self.note_event_offset(block, index).load(Ordering::Acquire);
            if offset as usize >= frames {
                continue;
            }
            let flags = self.note_event_flags(block, index).load(Ordering::Acquire);
            let extra = [
                ((flags >> 8) & 0xff) as u8,
                self.note_event_key(block, index).load(Ordering::Acquire) as u8,
                (flags & 0xff) as u8,
            ];
            let extra_offset = index * 4;
            self.write_v2_bytes(extra_base + extra_offset, &extra);
            let event = protocol_v2::EventRecord {
                sample_offset: offset,
                kind: protocol_v2::EVENT_MIDI1_CHANNEL_MESSAGE,
                port_id: 0,
                key: 0,
                value_bits: 0,
                extra_offset: extra_offset as u32,
                extra_bytes: 3,
                producer_sequence: (params + index) as u64,
            }
            .encode();
            self.write_v2_bytes(v2_event_record_offset(block, event_count as usize), &event);
            event_count += 1;
        }
        let stream_epoch = self.input_stream_epoch(block).load(Ordering::Acquire);
        let render_start = self.input_render_start(block).load(Ordering::Acquire);
        let transport_epoch = self
            .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
            .load(Ordering::Acquire);
        let plan_revision = self
            .atomic_u64(INPUT_PLAN_REVISION_BASE + block * 8)
            .load(Ordering::Acquire);
        let state_epoch = self
            .atomic_u64(INPUT_STATE_EPOCH_BASE + block * 8)
            .load(Ordering::Acquire);
        let delivery = self
            .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
            .load(Ordering::Acquire);
        let header = protocol_v2::Header {
            request_id: sequence,
            session_id: self.session_id,
            stream_epoch,
            transport_epoch,
            plan_revision,
            state_epoch,
            input_render_start: render_start,
            delivery_render_start: delivery,
            frames: frames as u32,
            bus_count,
            event_count,
            subspan_count: subspans.map_or(1, |records| records.len() as u32),
            payload_bytes: (bus_count as usize * frames * 4 * 2) as u32,
            // Keep the recovery request sticky until a reader owns and validates
            // a packet carrying it. Clearing at publication loses it whenever
            // the child skips that packet while catching up.
            flags: if self.input_release_all_pending().load(Ordering::Acquire) != 0 {
                1
            } else {
                0
            },
            status: 0,
            layout_id: 1,
        }
        .encode();
        // Ownership is live at bytes 0..4; encode only immutable metadata.
        let header_offset = v2_header_offset(block);
        self.write_v2_bytes(header_offset + 4, &[0; 124]);
        self.write_v2_bytes(header_offset + 128, &header[128..]);
        let default_record;
        let records = if let Some(records) = subspans {
            records
        } else {
            let info = self.try_read_transport_info(block).unwrap_or_default();
            default_record = protocol_v2::SubspanRecord {
                frame_offset: 0,
                frames: frames as u32,
                content_start: info.project_time_samples,
                loop_iteration: 0,
                beat_f64_bits: info.project_time_music.to_bits(),
                tempo_f64_bits: info.tempo.to_bits(),
                signature_numerator: info.time_sig_numerator.max(0) as u32,
                signature_denominator: info.time_sig_denominator.max(0) as u32,
                transport_flags: info.flags,
                context_validity: 1,
            };
            std::slice::from_ref(&default_record)
        };
        for (index, record) in records.iter().enumerate() {
            self.write_v2_bytes(v2_subspan_record_offset(block, index), &record.encode());
        }
    }

    fn write_v2_bytes(&self, offset: usize, bytes: &[u8]) {
        debug_assert!(
            offset
                .checked_add(bytes.len())
                .is_some_and(|end| end <= MAPPED_LEN)
        );
        // SAFETY: all offsets are computed from compile-time capacities, and the
        // current slot is exclusively owned by its producer while these bytes are written.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.mmap.as_ptr().add(offset).cast_mut(),
                bytes.len(),
            );
        }
    }

    fn read_v2_f32(&self, offset: usize) -> f32 {
        let bytes = &self.mmap[offset..offset + 4];
        f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    fn write_v2_f32(&self, offset: usize, value: f32) {
        self.write_v2_bytes(offset, &value.to_le_bytes());
    }

    /// Invalidates the input event slot that `sequence` will reuse and empties it.
    ///
    /// The generation is cleared before the counts so a child still copying the
    /// previous generation of this slot fails its post-copy validation.
    fn reset_input_slot(&self, sequence: u64) -> bool {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if !self.input_owner_cas(
            block,
            protocol_v2::SlotOwner::Empty,
            protocol_v2::SlotOwner::Writing,
        ) {
            return false;
        }
        self.clear_input_slot_events(block);
        self.input_owner_store(block, protocol_v2::SlotOwner::Empty);
        true
    }

    /// The caller owns `block`.
    fn clear_input_slot_events(&self, block: usize) {
        self.input_generation(block).store(0, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        self.param_event_count(block).store(0, Ordering::SeqCst);
        self.parameter_origins(block).store(0, Ordering::SeqCst);
        self.note_event_count(block).store(0, Ordering::SeqCst);
    }

    /// Empties the slot after the one being published, unless a child is reading it.
    ///
    /// After an epoch reset a VST3 child briefly owns each retired slot to recover
    /// its note releases. That input was already dropped, so it must not cost the
    /// current block too: [`Self::reserve_event_staging_slot`] empties the slot later.
    fn prepare_following_input_slot(&self, sequence: u64) -> bool {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        self.reset_input_slot(sequence)
            || (self.input_owner_load(block) == protocol_v2::SlotOwner::Reading as u32
                && self.input_generation(block).load(Ordering::SeqCst)
                    <= self.retired_input_sequence().load(Ordering::Acquire))
            // The child may have finished between the two checks.
            || self.reset_input_slot(sequence)
    }

    /// Copies the events of exactly input generation `sequence` into fixed buffers.
    ///
    /// Returns `None` when the slot no longer (or not yet) holds that generation,
    /// including when the host started reusing it during the copy. Lock-free,
    /// allocation-free and bounded by `MAX_BLOCK_PARAM_EVENTS` per kind.
    fn read_input_events(
        &self,
        sequence: u64,
        notes: &mut [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
        params: &mut [InputParamEvent; MAX_BLOCK_PARAM_EVENTS],
    ) -> Option<(usize, usize, bool)> {
        self.read_input_events_allow_retired(sequence, notes, params, cfg!(test), true)
    }

    fn read_input_events_allow_retired(
        &self,
        sequence: u64,
        notes: &mut [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
        params: &mut [InputParamEvent; MAX_BLOCK_PARAM_EVENTS],
        recover_retired: bool,
        current_owned: bool,
    ) -> Option<(usize, usize, bool)> {
        if sequence == 0 {
            return None;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        // Owning a slot the host already emptied or reused could only cost the host
        // its next block. The check is repeated below, once the slot is owned.
        if self.input_generation(block).load(Ordering::SeqCst) != sequence {
            return None;
        }
        let mut was_ready = false;
        let acquired = match self.input_owner_load(block) {
            owner if owner == protocol_v2::SlotOwner::Reading as u32 && current_owned => false,
            owner
                if owner == protocol_v2::SlotOwner::Empty as u32
                    && recover_retired
                    && (cfg!(test)
                        || sequence <= self.retired_input_sequence().load(Ordering::Acquire)) =>
            {
                if !self.input_owner_cas(
                    block,
                    protocol_v2::SlotOwner::Empty,
                    protocol_v2::SlotOwner::Reading,
                ) {
                    return None;
                }
                true
            }
            owner if owner == protocol_v2::SlotOwner::Ready as u32 => {
                if !self.input_owner_cas(
                    block,
                    protocol_v2::SlotOwner::Ready,
                    protocol_v2::SlotOwner::Reading,
                ) {
                    return None;
                }
                was_ready = true;
                true
            }
            _ => return None,
        };
        let result = (|| {
            if self.input_generation(block).load(Ordering::SeqCst) != sequence {
                return None;
            }
            let header = protocol_v2::Header::decode(
                &self.mmap[v2_header_offset(block)..v2_header_offset(block) + V2_HEADER_BYTES],
            )
            .ok()?;
            if header.layout_id != 1
                || header.bus_count > MAX_AUDIO_BUSES as u32
                || header.payload_bytes as usize > V2_AUDIO_SLOT_BYTES / 2
                || header.request_id != sequence
                || header.session_id != self.session_id
                || header.frames == 0
                || header.frames as usize > MAX_SANDBOX_BLOCK_FRAMES
                || header.event_count as usize > V2_EVENT_CAPACITY
                || header.flags & !1 != 0
                || header.status != 0
                || header.subspan_count == 0
                || header.subspan_count as usize > V2_SUBSPAN_CAPACITY
            {
                return None;
            }
            let spans = self.read_v2_subspans(block, header.subspan_count, header.frames)?;
            if !valid_subspan_packet(
                header.frames as usize,
                &spans[..header.subspan_count as usize],
            ) {
                return None;
            }
            let mut param_count = 0;
            let mut note_count = 0;
            for index in 0..header.event_count as usize {
                let offset = v2_event_record_offset(block, index);
                let event =
                    protocol_v2::EventRecord::decode(&self.mmap[offset..offset + 40]).ok()?;
                if event
                    .validate(header.frames, V2_EVENT_EXTRA_BYTES as u32)
                    .is_err()
                {
                    return None;
                }
                match event.kind {
                    protocol_v2::EVENT_PARAMETER_POINT
                        if event.extra_bytes == 0 && param_count < params.len() =>
                    {
                        let value = f64::from_bits(event.value_bits);
                        let valid_value = self.parameter_value_is_valid(event.key, value);
                        if !valid_value {
                            return None;
                        }
                        params[param_count] = InputParamEvent {
                            parameter_id: event.key,
                            sample_offset: event.sample_offset as i32,
                            value,
                        };
                        param_count += 1;
                    }
                    protocol_v2::EVENT_MIDI1_CHANNEL_MESSAGE
                        if event.extra_bytes == 3 && note_count < notes.len() =>
                    {
                        let extra = v2_event_extra_offset(block) + event.extra_offset as usize;
                        let data = [self.mmap[extra], self.mmap[extra + 1], self.mmap[extra + 2]];
                        if data[0] & 0x80 == 0 || data[0] & 0x70 == 0x70 {
                            return None;
                        }
                        notes[note_count] = SandboxMidiEvent {
                            sample_offset: event.sample_offset,
                            data,
                        };
                        note_count += 1;
                    }
                    _ => return None,
                }
            }
            fence(Ordering::SeqCst);
            if self.input_generation(block).load(Ordering::SeqCst) != sequence {
                return None;
            }
            let release_all = header.flags & 1 != 0;
            if release_all {
                self.input_release_all_pending().store(0, Ordering::Release);
            }
            Some((note_count, param_count, release_all))
        })();
        if acquired {
            // The host may have published a newer block here since `sequence` was
            // retired. Emptying the slot would drop that block unrendered.
            if was_ready && self.input_generation(block).load(Ordering::SeqCst) != sequence {
                self.input_owner_store(block, protocol_v2::SlotOwner::Ready);
            } else {
                self.end_input_read(sequence);
            }
        }
        result
    }

    fn input_generation(&self, block: usize) -> &AtomicU64 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u64(INPUT_GENERATION_BASE + block * std::mem::size_of::<AtomicU64>())
    }

    fn read_v2_subspans(
        &self,
        block: usize,
        count: u32,
        frames: u32,
    ) -> Option<[protocol_v2::SubspanRecord; V2_SUBSPAN_CAPACITY]> {
        if count == 0 || count as usize > V2_SUBSPAN_CAPACITY {
            return None;
        }
        let mut records = [protocol_v2::SubspanRecord {
            frame_offset: 0,
            frames: 0,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0,
            tempo_f64_bits: 0,
            signature_numerator: 0,
            signature_denominator: 0,
            transport_flags: 0,
            context_validity: 0,
        }; V2_SUBSPAN_CAPACITY];
        for (index, record) in records.iter_mut().take(count as usize).enumerate() {
            let offset = v2_subspan_record_offset(block, index);
            *record = protocol_v2::SubspanRecord::decode(
                &self.mmap[offset..offset + V2_SUBSPAN_RECORD_BYTES],
            )
            .ok()?;
        }
        valid_subspan_packet(frames as usize, &records[..count as usize]).then_some(records)
    }

    fn input_subspans(
        &self,
        sequence: u64,
        frames: usize,
    ) -> Option<[protocol_v2::SubspanRecord; V2_SUBSPAN_CAPACITY]> {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let offset = v2_header_offset(block);
        let header =
            protocol_v2::Header::decode(&self.mmap[offset..offset + V2_HEADER_BYTES]).ok()?;
        (header.request_id == sequence && header.frames as usize == frames)
            .then(|| self.read_v2_subspans(block, header.subspan_count, header.frames))?
    }

    fn input_stream_epoch(&self, block: usize) -> &AtomicU64 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u64(INPUT_STREAM_EPOCH_BASE + block * std::mem::size_of::<AtomicU64>())
    }

    fn input_render_start(&self, block: usize) -> &AtomicU64 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u64(INPUT_RENDER_START_BASE + block * std::mem::size_of::<AtomicU64>())
    }

    fn owner_stream_epoch(&self, block: usize, sequence: u64) -> u64 {
        let value = self.input_stream_epoch(block).load(Ordering::Acquire);
        let _ = sequence;
        value
    }

    fn owner_render_start(&self, block: usize, sequence: u64) -> u64 {
        let value = self.input_render_start(block).load(Ordering::Acquire);
        let _ = sequence;
        value
    }

    fn input_event_stat(&self, stat: usize) -> &AtomicU64 {
        assert!(stat < INPUT_EVENT_STAT_COUNT);
        self.atomic_u64(INPUT_EVENT_STATS_BASE + stat * std::mem::size_of::<AtomicU64>())
    }

    fn input_release_all_pending(&self) -> &AtomicU32 {
        self.atomic_u32(INPUT_RELEASE_ALL_PENDING)
    }

    fn record_dropped_input_submission(&self) {
        self.input_event_stat(INPUT_STAT_LOST_BLOCKS)
            .fetch_add(1, Ordering::Relaxed);
        self.input_release_all_pending().store(1, Ordering::Release);
    }

    fn record_input_event_stats(&self, stats: InputCollectStats) {
        for (stat, value) in [
            (INPUT_STAT_RECOVERED_BLOCKS, stats.recovered_blocks),
            (INPUT_STAT_LOST_BLOCKS, stats.lost_blocks),
            (INPUT_STAT_DROPPED_EVENTS, stats.dropped_events),
        ] {
            if value != 0 {
                self.input_event_stat(stat)
                    .fetch_add(value, Ordering::Relaxed);
            }
        }
    }

    /// Publishes a completed output payload after every output bus is stored.
    fn publish_output_block(&self, sequence: u64) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if self.output_owner_load(block) != protocol_v2::SlotOwner::Writing as u32 {
            return;
        }
        let render_start = self.input_render_start(block).load(Ordering::Acquire);
        let frames = u64::from(self.input_frame_count(block).load(Ordering::Acquire));
        let stream = self.input_stream_epoch(block).load(Ordering::Acquire);
        let transport = self
            .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
            .load(Ordering::Acquire);
        let state = self
            .atomic_u64(INPUT_STATE_EPOCH_BASE + block * 8)
            .load(Ordering::Acquire);
        let previous_stream = self.producer_stream_epoch.load(Ordering::Acquire);
        let previous_transport = self.producer_transport_epoch.load(Ordering::Acquire);
        let previous_state = self.producer_state_epoch.load(Ordering::Acquire);
        if self.producer_initialized.load(Ordering::Acquire) {
            let previous_sequence = self.producer_last_sequence.load(Ordering::Acquire);
            let previous_render_end = self.producer_last_render_end.load(Ordering::Acquire);
            if stream != previous_stream
                || transport != previous_transport
                || state != previous_state
                || sequence != previous_sequence.saturating_add(1)
                || render_start != previous_render_end
            {
                self.producer_gap.store(true, Ordering::Release);
            }
        } else {
            if self
                .producer_rebase_authorized
                .swap(false, Ordering::AcqRel)
            {
                self.producer_gap.store(false, Ordering::Release);
            } else if sequence > 1 {
                self.producer_gap.store(true, Ordering::Release);
            }
            self.producer_initialized.store(true, Ordering::Release);
        }
        self.producer_stream_epoch.store(stream, Ordering::Release);
        self.producer_transport_epoch
            .store(transport, Ordering::Release);
        self.producer_state_epoch.store(state, Ordering::Release);
        self.producer_last_sequence
            .store(sequence, Ordering::Release);
        self.producer_last_render_end
            .store(render_start.saturating_add(frames), Ordering::Release);
        if self.producer_gap.load(Ordering::Acquire)
            && let Ok(mut header) = self.read_output_header(block)
        {
            header.status = 2; // Audio IPC v2 InputGap.
            let encoded = header.encode();
            let offset = output_header_offset(block);
            // SAFETY: producer owns Writing until the following release store.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    encoded.as_ptr().add(4),
                    self.mmap.as_ptr().add(offset + 4).cast_mut(),
                    protocol_v2::HEADER_BYTES - 4,
                );
            }
        }
        self.output_block_sequence(block)
            .store(sequence, Ordering::SeqCst);
        self.output_owner_store(block, protocol_v2::SlotOwner::Ready);
        self.end_input_read(sequence);
        self.output_sequence().store(sequence, Ordering::Release);
    }

    /// Reserves an empty output slot before the processor advances state.
    fn begin_output_block(&self, sequence: u64) -> bool {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if self.output_owner_cas(
            block,
            protocol_v2::SlotOwner::Empty,
            protocol_v2::SlotOwner::Writing,
        ) {
            self.output_block_sequence(block)
                .store(0, Ordering::Relaxed);
            self.write_output_header(block, sequence);
            if !self.begin_input_read(sequence) {
                self.abort_output_block(sequence);
                return false;
            }
            return true;
        }
        // A late result may still be Ready when this ring index wraps. Reclaim
        // only after acquiring reader ownership; never overwrite Writing.
        if !self.output_owner_cas(
            block,
            protocol_v2::SlotOwner::Ready,
            protocol_v2::SlotOwner::Reading,
        ) {
            return false;
        }
        if self.output_block_sequence(block).load(Ordering::SeqCst) == sequence {
            self.output_owner_store(block, protocol_v2::SlotOwner::Ready);
            return false;
        }
        self.output_owner_store(block, protocol_v2::SlotOwner::Empty);
        if !self.output_owner_cas(
            block,
            protocol_v2::SlotOwner::Empty,
            protocol_v2::SlotOwner::Writing,
        ) {
            return false;
        }
        self.output_block_sequence(block)
            .store(0, Ordering::Relaxed);
        // Freeze all request metadata before the processor reads input. A later
        // input-ring reuse cannot relabel a result that is already in flight.
        self.write_output_header(block, sequence);
        if !self.begin_input_read(sequence) {
            self.abort_output_block(sequence);
            return false;
        }
        true
    }

    /// Whether this exact generation, rather than a stale ring-slot reuse, exists.
    fn has_output_block(&self, sequence: u64) -> bool {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        self.output_owner_load(block) == protocol_v2::SlotOwner::Ready as u32
            && self.output_block_sequence(block).load(Ordering::SeqCst) == sequence
    }

    /// Host-side draining of completed results that missed their delivery turn.
    /// Each reclaim first obtains Reading ownership and leaves Writing slots alone.
    fn reclaim_late_output_blocks(&self, expected_sequence: u64) {
        for block in 0..SANDBOX_RING_BLOCKS {
            if !self.output_owner_cas(
                block,
                protocol_v2::SlotOwner::Ready,
                protocol_v2::SlotOwner::Reading,
            ) {
                continue;
            }
            let late = self.read_output_header(block).is_ok_and(|header| {
                header.session_id == self.session_id && header.request_id < expected_sequence
            });
            self.output_owner_store(
                block,
                if late {
                    protocol_v2::SlotOwner::Empty
                } else {
                    protocol_v2::SlotOwner::Ready
                },
            );
        }
    }

    /// Acquires exclusive read ownership of a ready output generation.
    fn begin_output_read(&self, sequence: u64) -> bool {
        if !self.acquire_output_read(sequence) {
            return false;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let valid_header = self
            .read_output_header(block)
            .is_ok_and(|header| valid_output_header(&header, sequence, self.session_id));
        if !valid_header {
            self.end_output_read(sequence);
            return false;
        }
        true
    }

    /// Acquires the exact final receipt without validating its content so the
    /// activation barrier can classify any malformed completed receipt as unsafe.
    fn begin_output_read_for_quiesce(&self, sequence: u64) -> bool {
        self.acquire_output_read(sequence)
    }

    fn acquire_output_read(&self, sequence: u64) -> bool {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if !self.output_owner_cas(
            block,
            protocol_v2::SlotOwner::Ready,
            protocol_v2::SlotOwner::Reading,
        ) {
            return false;
        }
        if self.output_block_sequence(block).load(Ordering::SeqCst) != sequence {
            self.output_owner_store(block, protocol_v2::SlotOwner::Empty);
            return false;
        }
        true
    }

    /// Releases a read-owned generation after copying its payload.
    fn end_output_read(&self, sequence: u64) {
        self.output_owner_store(
            sequence as usize % SANDBOX_RING_BLOCKS,
            protocol_v2::SlotOwner::Empty,
        );
    }

    /// Abandons a reserved output slot when the block cannot be processed.
    fn abort_output_block(&self, sequence: u64) {
        let _ = self.output_owner_cas(
            sequence as usize % SANDBOX_RING_BLOCKS,
            protocol_v2::SlotOwner::Writing,
            protocol_v2::SlotOwner::Empty,
        );
        self.end_input_read(sequence);
    }

    /// Abandons `sequence` because its timeline epoch requires a processor reset.
    /// The caller owns its input Reading state. The reset retires this block, so
    /// recovery never replays its parameter controls and capture must refuse them.
    fn abort_output_block_for_epoch_reset(&self, sequence: u64) {
        self.mark_retired_parameter_controls(sequence as usize % SANDBOX_RING_BLOCKS);
        self.abort_output_block(sequence);
    }

    fn output_owner_ptr(&self, block: usize) -> *mut u32 {
        debug_assert!(block < SANDBOX_RING_BLOCKS);
        // SAFETY: header starts are 128-byte aligned in a live, page-aligned
        // mapping; the first four bytes are plain aligned storage owned by C++.
        unsafe {
            self.mmap
                .as_ptr()
                .add(output_header_offset(block))
                .cast_mut()
                .cast()
        }
    }

    fn input_owner_ptr(&self, block: usize) -> *mut u32 {
        debug_assert!(block < SANDBOX_RING_BLOCKS);
        // SAFETY: the schema header owner word is aligned and lives within the
        // shared mapping for the lifetime of this transport.
        unsafe {
            self.mmap
                .as_ptr()
                .add(v2_header_offset(block))
                .cast_mut()
                .cast()
        }
    }

    fn input_owner_load(&self, block: usize) -> u32 {
        // SAFETY: pointer addresses one aligned owner word in the live mapping.
        unsafe { float_audio_ipc_v2_owner_load(self.input_owner_ptr(block)) }
    }

    fn input_owner_cas(
        &self,
        block: usize,
        from: protocol_v2::SlotOwner,
        to: protocol_v2::SlotOwner,
    ) -> bool {
        // SAFETY: pointer addresses one aligned owner word in the live mapping.
        unsafe { float_audio_ipc_v2_owner_cas(self.input_owner_ptr(block), from as u32, to as u32) }
    }

    fn input_owner_store(&self, block: usize, owner: protocol_v2::SlotOwner) {
        // SAFETY: pointer addresses one aligned owner word in the live mapping.
        unsafe { float_audio_ipc_v2_owner_store(self.input_owner_ptr(block), owner as u32) }
    }

    #[cfg(test)]
    fn reserve_input_slot(&self, sequence: u64) -> bool {
        self.input_owner_cas(
            sequence as usize % SANDBOX_RING_BLOCKS,
            protocol_v2::SlotOwner::Empty,
            protocol_v2::SlotOwner::Writing,
        )
    }

    // Called only by the serialized offline owner. Writing is the unpublished
    // next slot; do not touch a slot the child owns or that already went out.
    fn discard_staged_offline_midi(&self, sequence: u64) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if self.input_owner_load(block) != protocol_v2::SlotOwner::Writing as u32 {
            return;
        }
        // Notes and controllers are rebuilt from the new timeline.
        self.note_event_count(block).store(0, Ordering::Release);
    }

    fn reserve_event_staging_slot(&self, sequence: u64) -> bool {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        match self.input_owner_load(block) {
            owner if owner == protocol_v2::SlotOwner::Writing as u32 => true,
            // `prepare_following_input_slot` left this slot to a child that was still
            // reading it. Nobody may stage into it before the old events are gone.
            owner
                if owner == protocol_v2::SlotOwner::Empty as u32
                    && self.input_generation(block).load(Ordering::SeqCst) != 0 =>
            {
                if !self.input_owner_cas(
                    block,
                    protocol_v2::SlotOwner::Empty,
                    protocol_v2::SlotOwner::Reading,
                ) {
                    return false;
                }
                self.clear_input_slot_events(block);
                self.input_owner_store(block, protocol_v2::SlotOwner::Writing);
                true
            }
            owner if owner == protocol_v2::SlotOwner::Empty as u32 => self.input_owner_cas(
                block,
                protocol_v2::SlotOwner::Empty,
                protocol_v2::SlotOwner::Writing,
            ),
            _ => false,
        }
    }

    fn abort_input_write(&self, sequence: u64) {
        let _ = self.input_owner_cas(
            sequence as usize % SANDBOX_RING_BLOCKS,
            protocol_v2::SlotOwner::Reading,
            protocol_v2::SlotOwner::Empty,
        );
    }

    fn begin_input_read(&self, sequence: u64) -> bool {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if !self.input_owner_cas(
            block,
            protocol_v2::SlotOwner::Ready,
            protocol_v2::SlotOwner::Reading,
        ) {
            return false;
        }
        let header = protocol_v2::Header::decode(
            &self.mmap[v2_header_offset(block)..v2_header_offset(block) + V2_HEADER_BYTES],
        );
        let valid_header = header.as_ref().is_ok_and(|header| {
            header.layout_id == 1
                && header.payload_bytes as usize <= V2_AUDIO_SLOT_BYTES / 2
                && header.request_id == sequence
                && header.session_id == self.session_id
                && header.frames > 0
                && header.frames as usize <= MAX_SANDBOX_BLOCK_FRAMES
                && header.event_count as usize <= V2_EVENT_CAPACITY
                && header.bus_count <= MAX_AUDIO_BUSES as u32
                && header.stream_epoch != 0
                && header.flags & !1 == 0
                && header.status == 0
                && valid_header_delivery(header)
                && header.subspan_count > 0
                && header.subspan_count as usize <= V2_SUBSPAN_CAPACITY
        });
        if self.input_generation(block).load(Ordering::SeqCst) != sequence || !valid_header {
            self.input_owner_store(block, protocol_v2::SlotOwner::Empty);
            return false;
        }
        let Ok(header) = header else {
            self.input_owner_store(block, protocol_v2::SlotOwner::Empty);
            return false;
        };
        if self
            .read_v2_subspans(block, header.subspan_count, header.frames)
            .is_none()
        {
            self.input_owner_store(block, protocol_v2::SlotOwner::Empty);
            return false;
        }
        true
    }

    fn end_input_read(&self, sequence: u64) {
        let _ = self.input_owner_cas(
            sequence as usize % SANDBOX_RING_BLOCKS,
            protocol_v2::SlotOwner::Reading,
            protocol_v2::SlotOwner::Empty,
        );
    }

    fn output_owner_load(&self, block: usize) -> u32 {
        // SAFETY: pointer addresses the aligned owner word in a live mapping.
        unsafe { float_audio_ipc_v2_owner_load(self.output_owner_ptr(block)) }
    }

    fn output_owner_cas(
        &self,
        block: usize,
        from: protocol_v2::SlotOwner,
        to: protocol_v2::SlotOwner,
    ) -> bool {
        // SAFETY: pointer addresses the aligned owner word in a live mapping.
        unsafe {
            float_audio_ipc_v2_owner_cas(self.output_owner_ptr(block), from as u32, to as u32)
        }
    }

    fn output_owner_store(&self, block: usize, owner: protocol_v2::SlotOwner) {
        // SAFETY: pointer addresses the aligned owner word in a live mapping.
        unsafe { float_audio_ipc_v2_owner_store(self.output_owner_ptr(block), owner as u32) }
    }

    fn write_output_header(&self, block: usize, sequence: u64) {
        // Profile-one metadata labels the planar output payload. Compatibility
        // staging buffers are local conversion sources, never the peer payload.
        let frames = self.input_frame_count(block).load(Ordering::Acquire);
        let render_start = self.owner_render_start(block, sequence);
        let header = protocol_v2::Header {
            request_id: sequence,
            session_id: self.session_id,
            stream_epoch: self.owner_stream_epoch(block, sequence),
            transport_epoch: self
                .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
                .load(Ordering::Acquire),
            plan_revision: self
                .atomic_u64(INPUT_PLAN_REVISION_BASE + block * 8)
                .load(Ordering::Acquire),
            state_epoch: self
                .atomic_u64(INPUT_STATE_EPOCH_BASE + block * 8)
                .load(Ordering::Acquire),
            input_render_start: render_start,
            delivery_render_start: {
                let captured = self
                    .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
                    .load(Ordering::Acquire);
                if captured == 0 {
                    render_start.saturating_add(
                        u64::from(frames) * u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS),
                    )
                } else {
                    captured
                }
            },
            frames,
            bus_count: self.bus_output_count().load(Ordering::Acquire),
            // Generated MIDI/event routing is explicitly unsupported. Input
            // events are consumed by the processor, never echoed as outputs.
            event_count: 0,
            subspan_count: protocol_v2::Header::decode(
                &self.mmap[v2_header_offset(block)..v2_header_offset(block) + V2_HEADER_BYTES],
            )
            .map_or(1, |input| input.subspan_count),
            payload_bytes: frames.saturating_mul((CHANNELS * 4) as u32),
            flags: 0,
            status: 0,
            layout_id: 1,
        }
        .encode();
        let offset = output_header_offset(block);
        // SAFETY: `offset` is within MAPPED_LEN; this producer owns Writing, and
        // the owner word at bytes 0..4 is deliberately excluded from both writes.
        unsafe {
            let target = self.mmap.as_ptr().add(offset + 4).cast_mut();
            std::ptr::write_bytes(target, 0, 124);
            std::ptr::copy_nonoverlapping(header.as_ptr().add(128), target.add(124), 128);
        }
    }

    fn read_output_header(
        &self,
        block: usize,
    ) -> Result<protocol_v2::Header, protocol_v2::IpcError> {
        let offset = output_header_offset(block);
        protocol_v2::Header::decode(&self.mmap[offset..offset + protocol_v2::HEADER_BYTES])
    }

    fn write_legacy_output_from_bus(
        &self,
        sequence: u64,
        frames: usize,
        left: &[f32],
        right: &[f32],
    ) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for (frame, left_sample) in left.iter().enumerate().take(frames) {
            self.output_sample(block, frame * CHANNELS)
                .store(left_sample.to_bits(), Ordering::Relaxed);
            self.output_sample(block, frame * CHANNELS + 1).store(
                right.get(frame).copied().unwrap_or(0.0).to_bits(),
                Ordering::Relaxed,
            );
        }
    }

    fn mirror_legacy_output_to_bus(&self, sequence: u64, frames: usize, bus: usize) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let descriptor = bus_descriptor_offset(SandboxBusDirection::Output, bus);
        let channels = self
            .atomic_u32(descriptor + 8)
            .load(Ordering::Acquire)
            .clamp(1, 2);
        let base = v2_bus_audio_offset(block, true, bus);
        let record = protocol_v2::BusRecord {
            bus_id: bus as u32,
            channels,
            capacity_frames: frames as u32,
            format: 1,
            audio_offset: base as u64,
            channel_stride_bytes: (MAX_SANDBOX_BLOCK_FRAMES * 4) as u32,
            flags: 2,
        }
        .encode();
        self.write_v2_bytes(v2_bus_record_offset(block, true, bus), &record);
        for frame in 0..frames {
            let sample = frame * CHANNELS;
            let left = f32::from_bits(self.output_sample(block, sample).load(Ordering::Acquire));
            let right = f32::from_bits(
                self.output_sample(block, sample + 1)
                    .load(Ordering::Acquire),
            );
            self.write_v2_f32(base + frame * 4, left);
            if channels == 2 {
                self.write_v2_f32(base + V2_BUS_AUDIO_BYTES / 2 + frame * 4, right);
            }
            self.bus_output_sample(bus, block, sample)
                .store(left.to_bits(), Ordering::Relaxed);
            self.bus_output_sample(bus, block, sample + 1)
                .store(right.to_bits(), Ordering::Relaxed);
        }
    }

    fn read_output(
        &self,
        sequence: u64,
        frames: usize,
        output: &[AtomicU32; BLOCK_SAMPLES],
        allow_input_gap: bool,
    ) -> bool {
        if !self.begin_output_read(sequence) {
            return false;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let header_is_admissible = self.read_output_header(block).is_ok_and(|header| {
            valid_output_header(&header, sequence, self.session_id)
                && (header.status == 0 || (allow_input_gap && header.status == 2))
        });
        if !header_is_admissible {
            self.end_output_read(sequence);
            return false;
        }
        let record_offset = v2_bus_record_offset(block, true, 0);
        let record = protocol_v2::BusRecord::decode(&self.mmap[record_offset..record_offset + 32]);
        let Ok(record) = record else {
            self.end_output_read(sequence);
            return false;
        };
        if record.bus_id != 0
            || record.channels != 2
            || record.capacity_frames < frames as u32
            || record.format != 1
            || record.flags != 2
            || record.audio_offset != v2_bus_audio_offset(block, true, 0) as u64
        {
            self.end_output_read(sequence);
            return false;
        }
        let base = record.audio_offset as usize;
        for frame in 0..frames {
            output[frame * 2].store(
                self.read_v2_f32(base + frame * 4).to_bits(),
                Ordering::Release,
            );
            output[frame * 2 + 1].store(
                self.read_v2_f32(base + V2_BUS_AUDIO_BYTES / 2 + frame * 4)
                    .to_bits(),
                Ordering::Release,
            );
        }
        self.end_output_read(sequence);
        true
    }

    fn input_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(INPUT_SEQUENCE)
    }

    fn retired_input_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(EPOCH_BARRIER_SEQUENCE)
    }

    fn observe_timeline_epoch(&self, epoch: u64) -> bool {
        let initialized = self.atomic_u32(EPOCH_ACCEPTED_VALID);
        if initialized.load(Ordering::Acquire) == 0 {
            self.atomic_u64(EPOCH_ACCEPTED_TARGET)
                .store(epoch, Ordering::Relaxed);
            initialized.store(1, Ordering::Release);
            return false;
        }
        self.atomic_u64(EPOCH_ACCEPTED_TARGET)
            .load(Ordering::Acquire)
            != epoch
    }

    #[cfg(feature = "vst3-child")]
    fn request_vst3_reset_if_changed(&self, sequence: u64, epoch: u64) -> bool {
        if !self.observe_timeline_epoch(epoch) {
            return false;
        }
        self.abort_output_block_for_epoch_reset(sequence);
        self.request_epoch_reset(epoch);
        true
    }

    fn request_epoch_reset(&self, epoch: u64) {
        self.atomic_u64(EPOCH_RESET_TARGET)
            .store(epoch, Ordering::Relaxed);
        self.atomic_u32(EPOCH_RESET_REQUEST)
            .store(1, Ordering::Release);
    }

    fn pending_epoch_reset(&self) -> Option<u64> {
        (self.atomic_u32(EPOCH_RESET_REQUEST).load(Ordering::Acquire) != 0)
            .then(|| self.atomic_u64(EPOCH_RESET_TARGET).load(Ordering::Acquire))
    }

    // Called only by the producer that requested this epoch. The control mapping
    // cannot reset producer-local continuity state on the worker's behalf.
    fn rebase_producer_after_epoch_ack(&self, epoch: u64) -> bool {
        if self.pending_epoch_reset().is_some()
            || self.epoch_gate().load(Ordering::Acquire) & EPOCH_GATE_BARRIER != 0
            || self
                .atomic_u32(EPOCH_ACCEPTED_VALID)
                .load(Ordering::Acquire)
                == 0
            || self
                .atomic_u64(EPOCH_ACCEPTED_TARGET)
                .load(Ordering::Acquire)
                != epoch
            || !child_process_health_allows_work(self.health().load(Ordering::Acquire))
        {
            return false;
        }
        self.producer_rebase_authorized
            .store(true, Ordering::Release);
        self.producer_initialized.store(false, Ordering::Release);
        true
    }

    fn complete_epoch_reset(&self, epoch: u64) {
        self.producer_rebase_authorized
            .store(true, Ordering::Release);
        self.producer_initialized.store(false, Ordering::Release);
        self.atomic_u64(EPOCH_ACCEPTED_TARGET)
            .store(epoch, Ordering::Release);
        self.atomic_u32(EPOCH_ACCEPTED_VALID)
            .store(1, Ordering::Release);
        self.atomic_u32(EPOCH_RESET_REQUEST)
            .store(0, Ordering::Release);
    }

    fn begin_epoch_barrier(&self) -> bool {
        let deadline = Instant::now() + Duration::from_millis(500);
        let gate = self.epoch_gate();
        loop {
            let state = gate.load(Ordering::Acquire);
            if state & EPOCH_GATE_BARRIER != 0 {
                return false;
            }
            if gate
                .compare_exchange(
                    state,
                    state | EPOCH_GATE_BARRIER,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                break;
            }
            if Instant::now() >= deadline {
                return false;
            }
        }
        while gate.load(Ordering::Acquire) & EPOCH_GATE_USERS != 0 {
            if Instant::now() >= deadline {
                // Keep the live-user count intact if the bounded barrier
                // expires; their guards still own those references.
                gate.fetch_and(EPOCH_GATE_USERS, Ordering::Release);
                return false;
            }
            std::thread::yield_now();
        }
        true
    }

    fn begin_epoch_publication(&self) -> Option<EpochPublicationGuard<'_>> {
        let gate = self.epoch_gate();
        let state = gate.load(Ordering::Acquire);
        if state & EPOCH_GATE_BARRIER != 0 || state & EPOCH_GATE_USERS == EPOCH_GATE_USERS {
            return None;
        }
        // RT admission performs one strong CAS; contention fails closed, never spins.
        gate.compare_exchange(state, state + 1, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| EpochPublicationGuard(gate))
    }

    fn epoch_gate(&self) -> &AtomicU32 {
        self.atomic_u32(EPOCH_GATE)
    }

    fn end_epoch_barrier(&self) {
        self.epoch_gate().store(0, Ordering::Release);
    }

    fn uncertain_parameter_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(UNCERTAIN_PARAMETER_SEQUENCE)
    }

    fn require_certain_parameter_controls(&self) -> Result<(), SandboxError> {
        let sequence = self.uncertain_parameter_sequence().load(Ordering::Acquire);
        if sequence == 0 {
            Ok(())
        } else {
            Err(SandboxError::RetiredParameterControls { sequence })
        }
    }

    fn parameter_origins(&self, block: usize) -> &AtomicU32 {
        self.atomic_u32(PARAMETER_ORIGINS_BASE + block * 4)
    }

    // Caller owns Reading for a discarded generation. Only generated lane
    // values can be re-evaluated; manual/mixed/unknown origins remain sticky
    // uncertainty for this mapping's lifetime, never cleared by later audio.
    fn mark_retired_parameter_controls(&self, block: usize) {
        if self.param_event_count(block).load(Ordering::Acquire) != 0
            && self.parameter_origins(block).load(Ordering::Acquire) != 1
        {
            let sequence = self.input_generation(block).load(Ordering::Acquire).max(1);
            let _ = self.uncertain_parameter_sequence().compare_exchange(
                0,
                sequence,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }

    fn retire_ready_inputs(&self) {
        self.retired_input_sequence().store(
            self.input_sequence().load(Ordering::Acquire),
            Ordering::Release,
        );
        for block in 0..SANDBOX_RING_BLOCKS {
            if self.input_owner_cas(
                block,
                protocol_v2::SlotOwner::Ready,
                protocol_v2::SlotOwner::Reading,
            ) {
                self.mark_retired_parameter_controls(block);
                self.input_owner_store(block, protocol_v2::SlotOwner::Empty);
            }
        }
    }

    // A publication is a queue tail, not a latest-wins mailbox. A delayed
    // worker must consume older READY inputs before the tail: skipping them
    // strands their owners at ring wrap and makes activation quiescence fail.
    // Only published generations are eligible; the host may already be staging
    // the next slot. The subsequent begin_output_block still acquires ownership
    // and validates the exact generation/header before any processor work.
    fn next_pending_input_sequence(&self, last_sequence: u64) -> u64 {
        let published = self.input_sequence().load(Ordering::Acquire);
        if published <= last_sequence {
            return published;
        }
        let retired = self.retired_input_sequence().load(Ordering::Acquire);
        let mut next = published;
        for block in 0..SANDBOX_RING_BLOCKS {
            if self.input_owner_load(block) == protocol_v2::SlotOwner::Ready as u32 {
                let generation = self.input_generation(block).load(Ordering::Acquire);
                if generation > last_sequence && generation > retired && generation < next {
                    next = generation;
                }
            }
        }
        next
    }

    fn output_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(OUTPUT_SEQUENCE)
    }

    fn output_block_sequence(&self, block: usize) -> &AtomicU64 {
        debug_assert!(block < SANDBOX_RING_BLOCKS);
        let offset =
            TRANSPORT_DATA_BASE + block * TRANSPORT_INFO_SIZE + OUTPUT_BLOCK_SEQUENCE_OFFSET;
        self.atomic_u64(offset)
    }

    fn input_frames(&self) -> &AtomicU32 {
        self.atomic_u32(INPUT_FRAMES)
    }

    fn gain_bits(&self) -> &AtomicU64 {
        self.atomic_u64(GAIN_BITS)
    }

    fn health(&self) -> &AtomicU32 {
        self.atomic_u32(HEALTH)
    }

    fn heartbeat_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(HEARTBEAT_SEQUENCE)
    }

    fn child_delay_samples(&self) -> &AtomicU32 {
        self.atomic_u32(CHILD_DELAY_SAMPLES)
    }

    fn restart_component_flags(&self) -> &AtomicU32 {
        self.atomic_u32(RESTART_COMPONENT_FLAGS)
    }

    fn latency_clamped(&self) -> &AtomicU32 {
        self.atomic_u32(LATENCY_CLAMPED)
    }

    fn raw_latency_samples(&self) -> &AtomicU32 {
        self.atomic_u32(RAW_LATENCY_SAMPLES)
    }

    fn editor_event_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(EDITOR_EVENT_SEQUENCE)
    }

    fn editor_event_field(&self, sequence: u64, field: usize) -> usize {
        let slot = sequence as usize % MAX_EDITOR_EVENTS;
        EDITOR_EVENTS_DATA_BASE + slot * EDITOR_EVENT_SIZE + field
    }

    fn editor_event_kind(&self, sequence: u64) -> &AtomicU32 {
        self.atomic_u32(self.editor_event_field(sequence, 8))
    }

    fn editor_event_slot_sequence(&self, sequence: u64) -> &AtomicU64 {
        self.atomic_u64(self.editor_event_field(sequence, 0))
    }

    fn editor_event_parameter_id(&self, sequence: u64) -> &AtomicU32 {
        self.atomic_u32(self.editor_event_field(sequence, 12))
    }

    fn editor_event_value(&self, sequence: u64) -> &AtomicU64 {
        self.atomic_u64(self.editor_event_field(sequence, 16))
    }

    fn editor_event_gesture_id(&self, sequence: u64) -> &AtomicU64 {
        self.atomic_u64(self.editor_event_field(sequence, 24))
    }

    /// Takes at most `max` pending presses; the remainder stays in the shared counter.
    fn take_editor_transport_toggles(&self, max: u32) -> u32 {
        let counter = self.atomic_u64(EDITOR_TRANSPORT_TOGGLES);
        let limit = u64::from(max);
        let previous = counter
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |pending| {
                Some(pending - pending.min(limit))
            })
            .unwrap_or(0);
        // `previous.min(limit)` never exceeds `max`, so it always fits in u32.
        u32::try_from(previous.min(limit)).unwrap_or(max)
    }

    // Called on the same main thread as AU gesture callbacks, including on
    // close RPCs: the shared editor ring has only one producer.
    #[cfg(feature = "au-child")]
    fn publish_au_editor_closed(&self) {
        self.push_editor_event(SandboxEditorEvent {
            kind: SandboxEditorEventKind::WindowClosed,
            parameter_id: 0,
            value: 0.0,
            gesture_id: 0,
        });
    }

    fn push_editor_event(&self, event: SandboxEditorEvent) {
        self.publish_editor_event(
            event.kind as u32,
            event.parameter_id,
            event.value,
            event.gesture_id,
        );
    }

    fn push_unrecognized_editor_event(&self, raw_kind: u32) {
        self.publish_editor_event(raw_kind, 0, 0.0, 0);
    }

    fn editor_event_is_external(&self, kind: u32) -> bool {
        kind == SandboxEditorEventKind::ExternalState as u32
    }

    fn publish_editor_event(&self, kind: u32, parameter_id: u32, value: f64, gesture_id: u64) {
        let sequence = self
            .editor_event_sequence()
            .load(Ordering::Relaxed)
            .wrapping_add(1);
        if self.editor_event_is_external(kind) {
            self.atomic_u64(EDITOR_VENDOR_SEQUENCE)
                .store(sequence, Ordering::Release);
        } else {
            self.atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .store(sequence, Ordering::Release);
            match SandboxEditorEventKind::from_raw(kind) {
                Some(
                    SandboxEditorEventKind::BeginEdit | SandboxEditorEventKind::SyntheticBeginEdit,
                ) => {
                    self.atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .fetch_add(1, Ordering::AcqRel);
                }
                Some(
                    SandboxEditorEventKind::EndEdit | SandboxEditorEventKind::SyntheticEndEdit,
                ) => {
                    let active = self
                        .atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .load(Ordering::Acquire);
                    self.atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .store(active.saturating_sub(1), Ordering::Release);
                }
                Some(SandboxEditorEventKind::WindowClosed) => {
                    self.atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .store(0, Ordering::Release);
                }
                _ => {}
            }
        }
        self.editor_event_parameter_id(sequence)
            .store(parameter_id, Ordering::Relaxed);
        self.editor_event_value(sequence)
            .store(value.to_bits(), Ordering::Relaxed);
        self.editor_event_gesture_id(sequence)
            .store(gesture_id, Ordering::Relaxed);
        self.editor_event_kind(sequence)
            .store(kind, Ordering::Relaxed);
        self.editor_event_slot_sequence(sequence)
            .store(sequence, Ordering::Release);
        self.editor_event_sequence()
            .store(sequence, Ordering::Release);
    }

    fn read_editor_event(&self, sequence: u64) -> Option<SandboxEditorEvent> {
        if self.editor_event_sequence().load(Ordering::Acquire) < sequence
            || self
                .editor_event_slot_sequence(sequence)
                .load(Ordering::Acquire)
                != sequence
        {
            return None;
        }
        let kind = SandboxEditorEventKind::from_raw(
            self.editor_event_kind(sequence).load(Ordering::Acquire),
        )?;
        Some(SandboxEditorEvent {
            kind,
            parameter_id: self
                .editor_event_parameter_id(sequence)
                .load(Ordering::Acquire),
            value: f64::from_bits(self.editor_event_value(sequence).load(Ordering::Acquire)),
            gesture_id: self
                .editor_event_gesture_id(sequence)
                .load(Ordering::Acquire),
        })
    }

    fn param_event_count(&self, block: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u32(PARAM_EVENTS_COUNT_BASE + block * std::mem::size_of::<u32>())
    }

    fn param_event_id(&self, block: usize, index: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        let offset = PARAM_EVENTS_DATA_BASE
            + block * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE
            + index * PARAM_EVENT_SIZE;
        self.atomic_u32(offset)
    }

    fn param_event_offset(&self, block: usize, index: usize) -> &std::sync::atomic::AtomicI32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        let offset = PARAM_EVENTS_DATA_BASE
            + block * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE
            + index * PARAM_EVENT_SIZE
            + 4;
        self.atomic_i32(offset)
    }

    fn param_event_value(&self, block: usize, index: usize) -> &AtomicU64 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        let offset = PARAM_EVENTS_DATA_BASE
            + block * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE
            + index * PARAM_EVENT_SIZE
            + 8;
        self.atomic_u64(offset)
    }

    fn note_event_count(&self, block: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u32(NOTE_EVENTS_COUNT_BASE + block * std::mem::size_of::<u32>())
    }

    fn note_event_offset(&self, block: usize, index: usize) -> &AtomicU32 {
        self.note_event_field(block, index, 0)
    }

    fn note_event_key(&self, block: usize, index: usize) -> &AtomicU32 {
        self.note_event_field(block, index, 4)
    }

    fn note_event_flags(&self, block: usize, index: usize) -> &AtomicU32 {
        self.note_event_field(block, index, 8)
    }

    fn note_event_field(&self, block: usize, index: usize, field: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        self.atomic_u32(
            NOTE_EVENTS_DATA_BASE
                + block * MAX_BLOCK_PARAM_EVENTS * NOTE_EVENT_SIZE
                + index * NOTE_EVENT_SIZE
                + field,
        )
    }

    fn input_sample(&self, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(INPUT_BASE + (block * BLOCK_SAMPLES + sample) * std::mem::size_of::<u32>())
    }

    fn output_sample(&self, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(OUTPUT_BASE + (block * BLOCK_SAMPLES + sample) * std::mem::size_of::<u32>())
    }

    fn atomic_u64(&self, offset: usize) -> &AtomicU64 {
        assert_eq!(offset % std::mem::align_of::<AtomicU64>(), 0);
        assert!(offset + HEADER_U64 <= self.mmap.len());
        // SAFETY: offsets are fixed, aligned, within the live mmap, and used only as
        // atomics for cross-process synchronization.
        unsafe { &*(self.mmap.as_ptr().add(offset).cast::<AtomicU64>()) }
    }

    fn atomic_u32(&self, offset: usize) -> &AtomicU32 {
        Self::mapping_atomic_u32(&self.mmap, offset)
    }

    fn mapping_atomic_u32(mapping: &MmapMut, offset: usize) -> &AtomicU32 {
        assert_eq!(offset % std::mem::align_of::<AtomicU32>(), 0);
        assert!(offset + std::mem::size_of::<AtomicU32>() <= mapping.len());
        // SAFETY: offsets are fixed, aligned, within the live mmap, and used only as
        // atomics for cross-process synchronization.
        unsafe { &*(mapping.as_ptr().add(offset).cast::<AtomicU32>()) }
    }

    fn atomic_i32(&self, offset: usize) -> &std::sync::atomic::AtomicI32 {
        assert_eq!(
            offset % std::mem::align_of::<std::sync::atomic::AtomicI32>(),
            0
        );
        assert!(offset + std::mem::size_of::<std::sync::atomic::AtomicI32>() <= self.mmap.len());
        // SAFETY: offsets are fixed, aligned, within the live mmap, and used only as
        // atomics for cross-process synchronization.
        unsafe {
            &*(self
                .mmap
                .as_ptr()
                .add(offset)
                .cast::<std::sync::atomic::AtomicI32>())
        }
    }

    /// Stores the transport info for the given ring block.
    ///
    /// Each ring slot must have a single writer. Callers must serialize writes
    /// to the same slot; readers may run concurrently in another process.
    pub fn write_transport_info(&self, block: usize, info: &SandboxTransportInfo) {
        assert!(block < SANDBOX_RING_BLOCKS);
        let offset = TRANSPORT_DATA_BASE + block * TRANSPORT_INFO_SIZE;
        assert!(offset + TRANSPORT_INFO_SIZE <= self.mmap.len());
        // The last reserved word is a per-slot seqlock. `write_transport_info` has
        // one producer per ring slot; atomics make reuse race-free across processes.
        let sequence = self.atomic_u32(offset + 52);
        let even = sequence.load(Ordering::SeqCst) & !1;
        sequence.store(even.wrapping_add(1), Ordering::SeqCst);
        self.atomic_u64(offset)
            .store(info.sample_rate.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 8)
            .store(info.tempo.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 16)
            .store(info.project_time_samples as u64, Ordering::SeqCst);
        self.atomic_u64(offset + 24)
            .store(info.project_time_music.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 32)
            .store(info.bar_position_music.to_bits(), Ordering::SeqCst);
        self.atomic_i32(offset + 40)
            .store(info.time_sig_numerator, Ordering::SeqCst);
        self.atomic_i32(offset + 44)
            .store(info.time_sig_denominator, Ordering::SeqCst);
        self.atomic_u32(offset + 48)
            .store(info.flags, Ordering::SeqCst);
        self.atomic_u64(offset + 64)
            .store(info.cycle_start_music.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 72)
            .store(info.cycle_end_music.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 80)
            .store(info.timeline_epoch, Ordering::SeqCst);
        sequence.store(even.wrapping_add(2), Ordering::SeqCst);
    }

    /// Reads the transport info for the given ring block.
    #[cfg(test)]
    pub fn read_transport_info(&self, block: usize) -> SandboxTransportInfo {
        self.try_read_transport_info(block).unwrap_or_default()
    }

    /// Reads a coherent transport snapshot with bounded retries.
    ///
    /// Native workers must skip an unavailable snapshot instead of sending a
    /// made-up default tempo or relocation epoch to a plug-in.
    pub fn try_read_transport_info(&self, block: usize) -> Option<SandboxTransportInfo> {
        assert!(block < SANDBOX_RING_BLOCKS);
        let offset = TRANSPORT_DATA_BASE + block * TRANSPORT_INFO_SIZE;
        assert!(offset + TRANSPORT_INFO_SIZE <= self.mmap.len());
        let sequence = self.atomic_u32(offset + 52);
        for _ in 0..4 {
            let before = sequence.load(Ordering::SeqCst);
            if before & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let info = SandboxTransportInfo {
                sample_rate: f64::from_bits(self.atomic_u64(offset).load(Ordering::SeqCst)),
                tempo: f64::from_bits(self.atomic_u64(offset + 8).load(Ordering::SeqCst)),
                project_time_samples: self.atomic_u64(offset + 16).load(Ordering::SeqCst) as i64,
                project_time_music: f64::from_bits(
                    self.atomic_u64(offset + 24).load(Ordering::SeqCst),
                ),
                bar_position_music: f64::from_bits(
                    self.atomic_u64(offset + 32).load(Ordering::SeqCst),
                ),
                time_sig_numerator: self.atomic_i32(offset + 40).load(Ordering::SeqCst),
                time_sig_denominator: self.atomic_i32(offset + 44).load(Ordering::SeqCst),
                flags: self.atomic_u32(offset + 48).load(Ordering::SeqCst),
                _reserved: [0; 3],
                cycle_start_music: f64::from_bits(
                    self.atomic_u64(offset + 64).load(Ordering::SeqCst),
                ),
                cycle_end_music: f64::from_bits(
                    self.atomic_u64(offset + 72).load(Ordering::SeqCst),
                ),
                timeline_epoch: self.atomic_u64(offset + 80).load(Ordering::SeqCst),
            };
            let after = sequence.load(Ordering::SeqCst);
            if before == after {
                return Some(info);
            }
        }
        // A producer overlap is unavailable, never a fictitious transport update.
        None
    }
}

struct SandboxHealthMonitor {
    last_heartbeat_sequence: u64,
    last_heartbeat_at: Instant,
    hang_deadline: Duration,
}

impl SandboxHealthMonitor {
    fn new() -> Self {
        Self {
            last_heartbeat_sequence: 1,
            last_heartbeat_at: Instant::now(),
            hang_deadline: SANDBOX_HANG_DEADLINE,
        }
    }

    /// Returns how long the child heartbeat has been unchanged.
    fn observe_heartbeat(&mut self, sequence: u64) -> Duration {
        if sequence != self.last_heartbeat_sequence {
            self.last_heartbeat_sequence = sequence;
            self.last_heartbeat_at = Instant::now();
            return Duration::ZERO;
        }
        self.last_heartbeat_at.elapsed()
    }
}

impl Drop for SandboxTransport {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn create_transport_file(anonymous: bool) -> std::io::Result<(PathBuf, File)> {
    stale_transport::sweep_once();
    let path = unique_transport_path();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;

        let shm = Path::new("/dev/shm").join(path.file_name().unwrap());
        if let Ok(file) = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&shm)
        {
            if reserve_transport_file(&file).is_ok() {
                return Ok((shm, file));
            }
            let _ = std::fs::remove_file(shm);
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(!anonymous)
        .create(anonymous)
        .truncate(anonymous)
        .open(&path)?;
    #[cfg(target_os = "linux")]
    if let Err(error) = reserve_transport_file(&file) {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    #[cfg(not(target_os = "linux"))]
    file.set_len(MAPPED_LEN as u64)?;
    Ok((path, file))
}

/// Allocates every transport page so a full filesystem fails here, not as a
/// SIGBUS when the mapping is first touched.
#[cfg(target_os = "linux")]
fn reserve_transport_file(file: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    // SAFETY: file owns a live writable fd; the range is the complete transport.
    match unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, MAPPED_LEN as libc::off_t) } {
        0 => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code)),
    }
}

#[cfg(target_os = "linux")]
fn raise_memlock_limit() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: both calls use live stack storage; preserve the kernel's hard limit.
        if unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut limit) } == 0
            && limit.rlim_cur < limit.rlim_max
        {
            limit.rlim_cur = limit.rlim_max;
            unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &limit) };
        }
    });
}

fn map_file_mut(file: &File) -> Result<MmapMut, SandboxError> {
    let mmap = map_unlocked(file)?;
    #[cfg(target_os = "linux")]
    {
        raise_memlock_limit();
        if lock_mapping(&mmap).is_err() {
            SandboxTransport::mapping_atomic_u32(&mmap, UNLOCKED_OFFSET)
                .store(1, Ordering::Release);
        }
    }
    #[cfg(not(target_os = "linux"))]
    lock_mapping(&mmap)?;
    Ok(mmap)
}

fn map_unlocked(file: &File) -> Result<MmapMut, SandboxError> {
    // SAFETY: the file is resized to MAPPED_LEN before mapping and held open for
    // the mapping lifetime. All access is mediated by fixed atomic offsets.
    unsafe { MmapOptions::new().len(MAPPED_LEN).map_mut(file) }
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
}

#[cfg(unix)]
fn lock_mapping(mmap: &MmapMut) -> Result<(), SandboxError> {
    // SAFETY: the pointer and length come from a live mapping owned by `mmap`.
    // Called only during non-RT setup to reduce page faults during playback.
    let result = unsafe { libc::mlock(mmap.as_ptr().cast(), mmap.len()) };
    if result == 0 {
        Ok(())
    } else {
        Err(SandboxError::SharedMemory(
            std::io::Error::last_os_error().to_string(),
        ))
    }
}

#[cfg(windows)]
const WINDOWS_WORKING_SET_GROW_ATTEMPTS: usize = 8;

#[cfg(windows)]
fn lock_mapping(mmap: &MmapMut) -> Result<(), SandboxError> {
    use windows_sys::Win32::System::Memory::VirtualLock;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessWorkingSetSize, SetProcessWorkingSetSize,
    };

    // Most mappings fit inside the default quota. Only grow the process
    // working set after VirtualLock reports that the quota is exhausted.
    if unsafe { VirtualLock(mmap.as_ptr().cast(), mmap.len()) } != 0 {
        return Ok(());
    }

    // Serialize quota growth and retry first: another setup thread may have
    // expanded the quota while this thread waited for the lock.
    let _guard = WINDOWS_WORKING_SET_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if unsafe { VirtualLock(mmap.as_ptr().cast(), mmap.len()) } != 0 {
        return Ok(());
    }
    let process = unsafe { GetCurrentProcess() };
    // Unserialized fast-path locks on other threads can consume the headroom
    // added here before this thread's retry, so grow and retry a bounded number
    // of times instead of failing on the first lost race.
    for _ in 0..WINDOWS_WORKING_SET_GROW_ATTEMPTS {
        let mut minimum = 0;
        let mut maximum = 0;
        let queried = unsafe { GetProcessWorkingSetSize(process, &mut minimum, &mut maximum) };
        if queried == 0 {
            return Err(SandboxError::SharedMemory(
                std::io::Error::last_os_error().to_string(),
            ));
        }
        let reserve = mmap.len().saturating_add(1024 * 1024);
        let minimum = minimum.saturating_add(reserve);
        let maximum = maximum.max(minimum).saturating_add(reserve);
        let resized = unsafe { SetProcessWorkingSetSize(process, minimum, maximum) };
        if resized == 0 {
            return Err(SandboxError::SharedMemory(
                std::io::Error::last_os_error().to_string(),
            ));
        }

        // SAFETY: all VirtualLock calls use the pointer and length from the live
        // mapping owned by `mmap`. Setup occurs before the RT callback can use it.
        if unsafe { VirtualLock(mmap.as_ptr().cast(), mmap.len()) } != 0 {
            return Ok(());
        }
    }
    Err(SandboxError::SharedMemory(
        std::io::Error::last_os_error().to_string(),
    ))
}

fn unique_transport_path() -> PathBuf {
    let mut path = std::env::temp_dir();
    let id = NEXT_TRANSPORT_ID.fetch_add(1, Ordering::AcqRel);
    path.push(format!(
        "float-sandbox-{}-{}-{}.shm",
        std::process::id(),
        id,
        Instant::now().elapsed().as_nanos()
    ));
    path
}

fn parse_ready_json(line: &str) -> Option<ReadyMessage> {
    let line = line.trim();
    if line.starts_with("ready {") {
        let json_part = &line["ready ".len()..];
        if let Ok(msg) = serde_json::from_str::<ReadyMessage>(json_part) {
            return Some(msg);
        }
    }
    // Fallback parser for plain text
    let mut parts = line.split_whitespace();
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("ready"), Some("latency"), Some(value), None) => {
            let lat = value.parse().ok()?;
            Some(ReadyMessage {
                latency: lat,
                parameters: Vec::new(),
                bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
                bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
                accepts_midi: false,
                is_instrument: false,
                offline_rendering_enabled: None,
                ipc_v2: None,
                subspan_qualification: SubspanQualification::default(),
            })
        }
        (Some("ready"), None, None, None) => Some(ReadyMessage {
            latency: 0,
            parameters: Vec::new(),
            bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
            bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
            accepts_midi: false,
            is_instrument: false,
            offline_rendering_enabled: None,
            ipc_v2: None,
            subspan_qualification: SubspanQualification::default(),
        }),
        _ => None,
    }
}

/// Serializes the host's profile-one declaration for the helper startup request.
fn ipc_v2_layout_manifest() -> protocol_v2::LayoutManifest {
    use protocol_v2::{LayoutManifest, MappingRegion};
    let region =
        |name: &str, offset: usize, bytes: usize, stride: usize, alignment: u32| MappingRegion {
            name: name.to_owned(),
            offset: offset as u64,
            bytes: bytes as u64,
            slot_stride_bytes: stride as u64,
            alignment,
        };
    LayoutManifest {
        layout_id: 1,
        mapping_bytes: MAPPED_LEN as u64,
        ring_slots: SANDBOX_RING_BLOCKS as u32,
        regions: vec![
            region("legacy_control_and_compatibility", 0, MAP_LEN, 0, 8),
            region(
                "output_headers",
                OUTPUT_HEADERS_BASE,
                OUTPUT_HEADERS_BYTES,
                protocol_v2::HEADER_BYTES,
                128,
            ),
            region(
                "input_headers",
                V2_HEADERS_BASE,
                SANDBOX_RING_BLOCKS * V2_HEADER_BYTES,
                V2_HEADER_BYTES,
                128,
            ),
            region(
                "bus_records",
                V2_BUS_RECORDS_BASE,
                SANDBOX_RING_BLOCKS * V2_BUS_RECORD_BYTES,
                V2_BUS_RECORD_BYTES,
                8,
            ),
            region(
                "event_records",
                V2_EVENT_RECORDS_BASE,
                SANDBOX_RING_BLOCKS * V2_EVENT_RECORD_BYTES,
                V2_EVENT_RECORD_BYTES,
                8,
            ),
            region(
                "event_extra",
                V2_EVENT_EXTRA_BASE,
                SANDBOX_RING_BLOCKS * V2_EVENT_EXTRA_BYTES,
                V2_EVENT_EXTRA_BYTES,
                8,
            ),
            region(
                "subspan_records",
                V2_SUBSPAN_BASE,
                SANDBOX_RING_BLOCKS * V2_SUBSPAN_BYTES,
                V2_SUBSPAN_BYTES,
                8,
            ),
            region(
                "planar_audio",
                V2_AUDIO_BASE,
                SANDBOX_RING_BLOCKS * V2_AUDIO_SLOT_BYTES,
                V2_AUDIO_SLOT_BYTES,
                4,
            ),
            region("audio_doorbell", DOORBELL_BASE, 64, 0, 64),
        ],
    }
}

/// Serializes the compiled profile and actual mapping for helper startup.
pub fn ipc_v2_handshake_json(max_block_frames: usize) -> Result<String, SandboxError> {
    let max_block_frames = u32::try_from(max_block_frames).map_err(|_| {
        SandboxError::SharedMemory("Audio IPC v2 block capacity is out of range".to_owned())
    })?;
    serde_json::to_string(&protocol_v2::IpcHandshake::current(max_block_frames))
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
}

/// Validates the parent request before the helper maps or reads shared audio memory.
pub fn validate_ipc_v2_startup(
    handshake_json: Option<&str>,
    max_block_frames: usize,
) -> Result<(), SandboxError> {
    let Some(handshake_json) = handshake_json else {
        return Err(SandboxError::SharedMemory(
            "Audio IPC v2 handshake is required".to_owned(),
        ));
    };
    let peer: protocol_v2::IpcHandshake =
        serde_json::from_str(handshake_json).map_err(|error| {
            SandboxError::SharedMemory(format!("invalid Audio IPC v2 handshake: {error}"))
        })?;
    let expected_json = ipc_v2_handshake_json(max_block_frames)?;
    let expected = serde_json::from_str(&expected_json)
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
    peer.validate(&expected)
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
}

fn validate_ready_ipc_v2(
    ready: &ReadyMessage,
    max_block_frames: usize,
) -> Result<(), SandboxError> {
    let expected_json = ipc_v2_handshake_json(max_block_frames)?;
    let expected: protocol_v2::IpcHandshake = serde_json::from_str(&expected_json)
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
    ready
        .ipc_v2
        .as_ref()
        .ok_or_else(|| {
            SandboxError::SharedMemory("helper did not acknowledge Audio IPC v2".to_owned())
        })?
        .validate(&expected)
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
}

fn terminate_child(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod offline_mode_protocol_tests {
    use super::*;

    #[test]
    fn ready_message_preserves_explicit_offline_mode_fallback() {
        let ready = parse_ready_json(
            r#"ready {"latency":0,"parameters":[],"offline_rendering_enabled":false}"#,
        )
        .unwrap();
        assert_eq!(ready.offline_rendering_enabled, Some(false));
    }

    #[test]
    fn older_ready_message_leaves_offline_mode_unverified() {
        let ready = parse_ready_json(r#"ready {"latency":0,"parameters":[]}"#).unwrap();
        assert_eq!(ready.offline_rendering_enabled, None);
    }
}

fn default_bus_descriptors(
    direction: SandboxBusDirection,
    active: bool,
) -> Vec<SandboxBusDescriptor> {
    if !active {
        return Vec::new();
    }
    vec![SandboxBusDescriptor {
        index: 0,
        direction,
        role: SandboxBusRole::Main,
        channels: 2,
        active: true,
        name: "Main".to_owned(),
    }]
}

/// A component without a main input is an instrument. One that still declares a
/// sidechain (Surge XT) must also accept notes; otherwise it stays an effect and
/// is refused for its missing main input.
#[cfg(any(feature = "vst3-child", test))]
fn vst3_is_instrument(inputs: &[SandboxBusDescriptor], accepts_midi: bool) -> bool {
    inputs.is_empty()
        || (accepts_midi && !inputs.iter().any(|bus| bus.role == SandboxBusRole::Main))
}

#[cfg(test)]
mod vst3_instrument_role_tests {
    use super::{SandboxBusDescriptor, SandboxBusDirection, SandboxBusRole, vst3_is_instrument};

    fn input(index: u32, role: SandboxBusRole) -> SandboxBusDescriptor {
        SandboxBusDescriptor {
            index,
            direction: SandboxBusDirection::Input,
            role,
            channels: 2,
            active: true,
            name: String::new(),
        }
    }

    #[test]
    fn only_a_main_input_makes_a_note_receiver_an_effect() {
        let main = input(0, SandboxBusRole::Main);
        let sidechain = |index| input(index, SandboxBusRole::Sidechain);
        assert!(vst3_is_instrument(&[], true));
        assert!(vst3_is_instrument(&[], false));
        assert!(vst3_is_instrument(&[sidechain(0)], true));
        assert!(!vst3_is_instrument(&[sidechain(0)], false));
        assert!(!vst3_is_instrument(&[main, sidechain(1)], true));
    }
}

#[cfg(feature = "vst3-child")]
fn vst3_ready_bus_descriptors(
    processor: &float_vst3::Vst3Processor,
    direction: SandboxBusDirection,
) -> Vec<SandboxBusDescriptor> {
    let descriptor = processor.audio_bus_descriptor();
    let source = match direction {
        SandboxBusDirection::Input => descriptor.inputs,
        SandboxBusDirection::Output => descriptor.outputs,
    };
    source
        .into_iter()
        .map(|bus| SandboxBusDescriptor {
            index: bus.index,
            direction,
            role: match bus.role {
                float_vst3::Vst3BusRole::Main => SandboxBusRole::Main,
                float_vst3::Vst3BusRole::Sidechain => SandboxBusRole::Sidechain,
                float_vst3::Vst3BusRole::Auxiliary => SandboxBusRole::Auxiliary,
            },
            channels: bus.channels,
            active: bus.active,
            name: bus.name,
        })
        .collect()
}

#[cfg(feature = "au-child")]
fn au_ready_bus_descriptors(
    processor: &float_au::AuProcessor,
    direction: SandboxBusDirection,
) -> Vec<SandboxBusDescriptor> {
    let descriptor = processor.audio_bus_descriptor();
    let source = match direction {
        SandboxBusDirection::Input => descriptor.inputs,
        SandboxBusDirection::Output => descriptor.outputs,
    };
    source
        .into_iter()
        .map(|bus| SandboxBusDescriptor {
            index: bus.index,
            direction,
            role: match bus.role {
                float_au::AuBusRole::Main => SandboxBusRole::Main,
                float_au::AuBusRole::Sidechain => SandboxBusRole::Sidechain,
                float_au::AuBusRole::Auxiliary => SandboxBusRole::Auxiliary,
            },
            channels: bus.channels,
            active: bus.active,
            name: bus.name,
        })
        .collect()
}

fn resolve_bundle_executable(bundle_dir: &Path) -> Option<PathBuf> {
    let exe = bundle_dir
        .join("Contents")
        .join("MacOS")
        .join("float-plugin-host");
    if exe.is_file() { Some(exe) } else { None }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BundleBinaryStamp {
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BundleMatchKey {
    bundle: BundleBinaryStamp,
    raw: BundleBinaryStamp,
    plist: Option<BundleBinaryStamp>,
}

type BundleMatchCache = std::sync::OnceLock<Mutex<HashMap<BundleMatchKey, bool>>>;

fn binary_stamp(path: &Path) -> Option<BundleBinaryStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    metadata.is_file().then(|| BundleBinaryStamp {
        path: path.to_path_buf(),
        size: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn source_sha256_from_info_plist(bundle_dir: &Path) -> Option<String> {
    const MAX_INFO_PLIST_BYTES: u64 = 64 * 1024;
    let mut file = File::open(bundle_dir.join("Contents/Info.plist")).ok()?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_INFO_PLIST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_INFO_PLIST_BYTES {
        return None;
    }
    let plist = std::str::from_utf8(&bytes).ok()?;
    let value = plist
        .split_once("<key>FloatSourceBinarySHA256</key>")?
        .1
        .split_once("<string>")?
        .1
        .split_once("</string>")?
        .0
        .trim();
    (value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

fn binary_sha256(path: &Path) -> Option<String> {
    use sha2::Digest;

    let bytes = std::fs::read(path).ok()?;
    Some(format!("{:x}", sha2::Sha256::digest(bytes)))
}

fn bundle_matches_profile_binary(bundle_dir: &Path, bundle_exe: &Path, profile_raw: &Path) -> bool {
    static MATCH_CACHE: BundleMatchCache = std::sync::OnceLock::new();
    let (Some(bundle_stamp), Some(raw_stamp)) =
        (binary_stamp(bundle_exe), binary_stamp(profile_raw))
    else {
        return false;
    };
    let plist_path = bundle_dir.join("Contents/Info.plist");
    let plist_stamp = binary_stamp(&plist_path);
    let key = BundleMatchKey {
        bundle: bundle_stamp,
        raw: raw_stamp,
        plist: plist_stamp,
    };
    let cache = MATCH_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut matches = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(result) = matches.get(&key) {
        return *result;
    }
    let equal = if let Some(source_hash) = source_sha256_from_info_plist(bundle_dir) {
        binary_sha256(profile_raw).as_deref() == Some(source_hash.as_str())
    } else {
        // Older, unsigned bundles have no source stamp. Accept only an exact copy.
        std::fs::read(bundle_exe)
            .ok()
            .zip(std::fs::read(profile_raw).ok())
            .is_some_and(|(bundle, raw)| bundle == raw)
    };
    matches.insert(key, equal);
    equal
}

fn cargo_profile_dir(current_exe: &Path) -> Option<&Path> {
    let parent = current_exe.parent()?;
    if parent
        .file_name()
        .is_some_and(|name| name == "debug" || name == "release")
    {
        return Some(parent);
    }
    if parent.file_name().is_some_and(|name| name == "deps") {
        let profile = parent.parent()?;
        if profile
            .file_name()
            .is_some_and(|name| name == "debug" || name == "release")
        {
            return Some(profile);
        }
    }
    None
}

fn discover_host_binary_in(
    env_override: Option<PathBuf>,
    current_exe: Option<PathBuf>,
    cwd: &Path,
    is_macos: bool,
) -> Option<PathBuf> {
    // 1. Explicit override via FLOAT_PLUGIN_HOST_PATH or FLOAT_PLUGIN_HOST
    if let Some(path) = env_override {
        if path.is_file() {
            return Some(path);
        }
        if is_macos && let Some(bundle_exe) = resolve_bundle_executable(&path) {
            return Some(bundle_exe);
        }
    }

    let file_name = format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX);
    if let Some(exe) = current_exe.as_deref() {
        // Installed helpers have their own identity. Only look inside the
        // application's layout, never at another checkout's packaged copy.
        if is_macos
            && let Some(macos_dir) = exe.parent()
            && macos_dir.file_name().is_some_and(|name| name == "MacOS")
            && let Some(contents_dir) = macos_dir.parent()
        {
            for bundle in [
                contents_dir.join("Helpers/FloatPluginHost.app"),
                contents_dir.join("Resources/FloatPluginHost.app"),
                macos_dir.join("FloatPluginHost.app"),
            ] {
                if let Some(binary) = resolve_bundle_executable(&bundle) {
                    return Some(binary);
                }
            }
        }
        if let Some(profile) = cargo_profile_dir(exe) {
            let raw = profile.join(&file_name);
            if is_macos
                && let Some(bundle_exe) =
                    resolve_bundle_executable(&profile.join("FloatPluginHost.app"))
                && bundle_matches_profile_binary(
                    &profile.join("FloatPluginHost.app"),
                    &bundle_exe,
                    &raw,
                )
            {
                return Some(bundle_exe);
            }
            if raw.is_file() {
                return Some(raw);
            }
        } else if let Some(parent) = exe.parent() {
            let raw = parent.join(&file_name);
            if raw.is_file() {
                return Some(raw);
            }
        }
    }
    // Legacy fallback for callers outside a Cargo/application layout.
    [
        cwd.join("target/debug").join(&file_name),
        cwd.join("target/release").join(&file_name),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

fn discover_host_binary() -> Option<PathBuf> {
    let env_override = std::env::var_os("FLOAT_PLUGIN_HOST_PATH")
        .or_else(|| std::env::var_os("FLOAT_PLUGIN_HOST"))
        .map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let is_macos = cfg!(target_os = "macos");

    discover_host_binary_in(env_override, current_exe, &cwd, is_macos)
}

#[cfg(test)]
mod discover_host_binary_tests {
    use super::*;

    #[test]
    fn debug_helper_is_not_replaced_by_a_stale_release_bundle() {
        let temp = TestTempDir::new("matching_profile");
        let debug = temp.path().join("target/debug");
        std::fs::create_dir_all(&debug).unwrap();
        let raw = debug.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, b"current debug helper").unwrap();
        let stale = temp
            .path()
            .join("target/release/FloatPluginHost.app/Contents/MacOS");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("float-plugin-host"), b"stale release helper").unwrap();
        assert_eq!(
            discover_host_binary_in(None, Some(debug.join("float-desktop")), temp.path(), true),
            Some(raw)
        );
    }

    struct TestTempDir(PathBuf);
    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create test temp dir");
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_source_hash_plist(bundle_dir: &Path, source: &[u8]) {
        use sha2::Digest;

        let digest = format!("{:x}", sha2::Sha256::digest(source));
        let contents = format!(
            "<plist><dict><key>FloatSourceBinarySHA256</key><string>{digest}</string></dict></plist>"
        );
        std::fs::create_dir_all(bundle_dir.join("Contents")).unwrap();
        std::fs::write(bundle_dir.join("Contents/Info.plist"), contents).unwrap();
    }

    #[test]
    fn development_falls_back_to_raw_when_profile_bundle_is_stale() {
        let temp_dir = TestTempDir::new("test_mac_bundle_prio");
        let root = temp_dir.path();

        // Create raw binary
        let raw_dir = root.join("target").join("release");
        std::fs::create_dir_all(&raw_dir).expect("create raw dir");
        let raw_file = raw_dir.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw_file, b"raw").expect("write raw binary");

        // Create bundle
        let bundle_dir = root
            .join("target")
            .join("release")
            .join("FloatPluginHost.app");
        let bundle_macos = bundle_dir.join("Contents").join("MacOS");
        std::fs::create_dir_all(&bundle_macos).expect("create bundle macos dir");
        let bundle_file = bundle_macos.join("float-plugin-host");
        std::fs::write(&bundle_file, b"bundle").expect("write bundle binary");

        let fake_exe = raw_dir.join("deps").join("float_plugin_sandbox_test");

        // When is_macos = true, bundle must be prioritized
        assert!(bundle_file.is_file());
        let discovered_mac = discover_host_binary_in(None, Some(fake_exe.clone()), root, true);
        assert_eq!(
            discovered_mac,
            Some(raw_file.clone()),
            "a profile bundle that differs from the raw helper must not be selected"
        );

        // When is_macos = false, raw binary must be found (cross-platform compatibility)
        let discovered_other = discover_host_binary_in(None, Some(fake_exe), root, false);
        assert_eq!(
            discovered_other,
            Some(raw_file),
            "non-macOS must discover raw binary"
        );
    }

    #[test]
    fn development_prefers_profile_bundle_when_it_is_an_exact_copy() {
        let temp_dir = TestTempDir::new("test_mac_matching_bundle");
        let profile = temp_dir.path().join("target/release");
        std::fs::create_dir_all(&profile).unwrap();
        let raw = profile.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, b"current release helper bytes").unwrap();
        let bundle = profile.join("FloatPluginHost.app/Contents/MacOS/float-plugin-host");
        std::fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        std::fs::copy(&raw, &bundle).unwrap();

        let current_exe = profile.join("deps/float_plugin_sandbox_test");
        assert_eq!(
            discover_host_binary_in(None, Some(current_exe), temp_dir.path(), true),
            Some(bundle),
            "a verified profile bundle gives the child its bundled macOS identity"
        );
    }

    #[test]
    fn development_accepts_signed_profile_bundle_with_matching_source_hash() {
        let temp = TestTempDir::new("test_mac_signed_matching_bundle");
        let profile = temp.path().join("target/release");
        std::fs::create_dir_all(&profile).unwrap();
        let source = b"current release helper before code signing";
        let raw = profile.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, source).unwrap();
        let bundle_dir = profile.join("FloatPluginHost.app");
        let bundle = bundle_dir.join("Contents/MacOS/float-plugin-host");
        std::fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        std::fs::write(&bundle, b"code signature changed executable bytes").unwrap();
        write_source_hash_plist(&bundle_dir, source);

        let current_exe = profile.join("deps/float_plugin_sandbox_test");
        assert_eq!(
            discover_host_binary_in(None, Some(current_exe.clone()), temp.path(), true),
            Some(bundle),
            "the signed helper is valid when its embedded plist stamp names this raw build"
        );

        std::fs::write(&raw, b"new helper from a different build with more bytes").unwrap();
        assert_eq!(
            discover_host_binary_in(None, Some(current_exe), temp.path(), true),
            Some(raw),
            "a stale bundle is rejected when the profile raw helper changes"
        );
    }

    #[test]
    fn macos_discovers_tauri_bundle_resource_location() {
        let temp_dir = TestTempDir::new("test_mac_tauri_res");
        let root = temp_dir.path();

        // Simulate Float DAW.app structure
        let app_contents = root.join("Float DAW.app").join("Contents");
        let app_macos = app_contents.join("MacOS");
        let app_resources = app_contents.join("Resources");
        std::fs::create_dir_all(&app_macos).expect("create app macos dir");
        std::fs::create_dir_all(&app_resources).expect("create app resources dir");

        let current_exe = app_macos.join("Float DAW");
        std::fs::write(&current_exe, b"main app").expect("write main app");

        let helper_bundle = app_resources.join("FloatPluginHost.app");
        let helper_macos = helper_bundle.join("Contents").join("MacOS");
        std::fs::create_dir_all(&helper_macos).expect("create helper macos dir");
        let helper_bin = helper_macos.join("float-plugin-host");
        std::fs::write(&helper_bin, b"helper").expect("write helper binary");

        let discovered = discover_host_binary_in(None, Some(current_exe), root, true);
        assert_eq!(
            discovered,
            Some(helper_bin),
            "must discover FloatPluginHost.app located in app Contents/Resources"
        );
    }

    #[test]
    fn explicit_env_override_takes_precedence() {
        let temp_dir = TestTempDir::new("test_env_override");
        let root = temp_dir.path();

        let override_file = root.join("custom-host");
        std::fs::write(&override_file, b"custom").expect("write custom host");

        // Even with bundle present
        let bundle_dir = root
            .join("target")
            .join("debug")
            .join("FloatPluginHost.app");
        let bundle_macos = bundle_dir.join("Contents").join("MacOS");
        std::fs::create_dir_all(&bundle_macos).expect("create bundle macos dir");
        let bundle_file = bundle_macos.join("float-plugin-host");
        std::fs::write(&bundle_file, b"bundle").expect("write bundle binary");

        let discovered = discover_host_binary_in(
            Some(override_file.clone()),
            Some(root.join("target").join("debug").join("test_exe")),
            root,
            true,
        );
        assert_eq!(
            discovered,
            Some(override_file),
            "explicit env override must take precedence"
        );

        // Env override specifying bundle directory
        let discovered_bundle_dir = discover_host_binary_in(
            Some(bundle_dir),
            Some(root.join("target").join("debug").join("test_exe")),
            root,
            true,
        );
        assert_eq!(
            discovered_bundle_dir,
            Some(bundle_file),
            "explicit env override pointing to .app must resolve Contents/MacOS/float-plugin-host"
        );
    }

    #[test]
    fn fallback_to_raw_binary_when_bundle_missing() {
        let temp_dir = TestTempDir::new("test_fallback_raw");
        let root = temp_dir.path();

        let raw_dir = root.join("target").join("debug");
        std::fs::create_dir_all(&raw_dir).expect("create raw dir");
        let raw_file = raw_dir.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw_file, b"raw").expect("write raw binary");

        let fake_exe = raw_dir.join("deps").join("float_plugin_sandbox_test");

        let discovered = discover_host_binary_in(None, Some(fake_exe), root, true);
        assert_eq!(
            discovered,
            Some(raw_file),
            "must fall back to raw binary when bundle is not present even on macOS"
        );
    }

    #[test]
    fn installed_helper_under_release_directory_is_found() {
        let temp = TestTempDir::new("installed_release_path");
        let bin = temp.path().join("release/Float/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let raw = bin.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, b"installed helper").unwrap();
        assert_eq!(
            discover_host_binary_in(None, Some(bin.join("float-desktop")), temp.path(), false),
            Some(raw)
        );
    }
}

#[cfg(test)]
mod clap_initial_trust_tests {
    use super::*;
    fn ready() -> SandboxGainChain {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.clap_child = true;
        chain.set_health(PluginHealth::Available);
        let generation = chain
            .transport
            .atomic_u32(PARAMETER_DOMAIN_KIND)
            .load(Ordering::SeqCst);
        assert!(
            chain
                .clap_initial
                .set(ClapInitialValues {
                    generation,
                    state: Some("a".into()),
                    values: [(0, 0.5)].into_iter().collect()
                })
                .is_ok()
        );
        chain.set_reflected_state(Some("a".into()));
        assert_eq!(chain.clap_initial_value(Some("a"), 0), Some(0.5));
        chain
    }
    #[test]
    fn clap_reserved_flush_releases_on_failure_and_unwind() {
        let mut chain = ready();
        chain
            .clap_pending
            .push((AtomicU64::new(7), AtomicU64::new(0)));
        let event = SandboxParameterEvent {
            parameter_id: 7,
            sample_offset: 0,
            value: 0.5,
        };
        let stage = || chain.stage_clap_edit(event, false, None).unwrap();
        let key = &chain.clap_pending[0].0;
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _flush = stage();
                panic!("cancel batch");
            }))
            .is_err()
        );
        assert_eq!(key.load(Ordering::Acquire), u64::MAX);
        assert!(chain.clap_edit_replacement_ready(Some("a")));
        assert!(chain.clap_edits_delivered());
        let flush = stage();
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        assert!(!chain.clap_edits_delivered());
        chain.drain_clap_parameters();
        assert_eq!(key.load(Ordering::Acquire), CLAP_RESERVED);
        let (tx, commands) = std::sync::mpsc::sync_channel(2);
        let (responses, rx) = std::sync::mpsc::channel();
        *chain.control_tx.lock().unwrap() = Some(tx);
        *chain.control_rx.lock().unwrap() = Some(rx);
        responses.send("error invalid parameter".into()).unwrap();
        flush();
        assert_eq!(commands.try_recv().unwrap().0, "flush 7 0.5\n");
        assert!(chain.clap_delivery_failed());
        assert_eq!(key.load(Ordering::Acquire), u64::MAX);
        responses.send("ok pending".into()).unwrap();
        let next = SandboxParameterEvent {
            value: 0.75,
            ..event
        };
        chain.stage_clap_edit(next, false, None).unwrap()();
        assert_eq!(key.load(Ordering::Acquire), 7);
        assert_eq!(
            chain.clap_pending[0].1.load(Ordering::Acquire),
            next.value.to_bits()
        );
    }
    #[test]
    fn clap_edit_replacement_distinguishes_pending_restore_origins() {
        let mut chain = ready();
        let generation = chain
            .transport
            .atomic_u32(PARAMETER_DOMAIN_KIND)
            .load(Ordering::SeqCst);
        chain
            .clap_pending
            .push((AtomicU64::new(0), AtomicU64::new(0)));
        chain
            .clap_restoring
            .lock()
            .unwrap()
            .insert(0, Some(generation));
        assert!(chain.clap_edit_replacement_ready(Some("a")));
        chain.clap_restoring.lock().unwrap().insert(0, None);
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        chain.clap_pending[0].0.store(u64::MAX, Ordering::Release);
        assert!(chain.clap_edit_replacement_ready(Some("a")));
    }

    #[test]
    fn clap_edit_replacement_rejects_unhealthy_or_uncertain_source() {
        assert!(ready().clap_edit_replacement_ready(Some("a")));
        let chain = ready();
        chain.set_health(PluginHealth::Crashed);
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        let chain = ready();
        chain.clap_delivery_failed.store(true, Ordering::Release);
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        let chain = ready();
        chain.capture_gap_latched.store(true, Ordering::Release);
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        let chain = ready();
        chain
            .recovery_phase
            .store(RECOVERY_RUNNING + 1, Ordering::Release);
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        let chain = ready();
        chain.editor_opened.store(true, Ordering::Release);
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        let chain = ready();
        chain
            .transport
            .uncertain_parameter_sequence()
            .store(1, Ordering::Release);
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
    }

    #[test]
    fn clap_edit_receipt_rejects_claimed_value() {
        let mut chain = ready();
        chain.clap_restoring.lock().unwrap().insert(0, None);
        // The callback has claimed the entry but not staged it in the ring yet.
        chain
            .clap_pending
            .push((AtomicU64::new(u64::MAX - 1), AtomicU64::new(0)));
        assert!(!chain.clap_edit_replacement_ready(Some("a")));
        assert_eq!(chain.clap_restoring.lock().unwrap().get(&0), Some(&None));
        chain.clap_pending[0].0.store(u64::MAX, Ordering::Release);
        assert!(chain.clap_edit_replacement_ready(Some("a")));
    }

    #[test]
    fn clap_edit_receipt_requires_every_input_slot_empty() {
        let chain = ready();
        for slot in 0..SANDBOX_RING_BLOCKS {
            for owner in [
                protocol_v2::SlotOwner::Writing,
                protocol_v2::SlotOwner::Ready,
                protocol_v2::SlotOwner::Reading,
            ] {
                chain.clap_restoring.lock().unwrap().insert(0, None);
                // Keep both sequence counters equal to isolate the ownership check.
                chain.transport.input_owner_store(slot, owner);
                assert!(!chain.clap_edit_replacement_ready(Some("a")));
                assert_eq!(chain.clap_restoring.lock().unwrap().get(&0), Some(&None));
                chain
                    .transport
                    .input_owner_store(slot, protocol_v2::SlotOwner::Empty);
                assert!(chain.clap_edit_replacement_ready(Some("a")));
            }
        }
    }

    #[test]
    fn clap_edit_receipt_preserves_lane_marker() {
        let chain = ready();
        let generation = chain
            .transport
            .atomic_u32(PARAMETER_DOMAIN_KIND)
            .load(Ordering::SeqCst);
        chain
            .clap_restoring
            .lock()
            .unwrap()
            .extend([(0, None), (1, Some(generation))]);
        assert!(chain.clap_edit_replacement_ready(Some("a")));
        let ids = chain.clap_restoring.lock().unwrap();
        assert!(!ids.contains_key(&0));
        assert_eq!(ids.get(&1), Some(&Some(generation)));
    }

    #[test]
    fn clap_edit_confirmed_restore_does_not_depend_on_later_blocks() {
        let mut chain = ready();
        chain
            .clap_pending
            .push((AtomicU64::new(u64::MAX), AtomicU64::new(0)));
        chain.clap_restoring.lock().unwrap().insert(0, None);
        chain.push_transport_info(SandboxTransportInfo::default());
        let seq = chain.advance_input_sequence().unwrap();
        chain.capture_legacy_context(seq, 64);
        chain
            .transport
            .write_input(seq, 64, &chain.input_block, true, None);
        assert!(
            !chain.clap_edit_replacement_ready(Some("a")),
            "restore is not confirmed yet"
        );
        chain.process_locally(seq, 64);
        assert!(chain.clap_edit_replacement_ready(Some("a")));
        chain.push_transport_info(SandboxTransportInfo::default());
        let next = chain.advance_input_sequence().unwrap();
        chain.capture_legacy_context(next, 64);
        chain
            .transport
            .write_input(next, 64, &chain.input_block, true, None);
        assert!(chain.settled_control_input_sequence().is_none());
        assert!(
            chain.clap_edit_replacement_ready(Some("a")),
            "a later, unrelated block is not part of this restore"
        );
    }

    #[test]
    fn clap_edit_queue_capacity_counts_new_ids_only() {
        let mut chain = ready();
        chain.clap_pending = (0..MAX_BLOCK_PARAM_EVENTS)
            .map(|index| {
                (
                    AtomicU64::new(if index == 0 { 0 } else { u64::MAX }),
                    AtomicU64::new(0),
                )
            })
            .collect();
        assert!(chain.can_queue_clap_parameters(0..256));
        assert!(!chain.can_queue_clap_parameters(1..257));
        assert!(chain.can_queue_clap_parameters(1..256));
    }

    #[test]
    fn pending_release_never_masks_delivery_failure() {
        let mut chain = ready();
        let generation = chain
            .transport
            .atomic_u32(PARAMETER_DOMAIN_KIND)
            .load(Ordering::SeqCst);
        chain
            .clap_restoring
            .lock()
            .unwrap()
            .insert(0, Some(generation));
        chain
            .clap_pending
            .push((AtomicU64::new(0), AtomicU64::new(0)));
        assert!(chain.pending_clap_lanes_only());
        chain.clap_delivery_failed.store(true, Ordering::Release);
        assert!(!chain.pending_clap_lanes_only());
    }
    #[test]
    fn changed_state() {
        let chain = ready();
        chain.set_reflected_state(Some("b".into()));
        assert_eq!(chain.clap_initial_value(Some("b"), 0), None);
        assert_eq!(chain.clap_initial_value(Some("a"), 0), None);
    }
    #[test]
    fn uncertain_retirement() {
        let chain = ready();
        chain
            .transport
            .uncertain_parameter_sequence()
            .store(1, Ordering::Release);
        assert_eq!(chain.clap_initial_value(Some("a"), 0), None);
    }
    #[test]
    fn failed_delivery() {
        let chain = ready();
        chain.clap_delivery_failed.store(true, Ordering::Release);
        assert_eq!(chain.clap_initial_value(Some("a"), 0), None);
    }
    #[test]
    fn unhealthy_tenant() {
        let chain = ready();
        chain.set_health(PluginHealth::Crashed);
        assert_eq!(chain.clap_initial_value(Some("a"), 0), None);
    }
}

#[cfg(test)]
mod editor_open_capture_tests {
    use super::*;

    #[test]
    fn only_successful_editor_responses_allow_state_capture() {
        for open_window in [false, true] {
            for response in ["error no_view", "ok 640 480"] {
                let mut chain = SandboxGainChain::local_fallback(0);
                chain.cross_process = true;
                let (request_tx, request_rx) = std::sync::mpsc::sync_channel(1);
                let (response_tx, response_rx) = std::sync::mpsc::channel();
                *chain.control_tx.lock().unwrap() = Some(request_tx);
                *chain.control_rx.lock().unwrap() = Some(response_rx);
                response_tx.send(response.to_owned()).unwrap();
                let result = if open_window {
                    chain.open_editor("Test")
                } else {
                    chain.view_create()
                };
                assert_eq!(result.is_ok(), response.starts_with("ok "));
                assert_eq!(chain.editor_was_opened(), result.is_ok());
                assert!(request_rx.try_recv().is_ok());
                // Do not ask a simulated child to quit during Drop.
                chain.cross_process = false;
            }
        }
    }
}

#[cfg(test)]
mod offline_block_result_tests {
    use super::*;

    #[test]
    fn checked_offline_result_allows_only_the_expected_priming_prefix() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
        chain.rebase_offline_render_after_warmup().unwrap();

        let priming = chain
            .process_bus_buffers_offline_block_checked(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            )
            .unwrap();
        assert!(matches!(priming, SandboxOfflineBlockOutcome::Priming(_)));

        let ready = chain
            .process_bus_buffers_offline_block_checked(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            )
            .unwrap();
        assert!(matches!(ready, SandboxOfflineBlockOutcome::Ready(_)));
    }

    #[test]
    fn checked_offline_result_reports_unhealthy_processor_instead_of_priming() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let input = SandboxBusBuffer::new(0, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);
        chain.set_health(PluginHealth::Crashed);

        assert!(matches!(
            chain.process_bus_buffers_offline_block_checked(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            ),
            Err(SandboxOfflineBlockError { .. })
        ));
    }

    #[test]
    fn checked_offline_result_rejects_invalid_bus_shapes() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let wrong_input = SandboxBusBuffer::new(1, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);

        assert!(
            chain
                .process_bus_buffers_offline_block_checked(
                    frames,
                    std::slice::from_ref(&wrong_input),
                    std::slice::from_ref(&output),
                )
                .is_err()
        );
    }

    #[test]
    fn checked_offline_result_rejects_completed_input_gap_audio() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(!chain.process_block_rt(64));
        let blocked_slot = 2 % SANDBOX_RING_BLOCKS;
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Ready);
        assert!(!chain.process_block_rt(64));
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Empty);
        let _ = chain.process_block_rt(64);
        let _ = chain.process_block_rt(64);
        assert_eq!(chain.transport.read_output_header(3).unwrap().status, 2);

        let input = SandboxBusBuffer::new(0, 2, 64);
        let output = SandboxBusBuffer::new(0, 2, 64);
        assert!(
            chain
                .process_bus_buffers_offline_block_checked(
                    64,
                    std::slice::from_ref(&input),
                    std::slice::from_ref(&output),
                )
                .is_err()
        );
    }
}

#[cfg(test)]
mod control_broker_timeout_tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};
    use std::sync::mpsc::{self, Receiver, Sender, SyncSender};

    struct BrokerFixture {
        child: std::process::Child,
        commands: Receiver<String>,
        reader: Option<std::thread::JoinHandle<()>>,
        requests: SyncSender<(String, Duration)>,
        child_responses: Sender<String>,
        responses: Receiver<String>,
        broker: Option<std::thread::JoinHandle<()>>,
    }

    impl BrokerFixture {
        fn new() -> Self {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "control_broker_timeout_tests::echo_child",
                    "--nocapture",
                ])
                .env("FLOAT_BROKER_ECHO_CHILD", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (command_tx, commands) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                for line in std::io::BufReader::new(stdout).lines() {
                    match line {
                        Ok(line) => {
                            if command_tx.send(line).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
            let (requests, request_rx) = mpsc::sync_channel(1);
            let (child_responses, child_response_rx) = mpsc::channel();
            let (response_tx, responses) = mpsc::sync_channel(1);
            let chain = SandboxGainChain::local_fallback(0);
            let broker = std::thread::spawn(move || {
                control_broker(ControlBrokerContext {
                    stdin,
                    responses_from_child: child_response_rx,
                    requests: request_rx,
                    edit_state_requests: mpsc::sync_channel(1).1,
                    responses: response_tx,
                    transport: Arc::clone(&chain.transport),
                    submission_gate: Arc::new(AtomicUsize::new(0)),
                    recovery_phase: Arc::new(AtomicUsize::new(RECOVERY_RUNNING)),
                    recovery_generation: Arc::new(AtomicU64::new(0)),
                    recovery_watermark: Arc::new(AtomicU64::new(0)),
                    recovery_render_minimum: Arc::new(AtomicU64::new(0)),
                    recovery_ack_generation: Arc::new(AtomicU64::new(0)),
                    strict_receipt_certificate: Arc::new(StrictReceiptCertificate::new()),
                    input_sequence: Arc::new(AtomicU64::new(0)),
                })
            });
            Self {
                child,
                commands,
                reader: Some(reader),
                requests,
                child_responses,
                responses,
                broker: Some(broker),
            }
        }

        fn request(&mut self, command: &str, timeout: Duration) {
            self.requests
                .send((format!("{command}\n"), timeout))
                .unwrap();
            self.await_echo(command, Duration::from_secs(2)).unwrap();
        }

        fn await_echo(
            &self,
            command: &str,
            timeout: Duration,
        ) -> Result<(), mpsc::RecvTimeoutError> {
            let deadline = Instant::now() + timeout;
            loop {
                let line = self
                    .commands
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
                if let Some(echo) = line.strip_prefix("BROKER_ECHO:") {
                    assert_eq!(echo, command);
                    return Ok(());
                }
            }
        }

        fn cleanup(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let (replacement, _) = mpsc::sync_channel(1);
            drop(std::mem::replace(&mut self.requests, replacement));
            let (_, replacement) = mpsc::sync_channel(1);
            drop(std::mem::replace(&mut self.responses, replacement));
            if let Some(broker) = self.broker.take() {
                let _ = broker.join();
            }
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
        }
    }

    impl Drop for BrokerFixture {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    #[test]
    fn echo_child() {
        if std::env::var_os("FLOAT_BROKER_ECHO_CHILD").is_none() {
            return;
        }
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        let mut stdout = stdout.lock();
        for line in stdin.lock().lines() {
            writeln!(stdout, "\nBROKER_ECHO:{}", line.unwrap()).unwrap();
            stdout.flush().unwrap();
        }
    }

    #[test]
    fn missing_echo_times_out_with_live_child_and_cleans_up() {
        let mut fixture = BrokerFixture::new();
        let started = Instant::now();
        assert_eq!(
            fixture.await_echo("dropped", Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(fixture.child.try_wait().unwrap().is_none());
        fixture.cleanup();
        assert!(fixture.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn long_command_budget_retains_late_response_and_next_command() {
        let mut fixture = BrokerFixture::new();
        fixture.request("save", Duration::from_secs(3));
        // The fake child delays its response beyond the old 750ms deadline.
        std::thread::sleep(Duration::from_millis(950));
        fixture.child_responses.send("saved\n".to_owned()).unwrap();
        assert_eq!(
            fixture
                .responses
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            "saved"
        );
        fixture.request("next", Duration::from_secs(1));
        fixture
            .child_responses
            .send("continued\n".to_owned())
            .unwrap();
        assert_eq!(
            fixture
                .responses
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            "continued"
        );
    }

    #[test]
    fn short_command_budget_closes_broker_without_response() {
        let mut fixture = BrokerFixture::new();
        fixture.request("short", Duration::from_millis(150));
        let started = Instant::now();
        assert_eq!(
            fixture.responses.recv_timeout(Duration::from_millis(600)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(started.elapsed() < Duration::from_millis(600));
    }
}

#[cfg(test)]
mod editor_event_tests {
    use super::*;

    struct SubmissionBarrierReleaseGuard<'a>(&'a std::sync::atomic::AtomicBool);

    impl Drop for SubmissionBarrierReleaseGuard<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    fn make_input_ready(transport: &SandboxTransport, sequence: u64, frames: usize) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        assert!(transport.reserve_input_slot(sequence));
        transport
            .input_frame_count(block)
            .store(frames as u32, Ordering::Release);
        transport
            .input_generation(block)
            .store(sequence, Ordering::SeqCst);
        transport
            .input_stream_epoch(block)
            .store(sequence, Ordering::Release);
        transport
            .input_render_start(block)
            .store(0, Ordering::Release);
        transport
            .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
            .store(
                (frames as u64) * u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS),
                Ordering::Release,
            );
        transport.write_v2_input(sequence, frames, None);
        assert!(transport.input_owner_cas(
            block,
            protocol_v2::SlotOwner::Writing,
            protocol_v2::SlotOwner::Ready
        ));
    }

    /// The host empties a retired slot before it writes the next block there. A
    /// child still looking for the old input must not own that slot even briefly:
    /// the host would find it taken and lose the block.
    #[test]
    fn recovering_a_reused_input_never_owns_its_slot() {
        let transport = SandboxTransport::create(0).unwrap();
        make_input_ready(&transport, 1, 64);
        transport.input_sequence().store(1, Ordering::Release);
        transport.retire_ready_inputs();
        assert!(transport.reset_input_slot(1));
        let done = AtomicBool::new(false);
        let taken = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut notes = [SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0; 3],
                }; MAX_BLOCK_PARAM_EVENTS];
                let mut params = [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS];
                for _ in 0..200_000 {
                    assert!(
                        transport
                            .read_input_events_allow_retired(
                                1,
                                &mut notes,
                                &mut params,
                                true,
                                false
                            )
                            .is_none()
                    );
                }
                done.store(true, Ordering::Release);
            });
            let mut taken = 0_u32;
            while !done.load(Ordering::Acquire) {
                taken += u32::from(
                    transport.input_owner_load(1) != protocol_v2::SlotOwner::Empty as u32,
                );
            }
            taken
        });
        assert_eq!(taken, 0);
    }

    /// Recovery only borrows an emptied slot. Leaving it `Ready` would offer the
    /// dropped input for rendering again, or block the host from reusing it.
    #[test]
    fn recovering_a_retired_input_returns_an_empty_slot_empty() {
        const FRAMES: usize = 64;
        let transport = SandboxTransport::create(0).unwrap();
        let slot = 1;
        make_input_ready(&transport, slot as u64, FRAMES);
        transport.input_sequence().store(1, Ordering::Release);
        transport.retire_ready_inputs();
        let mut notes = [SandboxMidiEvent {
            sample_offset: 0,
            data: [0; 3],
        }; MAX_BLOCK_PARAM_EVENTS];
        let mut params = [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS];
        assert!(
            transport
                .read_input_events_allow_retired(1, &mut notes, &mut params, true, false)
                .is_some()
        );
        assert_eq!(
            transport.input_owner_load(slot),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert!(transport.reserve_event_staging_slot(1 + SANDBOX_RING_BLOCKS as u64));
    }

    /// While a child recovers the events of a retired input, the host may already
    /// have published a newer block into the same slot. That block is not the one
    /// asked for, and it must stay available: nobody would ever render it again.
    #[test]
    fn recovering_a_retired_input_keeps_the_newer_block_in_its_slot() {
        const FRAMES: usize = 64;
        let transport = SandboxTransport::create(0).unwrap();
        let old = 1;
        let newer = old + SANDBOX_RING_BLOCKS as u64;
        make_input_ready(&transport, newer, FRAMES);
        transport.input_sequence().store(newer, Ordering::Release);
        transport
            .retired_input_sequence()
            .store(newer - 1, Ordering::Release);
        let mut notes = [SandboxMidiEvent {
            sample_offset: 0,
            data: [0; 3],
        }; MAX_BLOCK_PARAM_EVENTS];
        let mut params = [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS];
        assert!(
            transport
                .read_input_events_allow_retired(old, &mut notes, &mut params, true, false)
                .is_none()
        );
        assert_eq!(transport.next_pending_input_sequence(newer - 1), newer);
        assert!(transport.begin_output_block(newer));
    }

    fn transport_fixture(sequence: u32) -> SandboxTransportInfo {
        SandboxTransportInfo {
            sample_rate: 44_100.0 + f64::from(sequence),
            tempo: 60.0 + f64::from(sequence),
            project_time_samples: i64::from(sequence) * 1_000,
            project_time_music: f64::from(sequence),
            bar_position_music: f64::from(sequence) * 2.0,
            time_sig_numerator: sequence as i32,
            time_sig_denominator: 4,
            flags: TRANSPORT_FLAG_VALID | (sequence << 8),
            _reserved: [0; 3],
            cycle_start_music: f64::from(sequence) * 4.0,
            cycle_end_music: f64::from(sequence) * 8.0,
            timeline_epoch: u64::from(sequence),
        }
    }

    #[test]
    fn explicit_block_context_is_frozen_into_output_header_before_processing() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = 64;
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let context = SandboxBlockContext {
            session_id: chain.transport.session_id,
            stream_epoch: 77,
            transport_epoch: 9,
            plan_revision: 12,
            state_epoch: 13,
            render_start: 5_000,
            delivery_render_start: 5_000
                + frames as u64 * u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS),
        };
        chain.push_transport_info(transport_fixture(9));
        let _ = chain.process_bus_buffers_rt_block_with_context(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            context,
        );
        let header = chain.transport.read_output_header(1).unwrap();
        assert_eq!(header.stream_epoch, context.stream_epoch);
        assert_eq!(header.transport_epoch, context.transport_epoch);
        assert_eq!(header.plan_revision, context.plan_revision);
        assert_eq!(header.state_epoch, context.state_epoch);
        assert_eq!(header.input_render_start, context.render_start);
        assert_eq!(header.delivery_render_start, context.delivery_render_start);
    }

    #[test]
    fn multi_subspan_packet_preserves_one_request_and_original_coordinates() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = 64;
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let context = SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 77,
            transport_epoch: 9,
            plan_revision: 12,
            state_epoch: 13,
            render_start: 5_000,
            delivery_render_start: 5_000
                + frames as u64 * u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS),
        };
        let spans = [
            protocol_v2::SubspanRecord {
                frame_offset: 0,
                frames: 24,
                content_start: 1_000,
                loop_iteration: 3,
                beat_f64_bits: 4.0_f64.to_bits(),
                tempo_f64_bits: 120.0_f64.to_bits(),
                signature_numerator: 4,
                signature_denominator: 4,
                transport_flags: TRANSPORT_FLAG_VALID,
                context_validity: 1,
            },
            protocol_v2::SubspanRecord {
                frame_offset: 24,
                frames: 40,
                content_start: 0,
                loop_iteration: 4,
                beat_f64_bits: 0.0_f64.to_bits(),
                tempo_f64_bits: 90.0_f64.to_bits(),
                signature_numerator: 3,
                signature_denominator: 4,
                transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_CYCLING,
                context_validity: 1,
            },
        ];

        let before = chain.transport.input_sequence().load(Ordering::Acquire);
        assert!(valid_subspan_packet(frames, &spans));
        chain.push_transport_info(transport_fixture(9));
        let _ = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            context,
            &spans,
        );
        let after = chain.transport.input_sequence().load(Ordering::Acquire);
        let packet = (before + 1) as usize % SANDBOX_RING_BLOCKS;
        let header_offset = v2_header_offset(packet);
        assert_eq!(
            u32::from_le_bytes(
                chain.transport.mmap[header_offset + 128..header_offset + 132]
                    .try_into()
                    .unwrap()
            ),
            protocol_v2::PROTOCOL_MAJOR,
            "v2 header publication sequence {before}->{after} at packet {packet}"
        );
        let header = protocol_v2::Header::decode(
            &chain.transport.mmap[header_offset..header_offset + V2_HEADER_BYTES],
        )
        .unwrap();
        assert_eq!(
            after,
            before + 1,
            "one IPC publication covers the whole quantum"
        );
        assert_eq!(header.frames, frames as u32);
        assert_eq!(header.subspan_count, spans.len() as u32);
        assert_eq!(header.input_render_start, context.render_start);
        assert_eq!(header.delivery_render_start, context.delivery_render_start);
        for (index, expected) in spans.iter().enumerate() {
            let offset = v2_subspan_offset(packet) + index * 64;
            let actual =
                protocol_v2::SubspanRecord::decode(&chain.transport.mmap[offset..offset + 64])
                    .unwrap();
            assert_eq!(actual, *expected);
        }
        let output_header = chain.transport.read_output_header(packet).unwrap();
        assert_eq!(output_header.frames, frames as u32);
        assert_eq!(output_header.subspan_count, spans.len() as u32);
        assert_eq!(output_header.input_render_start, context.render_start);
        assert_eq!(
            output_header.delivery_render_start,
            context.delivery_render_start
        );
    }

    #[test]
    fn spawned_helper_prepared_contexts_preserve_quiesce_receipt_identity() {
        let host = discover_host_binary().expect("same-worktree rebuilt helper required");
        let chain = SandboxGainChain::spawn(host, 0).expect("spawn gain helper");
        let frames = 64;
        let inputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
        let outputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
        assert!(chain.prepare_block_context(0, 1, 2, 0).is_none());
        assert!(chain.prepare_block_context(usize::MAX, 1, 2, 0).is_none());
        assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 0);

        for expected_render_end in [frames as u64, (frames * 2) as u64] {
            chain.push_transport_info(SandboxTransportInfo {
                timeline_epoch: 1,
                ..SandboxTransportInfo::default()
            });
            let context = chain
                .prepare_block_context(frames, 1, 2, 3)
                .expect("wrapper-owned context");
            let result = chain.process_offline_block_generic(
                frames,
                inputs.as_slice(),
                &mut AtomicSinks(&outputs),
                Some(context),
                None,
            );
            assert!(result.is_ok(), "checked block result: {result:?}");
            assert_eq!(
                chain.render_cursor.load(Ordering::Acquire),
                expected_render_end
            );
        }

        let _watermark = chain.begin_activation_quiesce();
        let mut status = chain.poll_activation_quiesce_status();
        for _ in 0..1000 {
            if status != SandboxActivationQuiesceStatus::Pending {
                break;
            }
            std::thread::yield_now();
            status = chain.poll_activation_quiesce_status();
        }
        assert_eq!(status, SandboxActivationQuiesceStatus::Ready);
        let receipt = chain.transport.read_output_header(2).unwrap();
        assert_eq!(
            receipt.stream_epoch,
            chain.stream_epoch.load(Ordering::Acquire)
        );
        assert_eq!(receipt.transport_epoch, 1);
        assert_eq!(receipt.plan_revision, 2);
        assert_eq!(receipt.state_epoch, 3);
        assert_eq!(
            receipt.input_render_start + u64::from(receipt.frames),
            chain.render_cursor.load(Ordering::Acquire)
        );

        chain.resume_activation_quiesce();
        let resumed = chain.prepare_block_context(frames, 1, 2, 0).unwrap();
        assert_eq!(resumed.stream_epoch, receipt.stream_epoch);
        assert_eq!(resumed.render_start, (frames * 2) as u64);
        assert_eq!(resumed.state_epoch, 0);
    }

    #[test]
    fn spawned_helper_checked_offline_context_processes_one_multi_subspan_quantum() {
        let host = discover_host_binary().expect("same-worktree rebuilt helper required");
        let mut chain = SandboxGainChain::spawn(host, 0).expect("spawn gain helper");
        assert_eq!(
            chain.subspan_qualification(),
            SubspanQualification::DETERMINISTIC_VARIABLE
        );

        let frames = 64;
        let inputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
        let outputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
        for frame in 0..frames {
            inputs[0].left()[frame].store(1.0_f32.to_bits(), Ordering::Relaxed);
            inputs[0].right()[frame].store((-1.0_f32).to_bits(), Ordering::Relaxed);
        }
        let spans = [
            protocol_v2::SubspanRecord {
                frame_offset: 0,
                frames: 24,
                content_start: 1_000,
                loop_iteration: 0,
                beat_f64_bits: 4.0_f64.to_bits(),
                tempo_f64_bits: 120.0_f64.to_bits(),
                signature_numerator: 4,
                signature_denominator: 4,
                transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_PLAYING,
                context_validity: 1,
            },
            protocol_v2::SubspanRecord {
                frame_offset: 24,
                frames: 40,
                content_start: 0,
                loop_iteration: 1,
                beat_f64_bits: 0.0_f64.to_bits(),
                tempo_f64_bits: 60.0_f64.to_bits(),
                signature_numerator: 3,
                signature_denominator: 4,
                transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_CYCLING,
                context_validity: 1,
            },
        ];
        let context = SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 7,
            transport_epoch: 1,
            plan_revision: 2,
            state_epoch: 3,
            render_start: 0,
            delivery_render_start: 64,
        };

        chain.push_transport_info(SandboxTransportInfo {
            timeline_epoch: 1,
            ..SandboxTransportInfo::default()
        });
        assert!(matches!(
            chain.process_bus_buffers_offline_block_checked_with_context_and_subspans(
                frames, &inputs, &outputs, context, &spans,
            ),
            Ok(SandboxOfflineBlockOutcome::Priming(_))
        ));
        assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 1);

        chain.push_transport_info(SandboxTransportInfo {
            timeline_epoch: 1,
            ..SandboxTransportInfo::default()
        });
        let next_context = SandboxBlockContext {
            render_start: 64,
            delivery_render_start: 128,
            ..context
        };
        assert!(matches!(
            chain.process_bus_buffers_offline_block_checked_with_context_and_subspans(
                frames,
                &inputs,
                &outputs,
                next_context,
                &spans,
            ),
            Ok(SandboxOfflineBlockOutcome::Ready(_))
        ));
        assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 2);
        for frame in 0..frames {
            let expected = if frame < 24 { 1.0_f32 } else { 0.1546875_f32 };
            assert_eq!(
                f32::from_bits(outputs[0].left()[frame].load(Ordering::Relaxed)),
                expected,
                "left frame {frame}"
            );
            assert_eq!(
                f32::from_bits(outputs[0].right()[frame].load(Ordering::Relaxed)),
                -expected,
                "right frame {frame}"
            );
        }
        let output_header = chain.transport.read_output_header(1).unwrap();
        assert_eq!(output_header.stream_epoch, 7);
        assert_eq!(output_header.transport_epoch, 1);
        assert_eq!(output_header.plan_revision, 2);
        assert_eq!(output_header.state_epoch, 3);
        assert_eq!(output_header.input_render_start, 0);
        assert_eq!(output_header.delivery_render_start, 64);
        assert_eq!(output_header.frames, 64);
        assert_eq!(output_header.subspan_count, 2);

        let mut gap = spans;
        gap[1].frame_offset = 25;
        assert!(
            chain
                .process_bus_buffers_offline_block_checked_with_context_and_subspans(
                    frames,
                    &inputs,
                    &outputs,
                    next_context,
                    &gap,
                )
                .is_err()
        );
        assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 2);

        chain.subspan_qualification = SubspanQualification::default();
        assert_eq!(
            chain.subspan_qualification(),
            SubspanQualification::default()
        );
        assert!(
            chain
                .process_bus_buffers_offline_block_checked_with_context_and_subspans(
                    frames,
                    &inputs,
                    &outputs,
                    next_context,
                    &spans,
                )
                .is_err()
        );
        assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 2);
    }

    #[test]
    fn subspan_packet_validation_rejects_gaps_overflow_unknown_context_and_capacity() {
        let record = protocol_v2::SubspanRecord {
            frame_offset: 0,
            frames: 32,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        };
        assert!(valid_subspan_packet(32, &[record]));

        let mut gap = record;
        gap.frame_offset = 1;
        assert!(!valid_subspan_packet(32, &[gap]));
        let mut zero = record;
        zero.frames = 0;
        assert!(!valid_subspan_packet(32, &[zero]));
        let mut overflow = record;
        overflow.content_start = i64::MAX - 8;
        assert!(!valid_subspan_packet(32, &[overflow]));
        let mut invalid_context = record;
        invalid_context.context_validity = 2;
        assert!(!valid_subspan_packet(32, &[invalid_context]));
        let too_many = [record; V2_SUBSPAN_CAPACITY + 1];
        assert!(!valid_subspan_packet(32, &too_many));
        assert!(!valid_subspan_packet(33, &[record]));
    }

    #[test]
    fn malformed_subspan_packet_is_rejected_before_ipc_publication() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = 64;
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let invalid = [protocol_v2::SubspanRecord {
            frame_offset: 1,
            frames: 63,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        }];
        let context = SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 1,
            transport_epoch: 0,
            plan_revision: 0,
            state_epoch: 0,
            render_start: 0,
            delivery_render_start: frames as u64,
        };
        let before = chain.transport.input_sequence().load(Ordering::Acquire);
        let result = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            context,
            &invalid,
        );
        let after = chain.transport.input_sequence().load(Ordering::Acquire);
        assert!(!result.ready);
        assert_eq!(after, before);
        assert!((0..frames).all(|frame| {
            output.left()[frame].load(Ordering::Relaxed) == 0
                && output.right()[frame].load(Ordering::Relaxed) == 0
        }));
    }

    #[test]
    fn malformed_spans_clear_the_previous_extent_and_invalidate_it() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let outputs = [
            SandboxBusBuffer::new(0, 2, chain.block_frames()),
            SandboxBusBuffer::new(1, 1, chain.block_frames()),
        ];
        let invalid = [protocol_v2::SubspanRecord {
            frame_offset: 1,
            frames: 63,
            content_start: -64,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        }];
        let fill = |value: f32| {
            for output in &outputs {
                for frame in 0..128 {
                    output.left()[frame].store(value.to_bits(), Ordering::Relaxed);
                    if output.channels() == 2 {
                        output.right()[frame].store(value.to_bits(), Ordering::Relaxed);
                    }
                }
            }
        };
        let context = |render_start: u64, frames: usize| SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 1,
            transport_epoch: 0,
            plan_revision: 0,
            state_epoch: 0,
            render_start,
            delivery_render_start: render_start
                + (frames * SANDBOX_TRANSPORT_LATENCY_BLOCKS as usize) as u64,
        };
        let before = chain.transport.input_sequence().load(Ordering::Acquire);
        chain.last_block_frames.store(128, Ordering::Release);
        chain.last_block_valid.store(true, Ordering::Release);
        fill(0.75);
        let short = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            64,
            std::slice::from_ref(&input),
            &outputs,
            context(0, 64),
            &invalid,
        );
        assert!(!short.ready);
        assert_eq!(short.output_frames, 128);
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            before
        );
        assert!(outputs.iter().all(|output| {
            (0..128).all(|frame| {
                output.left()[frame].load(Ordering::Relaxed) == 0
                    && output
                        .right()
                        .get(frame)
                        .is_none_or(|sample| sample.load(Ordering::Relaxed) == 0)
            })
        }));
        assert!(!chain.last_block_valid.load(Ordering::Acquire));

        fill(0.5);
        chain.last_block_frames.store(128, Ordering::Release);
        chain.last_block_valid.store(true, Ordering::Release);
        let empty = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            0,
            std::slice::from_ref(&input),
            &outputs,
            context(0, 0),
            &[],
        );
        assert!(!empty.ready);
        assert_eq!(empty.output_frames, 128);
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            before
        );
        assert!(outputs.iter().all(|output| {
            (0..128).all(|frame| {
                output.left()[frame].load(Ordering::Relaxed) == 0
                    && output
                        .right()
                        .get(frame)
                        .is_none_or(|sample| sample.load(Ordering::Relaxed) == 0)
            })
        }));
        assert!(!chain.last_block_valid.load(Ordering::Acquire));

        let valid = protocol_v2::SubspanRecord {
            frame_offset: 0,
            frames: 128,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        };
        let next = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            128,
            std::slice::from_ref(&input),
            &outputs,
            context(128, 128),
            &[valid],
        );
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            before + 1
        );
        assert!(!next.ready);
        assert!(outputs.iter().all(|output| {
            (0..128).all(|frame| {
                output.left()[frame].load(Ordering::Relaxed) == 0
                    && output
                        .right()
                        .get(frame)
                        .is_none_or(|sample| sample.load(Ordering::Relaxed) == 0)
            })
        }));
    }

    #[derive(Debug, PartialEq)]
    struct MalformedExtentPublicationSnapshot {
        session: u64,
        submitted: u64,
        published: u64,
        completed: u64,
        adopted: u64,
        render_cursor: u64,
        gain_bits: u64,
        input_headers: Vec<Vec<u8>>,
        output_headers: Vec<Vec<u8>>,
        parameters: Vec<(u32, i32, u64)>,
        midi: Vec<SandboxMidiEvent>,
    }

    fn malformed_extent_snapshot(chain: &SandboxGainChain) -> MalformedExtentPublicationSnapshot {
        let next = chain.input_sequence.load(Ordering::Acquire) + 1;
        let slot = next as usize % SANDBOX_RING_BLOCKS;
        let count = chain
            .transport
            .param_event_count(slot)
            .load(Ordering::Acquire) as usize;
        MalformedExtentPublicationSnapshot {
            session: chain.ipc_session_id(),
            submitted: chain.input_sequence.load(Ordering::Acquire),
            published: chain.transport.input_sequence().load(Ordering::Acquire),
            completed: chain.transport.output_sequence().load(Ordering::Acquire),
            adopted: chain.output_sequence.load(Ordering::Acquire),
            render_cursor: chain.render_cursor.load(Ordering::Acquire),
            gain_bits: chain.transport.gain_bits().load(Ordering::Acquire),
            // Local synchronous fixture: no peer can mutate these bytes. Include
            // all slots and owner words, not just the latest decoded request.
            input_headers: (0..SANDBOX_RING_BLOCKS)
                .map(|slot| {
                    let start = v2_header_offset(slot);
                    chain.transport.mmap[start..start + V2_HEADER_BYTES].to_vec()
                })
                .collect(),
            output_headers: (0..SANDBOX_RING_BLOCKS)
                .map(|slot| {
                    let start = output_header_offset(slot);
                    chain.transport.mmap[start..start + V2_HEADER_BYTES].to_vec()
                })
                .collect(),
            parameters: (0..count)
                .map(|index| {
                    (
                        chain
                            .transport
                            .param_event_id(slot, index)
                            .load(Ordering::Acquire),
                        chain
                            .transport
                            .param_event_offset(slot, index)
                            .load(Ordering::Acquire),
                        chain
                            .transport
                            .param_event_value(slot, index)
                            .load(Ordering::Acquire),
                    )
                })
                .collect(),
            midi: chain.queued_midi_events_for_test(),
        }
    }

    fn malformed_extent_queue_controls(chain: &SandboxGainChain) {
        // Two distinguishable points protect the ordered control/curve payload,
        // not merely its count. This deterministic adapter exposes point events,
        // not a native curve object. Final gain is unity for the audio oracle.
        for (sample_offset, value) in [(3, 0.5), (11, 1.0)] {
            assert!(chain.push_parameter_event(SandboxParameterEvent {
                sample_offset,
                parameter_id: 0,
                value,
            }));
        }
        assert!(chain.push_midi_event(SandboxMidiEvent {
            sample_offset: 7,
            data: [0xB0, 64, 127],
        }));
    }

    fn malformed_extent_span(frames: usize) -> protocol_v2::SubspanRecord {
        protocol_v2::SubspanRecord {
            frame_offset: 0,
            frames: frames as u32,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        }
    }

    fn malformed_extent_context(
        chain: &SandboxGainChain,
        render_start: u64,
        frames: usize,
    ) -> SandboxBlockContext {
        SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 1,
            transport_epoch: 0,
            plan_revision: 0,
            state_epoch: 0,
            render_start,
            delivery_render_start: render_start
                + frames as u64 * u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS),
        }
    }

    fn malformed_extent_assert_zero(output: &SandboxBusBuffer, frames: usize) {
        for (channel, samples) in [output.left(), output.right()].into_iter().enumerate() {
            for (frame, sample) in samples.iter().take(frames).enumerate() {
                assert_eq!(
                    sample.load(Ordering::Relaxed),
                    0,
                    "channel={channel} frame={frame}"
                );
            }
        }
    }

    #[test]
    fn malformed_subspans_after_real_local_block_clear_extent_without_publication() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = 128;
        assert_eq!(chain.block_frames(), frames);
        let input = SandboxBusBuffer::new(0, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);
        for frame in 0..frames {
            input.left()[frame].store(0.75_f32.to_bits(), Ordering::Relaxed);
            input.right()[frame].store((-0.25_f32).to_bits(), Ordering::Relaxed);
        }
        let prime = chain.process_bus_buffers_rt_block(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert_eq!(
            prime,
            SandboxBusBlock {
                output_frames: 0,
                ready: false
            }
        );
        assert_eq!(chain.last_block_frames.load(Ordering::Acquire), frames);
        assert!(chain.last_block_valid.load(Ordering::Acquire));
        let old_header = chain.transport.read_output_header(1).unwrap();
        assert_eq!(old_header.request_id, 1);
        assert_eq!(old_header.session_id, chain.ipc_session_id());
        assert_eq!(old_header.frames, 128);
        assert_eq!(old_header.input_render_start, 0);
        assert_eq!(old_header.delivery_render_start, 128);
        assert_eq!(chain.transport.bus_output_frame(1, 0, 127), (0.75, -0.25));
        malformed_extent_queue_controls(&chain);
        let frozen = malformed_extent_snapshot(&chain);
        assert_eq!(
            (
                frozen.submitted,
                frozen.published,
                frozen.completed,
                frozen.adopted
            ),
            (1, 1, 1, 0)
        );
        assert_eq!(
            frozen.parameters,
            vec![(0, 3, 0.5_f64.to_bits()), (0, 11, 1.0_f64.to_bits())]
        );
        assert_eq!(frozen.midi.len(), 1);
        let mut malformed = malformed_extent_span(64);
        malformed.frame_offset = 1;
        malformed.frames = 63;
        for (current, previous) in [(64, 128), (0, 64)] {
            // First rejection poisons 128; second only the active 64. Preserve
            // the cleared old tail instead of inventing a high-water contract.
            for samples in [output.left(), output.right()] {
                for sample in samples.iter().take(previous) {
                    sample.store(0.8_f32.to_bits(), Ordering::Relaxed);
                }
            }
            let result = chain.process_bus_buffers_rt_block_with_context_and_subspans(
                current,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
                malformed_extent_context(&chain, 128, current),
                &[malformed],
            );
            assert!(!result.ready);
            assert_eq!(result.output_frames, previous, "current={current}");
            assert_eq!(chain.last_block_frames.load(Ordering::Acquire), current);
            assert!(!chain.last_block_valid.load(Ordering::Acquire));
            malformed_extent_assert_zero(&output, frames);
            assert_eq!(malformed_extent_snapshot(&chain), frozen);
            assert_eq!(chain.transport.read_output_header(1).unwrap(), old_header);
        }
        // Distinguish result2 from old result1, and result2 from current input3.
        for frame in 0..frames {
            input.left()[frame].store(0.375_f32.to_bits(), Ordering::Relaxed);
            input.right()[frame].store(0.5_f32.to_bits(), Ordering::Relaxed);
        }
        let successor = chain.process_bus_buffers_rt_block(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert_eq!(
            successor,
            SandboxBusBlock {
                output_frames: 0,
                ready: false
            }
        );
        malformed_extent_assert_zero(&output, frames);
        assert_eq!(chain.output_sequence.load(Ordering::Acquire), 0);
        assert_eq!(chain.input_sequence.load(Ordering::Acquire), 2);
        assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 2);
        assert_eq!(chain.transport.output_sequence().load(Ordering::Acquire), 2);
        assert!(chain.queued_midi_events_for_test().is_empty());
        let packet = 2 % SANDBOX_RING_BLOCKS;
        let start = v2_header_offset(packet);
        let header =
            protocol_v2::Header::decode(&chain.transport.mmap[start..start + V2_HEADER_BYTES])
                .unwrap();
        assert_eq!(header.request_id, 2);
        assert_eq!(header.session_id, frozen.session);
        assert_eq!(header.frames, 128);
        assert_eq!(header.input_render_start, 128);
        assert_eq!(header.delivery_render_start, 256);
        assert_eq!(header.event_count, 3);
        for (index, offset, bits) in [(0, 3, 0.5_f64.to_bits()), (1, 11, 1.0_f64.to_bits())] {
            let start = v2_event_record_offset(packet, index);
            let event =
                protocol_v2::EventRecord::decode(&chain.transport.mmap[start..start + 40]).unwrap();
            assert_eq!(event.kind, protocol_v2::EVENT_PARAMETER_POINT);
            assert_eq!(event.key, 0);
            assert_eq!(event.sample_offset, offset);
            assert_eq!(event.value_bits, bits);
        }
        let start = v2_event_record_offset(packet, 2);
        let midi =
            protocol_v2::EventRecord::decode(&chain.transport.mmap[start..start + 40]).unwrap();
        assert_eq!(midi.kind, protocol_v2::EVENT_MIDI1_CHANNEL_MESSAGE);
        assert_eq!(midi.sample_offset, 7);
        assert_eq!(midi.extra_bytes, 3);
        let start = v2_event_extra_offset(packet) + midi.extra_offset as usize;
        assert_eq!(&chain.transport.mmap[start..start + 3], &[0xB0, 64, 127]);
        let result2 = chain.transport.read_output_header(packet).unwrap();
        assert_eq!(result2.request_id, 2);
        assert_eq!(result2.session_id, frozen.session);
        assert_eq!(result2.delivery_render_start, 256);
        assert_eq!(result2.frames, 128);
        for frame in 0..frames {
            input.left()[frame].store((-0.125_f32).to_bits(), Ordering::Relaxed);
            input.right()[frame].store(0.875_f32.to_bits(), Ordering::Relaxed);
        }
        let healthy = chain.process_bus_buffers_rt_block(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert_eq!(
            healthy,
            SandboxBusBlock {
                output_frames: 128,
                ready: true
            }
        );
        assert_eq!(chain.output_sequence.load(Ordering::Acquire), 2);
        assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 3);
        assert_eq!(chain.transport.output_sequence().load(Ordering::Acquire), 3);
        for frame in 0..frames {
            assert_eq!(
                output.left()[frame].load(Ordering::Relaxed),
                0.375_f32.to_bits()
            );
            assert_eq!(
                output.right()[frame].load(Ordering::Relaxed),
                0.5_f32.to_bits()
            );
        }
    }

    fn assert_malformed_extent_geometry(previous: usize, current: usize, invalid_context: bool) {
        let chain = SandboxGainChain::local_fallback(0);
        let capacity = chain.block_frames();
        let input = SandboxBusBuffer::new(0, 2, capacity);
        let output = SandboxBusBuffer::new(0, 2, capacity);
        for frame in 0..capacity {
            input.left()[frame].store(0.75_f32.to_bits(), Ordering::Relaxed);
            input.right()[frame].store((-0.25_f32).to_bits(), Ordering::Relaxed);
        }
        if previous != 0 {
            let prime = chain.process_bus_buffers_rt_block(
                previous,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            );
            assert_eq!(
                prime,
                SandboxBusBlock {
                    output_frames: 0,
                    ready: false
                }
            );
            let header = chain.transport.read_output_header(1).unwrap();
            assert_eq!(header.request_id, 1);
            assert_eq!(header.frames as usize, previous);
            assert_eq!(header.session_id, chain.ipc_session_id());
            assert_eq!(
                chain.transport.bus_output_frame(1, 0, previous - 1),
                (0.75, -0.25)
            );
        }
        assert_eq!(chain.last_block_frames.load(Ordering::Acquire), previous);
        malformed_extent_queue_controls(&chain);
        let frozen = malformed_extent_snapshot(&chain);
        let cleanup_extent = previous.max(current).min(capacity);
        // Fill ONLY the independently required cleanup range. The old tail is
        // already zero and must stay zero; neither a full-capacity mandate nor
        // a left-only chain().take(capacity) oracle is introduced.
        for samples in [output.left(), output.right()] {
            for sample in samples.iter().take(cleanup_extent) {
                sample.store(0.8_f32.to_bits(), Ordering::Relaxed);
            }
        }
        let mut span = malformed_extent_span(current);
        let mut context = malformed_extent_context(&chain, frozen.render_cursor, current);
        if current != 0 && current <= capacity {
            // Positive admission control before introducing exactly one defect.
            assert!(valid_context_subspan_packet(
                current,
                capacity,
                chain.ipc_session_id(),
                chain.subspan_qualification,
                context,
                &[span],
            ));
        }
        if invalid_context {
            context.session_id ^= 1;
            assert!(valid_subspan_packet(current, &[span]));
        } else if current != 0 {
            // Valid scalar/control input geometry, but first span has a gap.
            // This isolates partition refusal rather than an unrelated context.
            span.frame_offset = 1;
            span.frames = (current - 1) as u32;
            assert_eq!(context.session_id, chain.ipc_session_id());
            assert_eq!(
                context.delivery_render_start,
                context.render_start + current as u64
            );
        }
        assert!(!valid_context_subspan_packet(
            current,
            capacity,
            chain.ipc_session_id(),
            chain.subspan_qualification,
            context,
            &[span],
        ));
        let result = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            current,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            context,
            &[span],
        );
        // Cleanup extent and FIFO accounting are distinct independent oracles.
        // Leave the predicted rising-case failure strict; never change this to
        // max(previous,current) merely to get a GREEN.
        malformed_extent_assert_zero(&output, cleanup_extent);
        malformed_extent_assert_zero(&output, capacity);
        assert!(!result.ready);
        assert_eq!(
            chain.last_block_frames.load(Ordering::Acquire),
            current.min(capacity)
        );
        assert!(!chain.last_block_valid.load(Ordering::Acquire));
        assert_eq!(malformed_extent_snapshot(&chain), frozen);
        assert_eq!(
            result.output_frames,
            previous.min(capacity),
            "logical FIFO extent must not equal cleanup extent: previous={previous} current={current} cleanup={cleanup_extent}"
        );
        // All geometries must resume with a new real publication, never with
        // the cached pre-refusal result. Callback accounting is still current.
        for frame in 0..capacity {
            input.left()[frame].store(0.375_f32.to_bits(), Ordering::Relaxed);
            input.right()[frame].store(0.5_f32.to_bits(), Ordering::Relaxed);
        }
        let next = chain.process_bus_buffers_rt_block(
            capacity,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert_eq!(
            next,
            SandboxBusBlock {
                output_frames: current.min(capacity),
                ready: false
            }
        );
        malformed_extent_assert_zero(&output, capacity);
        let new_request = frozen.published + 1;
        assert_eq!(chain.input_sequence.load(Ordering::Acquire), new_request);
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            new_request
        );
        assert_eq!(
            chain.transport.output_sequence().load(Ordering::Acquire),
            new_request
        );
        assert_eq!(
            chain.output_sequence.load(Ordering::Acquire),
            frozen.adopted
        );
        assert!(chain.queued_midi_events_for_test().is_empty());
        let slot = new_request as usize % SANDBOX_RING_BLOCKS;
        let start = v2_header_offset(slot);
        let packet =
            protocol_v2::Header::decode(&chain.transport.mmap[start..start + V2_HEADER_BYTES])
                .unwrap();
        assert_eq!(packet.request_id, new_request);
        assert_eq!(packet.session_id, frozen.session);
        assert_eq!(packet.frames as usize, capacity);
        assert_eq!(packet.event_count, 3);
        assert_eq!(packet.input_render_start, frozen.render_cursor);
        assert_eq!(
            packet.delivery_render_start,
            frozen.render_cursor + capacity as u64
        );
        let ready = chain.process_bus_buffers_rt_block(
            capacity,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert_eq!(
            ready,
            SandboxBusBlock {
                output_frames: capacity,
                ready: true
            }
        );
        assert_eq!(chain.output_sequence.load(Ordering::Acquire), new_request);
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            new_request + 1
        );
        assert_eq!(
            chain.transport.output_sequence().load(Ordering::Acquire),
            new_request + 1
        );
        for frame in 0..capacity {
            assert_eq!(
                output.left()[frame].load(Ordering::Relaxed),
                0.375_f32.to_bits()
            );
            assert_eq!(
                output.right()[frame].load(Ordering::Relaxed),
                0.5_f32.to_bits()
            );
        }
    }

    #[test]
    fn malformed_subspans_rising_callback_does_not_push_cleanup_extent_to_fifo() {
        assert_malformed_extent_geometry(64, 128, false);
    }

    #[test]
    fn malformed_subspans_zero_to_nonzero_has_zero_logical_output_extent() {
        assert_malformed_extent_geometry(0, 64, false);
    }

    #[test]
    fn malformed_subspans_shrinking_callback_preserves_old_tail_and_controls() {
        assert_malformed_extent_geometry(128, 64, false);
    }

    #[test]
    fn malformed_subspans_zero_callback_returns_preceding_extent() {
        assert_malformed_extent_geometry(64, 0, false);
    }

    #[test]
    fn malformed_subspans_equal_callback_preserves_publication() {
        assert_malformed_extent_geometry(64, 64, false);
    }

    #[test]
    fn malformed_subspans_overcapacity_keeps_bounded_callback_accounting() {
        assert_malformed_extent_geometry(64, DEFAULT_SANDBOX_BLOCK_FRAMES + 1, false);
    }

    #[test]
    fn malformed_subspans_invalid_context_keeps_preceding_callback_extent() {
        assert_malformed_extent_geometry(64, 128, true);
    }

    #[test]
    fn explicit_subspan_without_transport_valid_is_rejected_before_publication() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let span = protocol_v2::SubspanRecord {
            frame_offset: 0,
            frames: 64,
            content_start: -96,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: 0,
            context_validity: 1,
        };
        let context = SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 1,
            transport_epoch: 0,
            plan_revision: 0,
            state_epoch: 0,
            render_start: 0,
            delivery_render_start: 64,
        };
        let before = chain.transport.input_sequence().load(Ordering::Acquire);
        for sample in output.left().iter().chain(output.right()) {
            sample.store(0.4_f32.to_bits(), Ordering::Relaxed);
        }
        let result = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            64,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            context,
            &[span],
        );
        assert!(!result.ready);
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            before
        );
        assert!(
            output
                .left()
                .iter()
                .take(64)
                .chain(output.right().iter().take(64))
                .all(|sample| sample.load(Ordering::Relaxed) == 0)
        );

        let stopped = protocol_v2::SubspanRecord {
            transport_flags: TRANSPORT_FLAG_VALID,
            ..span
        };
        let _ = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            64,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            context,
            &[stopped],
        );
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            before + 1
        );
        assert_eq!(
            chain.transport.input_subspans(before + 1, 64).unwrap()[0],
            stopped,
            "VALID-only stopped context keeps its signed sample position"
        );
    }

    #[test]
    fn fixed_block_context_reject_fixture_keeps_legacy_full_block_and_rejects_partition() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let mut ready = ReadyMessage {
            latency: 0,
            parameters: Vec::new(),
            bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
            bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
            accepts_midi: false,
            is_instrument: false,
            offline_rendering_enabled: None,
            ipc_v2: None,
            subspan_qualification: SubspanQualification {
                prepared_frames: 64,
                min_frames: 64,
                variable_frames: false,
                strict_context: false,
            },
        };
        let chain =
            SandboxGainChain::from_transport(transport, ready.clone(), 64, None, None, None, false);
        let input = SandboxBusBuffer::new(0, 2, 64);
        let output = SandboxBusBuffer::new(0, 2, 64);
        let full = protocol_v2::SubspanRecord {
            frame_offset: 0,
            frames: 64,
            content_start: -64,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        };
        let context = |render_start| SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 1,
            transport_epoch: 0,
            plan_revision: 0,
            state_epoch: 0,
            render_start,
            delivery_render_start: render_start + 64,
        };
        let first = chain.process_bus_buffers_rt_block(
            64,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert!(!first.ready || first.output_frames == 0);
        let published = chain.transport.input_sequence().load(Ordering::Acquire);
        assert_eq!(published, 1, "qualified full prepared block publishes");

        let partition = [
            protocol_v2::SubspanRecord { frames: 24, ..full },
            protocol_v2::SubspanRecord {
                frame_offset: 24,
                frames: 40,
                content_start: -40,
                ..full
            },
        ];
        assert!(!ready.subspan_qualification.admits(&[full]));
        let processed_before_rejection = chain.transport.output_sequence().load(Ordering::Acquire);
        assert_eq!(
            processed_before_rejection, 1,
            "legacy full block ran the processor"
        );
        let rejected = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            64,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            context(64),
            &partition,
        );
        assert!(!rejected.ready);
        assert_eq!(
            chain.transport.input_sequence().load(Ordering::Acquire),
            published
        );
        assert!(!chain.last_block_valid.load(Ordering::Acquire));
        assert_eq!(
            chain.transport.output_sequence().load(Ordering::Acquire),
            processed_before_rejection
        );

        ready.subspan_qualification = SubspanQualification::default();
        assert!(!ready.subspan_qualification.admits(&partition));
        let variable = SubspanQualification::DETERMINISTIC_VARIABLE;
        assert!(variable.admits(&partition));
        let old_handshake = parse_ready_json("ready latency 0").unwrap();
        assert_eq!(
            old_handshake.subspan_qualification,
            SubspanQualification::default()
        );
        assert!(!old_handshake.subspan_qualification.admits(&partition));
    }

    #[test]
    fn native_event_offsets_rebase_to_exact_subspan_boundaries() {
        let spans = [
            protocol_v2::SubspanRecord {
                frame_offset: 0,
                frames: 24,
                content_start: 0,
                loop_iteration: 0,
                beat_f64_bits: 0.0_f64.to_bits(),
                tempo_f64_bits: 120.0_f64.to_bits(),
                signature_numerator: 4,
                signature_denominator: 4,
                transport_flags: TRANSPORT_FLAG_VALID,
                context_validity: 1,
            },
            protocol_v2::SubspanRecord {
                frame_offset: 24,
                frames: 40,
                content_start: 0,
                loop_iteration: 1,
                beat_f64_bits: 0.0_f64.to_bits(),
                tempo_f64_bits: 90.0_f64.to_bits(),
                signature_numerator: 3,
                signature_denominator: 4,
                transport_flags: TRANSPORT_FLAG_VALID,
                context_validity: 1,
            },
        ];
        assert_eq!(rebased_subspan_event_offset(0, spans[0]), Some(0));
        assert_eq!(rebased_subspan_event_offset(23, spans[0]), Some(23));
        assert_eq!(rebased_subspan_event_offset(24, spans[0]), None);
        assert_eq!(rebased_subspan_event_offset(24, spans[1]), Some(0));
        assert_eq!(rebased_subspan_event_offset(63, spans[1]), Some(39));
        assert_eq!(rebased_subspan_event_offset(64, spans[1]), None);
        assert_eq!(rebased_subspan_event_offset(0, spans[1]), None);
        assert_eq!(rebased_subspan_event_offset(23, spans[1]), None);
        for offset in [0, 23, 24, 40, 63] {
            assert_eq!(
                spans
                    .iter()
                    .filter_map(|span| rebased_subspan_event_offset(offset, *span))
                    .count(),
                1,
                "event at {offset} is routed once across VST3 and AU shared dispatch"
            );
        }
        let routed_midi = [
            SandboxMidiEvent {
                sample_offset: 0,
                data: [0x90, 60, 100],
            },
            SandboxMidiEvent {
                sample_offset: 23,
                data: [0x80, 60, 0],
            },
            SandboxMidiEvent {
                sample_offset: 24,
                data: [0xb0, 64, 127],
            },
            SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb0, 64, 0],
            },
        ];
        for event in routed_midi {
            assert_eq!(
                spans
                    .iter()
                    .filter_map(|span| {
                        rebased_subspan_event_offset(event.sample_offset as usize, *span)
                    })
                    .count(),
                1,
                "event {:?} is routed once",
                event.data
            );
        }
        for event in [
            SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 7,
                value: 0.25,
            },
            SandboxParameterEvent {
                sample_offset: 23,
                parameter_id: 7,
                value: 0.75,
            },
        ] {
            assert_eq!(
                spans
                    .iter()
                    .filter_map(|span| {
                        rebased_subspan_event_offset(event.sample_offset as usize, *span)
                    })
                    .count(),
                1,
                "parameter event {} at {} is routed once",
                event.parameter_id,
                event.sample_offset
            );
        }
    }

    #[test]
    fn shared_native_span_views_keep_mono_main_and_auxiliary_right_channels_empty() {
        for spans in [&[(0, 24), (24, 64)][..], &[(0, 64)][..]] {
            let mut mono_main = [0.0_f32; 64];
            let mut stereo_main_left = [0.0_f32; 64];
            let mut stereo_main_right = [0.0_f32; 64];
            let mut mono_aux = [0.0_f32; 64];
            let mut mono_main_right = [];
            let mut mono_aux_right = [];
            for &(start, end) in spans {
                let mono_main_view = native_span_channel_mut(&mut mono_main, start, end);
                let stereo_left_view = native_span_channel_mut(&mut stereo_main_left, start, end);
                let stereo_right_view = native_span_channel_mut(&mut stereo_main_right, start, end);
                let aux_view = native_span_channel_mut(&mut mono_aux, start, end);
                let mono_right_view = native_span_channel_mut(&mut mono_main_right, start, end);
                let aux_right_view = native_span_channel_mut(&mut mono_aux_right, start, end);
                mono_main_view.fill(1.0 + start as f32);
                stereo_left_view.fill(2.0 + start as f32);
                stereo_right_view.fill(3.0 + start as f32);
                aux_view.fill(4.0 + start as f32);
                assert_eq!(mono_main_view.len(), end - start);
                assert_eq!(stereo_left_view.len(), end - start);
                assert_eq!(stereo_right_view.len(), end - start);
                assert_eq!(aux_view.len(), end - start);
                assert!(mono_right_view.is_empty());
                assert!(aux_right_view.is_empty());
            }
            assert!(native_span_channel(&[], 24, 64).is_empty());
            assert_eq!(native_span_channel(&[1.0; 64], 24, 64).len(), 40);
            if spans.len() == 2 {
                assert_eq!(&mono_main[..24], &[1.0; 24]);
                assert_eq!(&mono_main[24..], &[25.0; 40]);
                assert_eq!(&stereo_main_right[..24], &[3.0; 24]);
                assert_eq!(&stereo_main_right[24..], &[27.0; 40]);
                assert_eq!(&mono_aux[..24], &[4.0; 24]);
                assert_eq!(&mono_aux[24..], &[28.0; 40]);
            } else {
                assert_eq!(mono_main, [1.0; 64]);
                assert_eq!(stereo_main_left, [2.0; 64]);
                assert_eq!(stereo_main_right, [3.0; 64]);
                assert_eq!(mono_aux, [4.0; 64]);
            }
        }
    }

    #[test]
    fn transport_info_atomic_slot_roundtrips_all_fields() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let info = transport_fixture(7);
        transport.write_transport_info(2, &info);
        assert_eq!(transport.read_transport_info(2), info);
    }

    #[test]
    fn native_transport_read_rejects_a_writer_overlap_without_defaulting() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let info = transport_fixture(7);
        transport.write_transport_info(0, &info);
        let sequence = transport.atomic_u32(TRANSPORT_DATA_BASE + 52);
        sequence.fetch_add(1, Ordering::SeqCst);
        assert!(transport.try_read_transport_info(0).is_none());
        sequence.fetch_add(1, Ordering::SeqCst);
        assert_eq!(transport.try_read_transport_info(0), Some(info));
    }

    #[test]
    fn output_ring_rejects_a_stale_generation_when_global_sequence_has_advanced() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let old_left = [0.75_f32; 4];
        let old_right = [-0.75_f32; 4];
        make_input_ready(&transport, 1, 4);
        transport.input_frame_count(1).store(4, Ordering::Release);
        assert!(transport.begin_output_block(1));
        transport.write_bus_output(1, 0, 2, 4, &old_left, &old_right);
        transport.publish_output_block(1);
        let offset = output_header_offset(1);
        assert_eq!(offset % 128, 0);
        let mapped = &transport.mmap[offset..offset + protocol_v2::HEADER_BYTES];
        assert_eq!(
            u32::from_ne_bytes(mapped[..4].try_into().unwrap()),
            protocol_v2::SlotOwner::Ready as u32
        );
        let decoded = protocol_v2::Header::decode(mapped).unwrap();
        assert_eq!(decoded.request_id, 1);
        assert_eq!(decoded.session_id, transport.session_id);
        assert_eq!(decoded.frames, 4);
        assert_eq!(decoded.delivery_render_start, 4);

        // Sequence 9 reuses the same ring slot as sequence 1. Simulate a worker
        // that has advanced its global sequence without producing slot 9.
        transport.output_sequence().store(9, Ordering::Release);
        assert!(transport.output_sequence().load(Ordering::Acquire) >= 9);
        assert!(!transport.has_output_block(9));
        assert!(transport.has_output_block(1));

        make_input_ready(&transport, 9, 4);
        assert!(transport.begin_output_block(9));
        assert!(!transport.has_output_block(1));
        assert!(!transport.has_output_block(9));
        transport.write_bus_output(9, 0, 2, 4, &old_left, &old_right);
        transport.publish_output_block(9);
        assert!(transport.has_output_block(9));

        // Updating transport context does not clobber the audio generation tag.
        transport.write_transport_info(1, &SandboxTransportInfo::default());
        assert!(transport.has_output_block(9));
    }

    #[test]
    fn completed_output_marks_sequence_and_render_gaps_as_input_gap() {
        for scenario in 0..4 {
            let transport = SandboxTransport::anonymous(0).unwrap();
            let requests: &[(u64, u64, u64)] = match scenario {
                0 => &[(1, 0, 7), (3, 64, 7)],              // skipped sequence
                1 => &[(1, 0, 7), (2, 128, 7)],             // skipped render interval
                2 => &[(1, 0, 7), (2, 64, 7)],              // contiguous control
                _ => &[(1, 0, 7), (3, 64, 7), (4, 512, 8)], // accepted epoch reset
            };
            for &(sequence, render_start, stream_epoch) in requests {
                make_input_ready(&transport, sequence, 64);
                transport
                    .input_stream_epoch(sequence as usize % SANDBOX_RING_BLOCKS)
                    .store(stream_epoch, Ordering::Release);
                transport
                    .input_render_start(sequence as usize % SANDBOX_RING_BLOCKS)
                    .store(render_start, Ordering::Release);
                transport
                    .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
                    .store(64, Ordering::Release);
                assert!(transport.begin_output_block(sequence));
                transport.publish_output_block(sequence);
            }
            let last_sequence = requests.last().unwrap().0;
            let header = transport
                .read_output_header(last_sequence as usize % SANDBOX_RING_BLOCKS)
                .unwrap();
            assert_eq!(
                header.status,
                if scenario < 2 || scenario == 3 { 2 } else { 0 },
                "scenario={scenario}"
            );
        }
    }

    #[test]
    fn capture_rebase_sends_all_notes_off_before_authorization_and_fresh_receipt() {
        let owner = SandboxTransport::create(0).unwrap();
        let worker = SandboxTransport::open(owner.path()).unwrap();
        let publish = |sequence: u64, render: u64| {
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            make_input_ready(&owner, sequence, 64);
            owner
                .input_render_start(block)
                .store(render, Ordering::Release);
            owner.input_frame_count(block).store(64, Ordering::Release);
            assert!(worker.begin_output_block(sequence));
            worker.publish_output_block(sequence);
            worker.read_output_header(block).unwrap().status
        };
        assert_eq!(publish(1, 0), 0);
        assert_eq!(publish(3, 64), 2);
        assert!(
            silence_and_authorize_capture_rebase(&worker, true, |_, _, _| Err(
                "MIDI release failed".into()
            ))
            .is_err()
        );
        assert_eq!(publish(4, 128), 2);
        make_input_ready(&owner, 5, 64);
        owner.input_sequence().store(5, Ordering::Release);
        let mut sent = Vec::new();
        assert!(
            silence_and_authorize_capture_rebase(&worker, true, |status, controller, value| {
                assert!(!worker.producer_rebase_authorized.load(Ordering::Acquire));
                assert!(worker.producer_gap.load(Ordering::Acquire));
                sent.push([status, controller, value]);
                Ok(())
            })
            .is_ok()
        );
        let expected: Vec<_> = (0..16)
            .flat_map(|channel| [[0xb0 | channel, 123, 0], [0xb0 | channel, 120, 0]])
            .collect();
        assert_eq!(sent, expected);
        assert_eq!(owner.retired_input_sequence().load(Ordering::Acquire), 5);
        assert_eq!(
            owner.input_owner_load(5 % SANDBOX_RING_BLOCKS),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert!(worker.producer_gap.load(Ordering::Acquire));
        assert!(!worker.producer_initialized.load(Ordering::Acquire));
        assert!(worker.producer_rebase_authorized.load(Ordering::Acquire));
        assert_eq!(publish(6, 512), 0);
        assert!(!worker.producer_gap.load(Ordering::Acquire));
        assert!(!worker.producer_rebase_authorized.load(Ordering::Acquire));
        assert_eq!(publish(8, 576), 2);
    }

    #[test]
    fn au_epoch_reset_preserves_releases_after_retiring_stop_packet() {
        let owner = SandboxTransport::create(0).unwrap();
        let worker = SandboxTransport::open(owner.path()).unwrap();
        let mut events = InputEventCollector::new();
        // These events have actually reached the instrument, unlike the stop
        // packet below. A legal AudioUnitReset may keep their voices alive.
        events.deliver(
            SandboxMidiEvent {
                sample_offset: 0,
                data: [0x92, 60, 100],
            },
            0,
        );
        events.deliver(
            SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb2, 64, 127],
            },
            0,
        );
        assert!(!worker.observe_timeline_epoch(0));
        make_input_ready(&owner, 1, 64);
        owner.input_sequence().store(1, Ordering::Release);
        assert!(worker.begin_output_block(1));
        assert!(worker.observe_timeline_epoch(1));
        reset_audio_timeline_epoch(&worker, &mut events, 1, 1, || Ok(())).unwrap();
        assert_eq!(owner.retired_input_sequence().load(Ordering::Acquire), 1);
        make_input_ready(&owner, 2, 64);
        let stats = events.collect_with_retired(&worker, 1, 2, false);
        assert_eq!(stats.lost_blocks, 0);
        assert_eq!(
            events.midi_events(),
            &[
                SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xb2, 64, 0]
                },
                SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0x82, 60, 0]
                },
            ]
        );
        assert_eq!(events.held[2], 0);
        assert_eq!(events.sustained, 0);
    }

    // Exercise the worker and control paths with separate mappings. Stand in
    // only for the paused worker and the vendor restart (no native window).
    #[cfg(feature = "vst3-child")]
    #[test]
    fn vst3_worker_dropped_packet_waits_for_control_ack() {
        let owner = SandboxTransport::create(0).unwrap();
        let worker = SandboxTransport::open(owner.path()).unwrap();
        let control = SandboxTransport::open_observer(owner.path()).unwrap();
        let mut chain = SandboxGainChain::from_transport(
            owner,
            protocol_fixture_ready(0, DEFAULT_SANDBOX_BLOCK_FRAMES),
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            None,
            None,
            None,
            true,
        );
        chain.cross_process = true;
        let owner = &chain.transport;
        assert!(!worker.observe_timeline_epoch(6));
        make_input_ready(owner, 1, 64);
        owner
            .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + 8)
            .store(7, Ordering::Release);
        owner.input_sequence().store(1, Ordering::Release);
        chain.reset_requires_control_thread = false;
        assert!(!chain.control_thread_reset_pending());
        chain.reset_requires_control_thread = true;
        chain.set_health(PluginHealth::Crashed);
        assert!(!chain.control_thread_reset_pending());
        chain.set_health(PluginHealth::Available);
        assert!(chain.control_thread_reset_pending());
        assert!(worker.begin_output_block(1));
        assert!(worker.request_vst3_reset_if_changed(1, 7));
        assert_eq!(control.pending_epoch_reset(), Some(7));
        chain.begin_activation_quiesce();
        assert_eq!(
            chain.poll_activation_quiesce_deferring_discard(),
            SandboxActivationQuiesceStatus::Pending
        );
        worker
            .restart_component_flags()
            .store(RESTART_PAUSED, Ordering::Release);
        let mut restarted = false;
        restart_vst3_component_for_epoch_on_main(&control, 7, || {
            restarted = true;
            assert_eq!(control.pending_epoch_reset(), Some(7));
            assert_eq!(owner.retired_input_sequence().load(Ordering::Acquire), 1);
            assert!(chain.control_thread_reset_pending());
            assert!(!worker.rebase_producer_after_epoch_ack(7));
            Ok(())
        })
        .unwrap();
        assert!(restarted, "epoch acknowledged without a component reset");
        worker.restart_component_flags().store(0, Ordering::Release);
        assert!(!chain.control_thread_reset_pending());
        assert!(worker.rebase_producer_after_epoch_ack(7));
        assert!(!owner.has_output_block(1));
        assert_eq!(
            chain.poll_activation_quiesce_deferring_discard(),
            SandboxActivationQuiesceStatus::Ready
        );
    }

    #[test]
    fn vst3_epoch_reset_rebases_worker_mapping_not_observer() {
        let owner = SandboxTransport::create(0).unwrap();
        let worker = SandboxTransport::open(owner.path()).unwrap();
        let observer = SandboxTransport::open_observer(owner.path()).unwrap();
        let publish = |sequence: u64, render: u64, stream: u64| {
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            make_input_ready(&owner, sequence, 64);
            owner
                .input_render_start(block)
                .store(render, Ordering::Release);
            owner
                .input_stream_epoch(block)
                .store(stream, Ordering::Release);
            assert!(worker.begin_output_block(sequence));
            worker.publish_output_block(sequence);
            worker.read_output_header(block).unwrap().status
        };
        assert!(!worker.observe_timeline_epoch(1));
        assert_eq!(publish(1, 0, 1), 0);
        assert_eq!(publish(3, 64, 1), 2);
        assert!(worker.observe_timeline_epoch(2));
        worker.request_epoch_reset(2);
        assert!(!worker.rebase_producer_after_epoch_ack(2));
        assert!(observer.begin_epoch_barrier());
        observer.complete_epoch_reset(2);
        assert!(!worker.rebase_producer_after_epoch_ack(2));
        observer.end_epoch_barrier();
        assert!(!worker.rebase_producer_after_epoch_ack(3));
        // Worker consumes the matching acknowledgement after the barrier.
        assert!(worker.rebase_producer_after_epoch_ack(2));
        assert_eq!(publish(4, 512, 2), 0);
        assert_eq!(publish(5, 576, 2), 0);
        assert_eq!(publish(7, 640, 2), 2);
    }

    #[test]
    fn vst3_epoch_reset_failed_or_mismatched_ack_keeps_gap() {
        for failure in 0..2 {
            let owner = SandboxTransport::create(0).unwrap();
            let worker = SandboxTransport::open(owner.path()).unwrap();
            let observer = SandboxTransport::open_observer(owner.path()).unwrap();
            let publish = |sequence: u64, render: u64| {
                let block = sequence as usize % SANDBOX_RING_BLOCKS;
                make_input_ready(&owner, sequence, 64);
                owner
                    .input_render_start(block)
                    .store(render, Ordering::Release);
                assert!(worker.begin_output_block(sequence));
                worker.publish_output_block(sequence);
                worker.read_output_header(block).unwrap().status
            };
            assert!(!worker.observe_timeline_epoch(1));
            assert_eq!(publish(1, 0), 0);
            assert_eq!(publish(3, 64), 2);
            worker.request_epoch_reset(2);
            if failure == 0 {
                // Failed restart leaves the request pending and health crashed.
                observer.health().store(HEALTH_CRASHED, Ordering::Release);
            } else {
                observer.complete_epoch_reset(3);
            }
            assert!(!worker.rebase_producer_after_epoch_ack(2));
            assert_eq!(publish(4, 128), 2);
        }
    }

    #[test]
    fn vst3_epoch_rebase_still_detects_render_gap() {
        let owner = SandboxTransport::create(0).unwrap();
        let worker = SandboxTransport::open(owner.path()).unwrap();
        let observer = SandboxTransport::open_observer(owner.path()).unwrap();
        let publish = |sequence: u64, render: u64| {
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            make_input_ready(&owner, sequence, 64);
            owner
                .input_render_start(block)
                .store(render, Ordering::Release);
            assert!(worker.begin_output_block(sequence));
            worker.publish_output_block(sequence);
            worker.read_output_header(block).unwrap().status
        };
        assert!(!worker.observe_timeline_epoch(1));
        assert_eq!(publish(1, 0), 0);
        worker.request_epoch_reset(2);
        observer.complete_epoch_reset(2);
        assert!(worker.rebase_producer_after_epoch_ack(2));
        assert_eq!(publish(2, 512), 0);
        assert_eq!(publish(3, 640), 2);
    }

    #[test]
    fn first_observed_noninitial_sequence_is_an_input_gap() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        make_input_ready(&transport, 3, 64);
        transport
            .input_render_start(3)
            .store(128, Ordering::Release);
        transport.input_frame_count(3).store(64, Ordering::Release);
        assert!(transport.begin_output_block(3));
        transport.publish_output_block(3);
        assert_eq!(transport.read_output_header(3).unwrap().status, 2);
    }

    #[test]
    fn producer_identity_uses_exact_components_and_does_not_clear_a_gap() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let publish = |sequence, render, stream, transport_epoch, state_epoch| {
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            make_input_ready(&transport, sequence, 64);
            transport
                .input_render_start(block)
                .store(render, Ordering::Release);
            transport
                .input_frame_count(block)
                .store(64, Ordering::Release);
            transport
                .input_stream_epoch(block)
                .store(stream, Ordering::Release);
            transport
                .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
                .store(transport_epoch, Ordering::Release);
            transport
                .atomic_u64(INPUT_STATE_EPOCH_BASE + block * 8)
                .store(state_epoch, Ordering::Release);
            assert!(transport.begin_output_block(sequence));
            transport.publish_output_block(sequence);
            transport.read_output_header(block).unwrap().status
        };
        assert_eq!(publish(1, 0, 1, 0, 0), 0);
        // These tuples collide under the old rotate-XOR identity.
        assert_eq!(publish(2, 64, 1, 0, 0), 0);
        assert_eq!(publish(3, 128, 1, 0, 1u64 << 30), 2);
        // Changing copied identity fields cannot erase the sticky gap.
        assert_eq!(publish(4, 192, 2, 0, 0), 2);
    }

    #[test]
    fn failed_audio_submission_leaves_a_render_gap_without_event_stats_as_proof() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(!chain.process_block_rt(64));
        let blocked_slot = 2 % SANDBOX_RING_BLOCKS;
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Ready);
        let blocked_ready = chain.process_block_rt(64);
        assert!(!blocked_ready);
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Empty);
        let _ = chain.process_block_rt(64);
        let _ = chain.process_block_rt(64);
        let later_slot = 3 % SANDBOX_RING_BLOCKS;
        let header = chain.transport.read_output_header(later_slot).unwrap();
        assert_eq!(header.request_id, 3);
        assert_eq!(header.input_render_start, 192);
        assert_eq!(header.status, 2);
    }

    #[test]
    fn worker_drains_ready_inputs_in_publication_order() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        for sequence in 1..=4 {
            make_input_ready(&transport, sequence, 64);
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            transport
                .input_stream_epoch(block)
                .store(1, Ordering::Release);
            transport
                .input_render_start(block)
                .store((sequence - 1) * 64, Ordering::Release);
        }
        transport.input_sequence().store(4, Ordering::Release);
        for sequence in 1..=4 {
            assert_eq!(
                transport.next_pending_input_sequence(sequence - 1),
                sequence
            );
            assert!(transport.begin_output_block(sequence));
            transport.publish_output_block(sequence);
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            assert_eq!(
                transport.input_owner_load(block),
                protocol_v2::SlotOwner::Empty as u32
            );
            assert_eq!(transport.read_output_header(block).unwrap().status, 0);
        }
        assert_eq!(transport.next_pending_input_sequence(4), 4);
    }

    #[test]
    fn worker_queue_selection_respects_wrap_retirement_and_publication_tail() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        for sequence in 7..=10 {
            make_input_ready(&transport, sequence, 64);
        }
        transport.input_sequence().store(9, Ordering::Release);
        assert_eq!(transport.next_pending_input_sequence(6), 7);
        assert_eq!(transport.next_pending_input_sequence(7), 8);
        transport
            .retired_input_sequence()
            .store(8, Ordering::Release);
        assert_eq!(transport.next_pending_input_sequence(6), 9);
        // Generation 10 is staged but not published, so it cannot wake/advance DSP.
        assert_eq!(transport.next_pending_input_sequence(9), 9);
    }

    /// A child recovering note releases after an epoch reset owns a retired slot
    /// for a moment. The block published meanwhile must be neither lost nor moved,
    /// and the slot must not carry its old events into the next block.
    #[test]
    fn child_reading_a_retired_slot_does_not_gap_the_stream() {
        const FRAMES: usize = 64;
        // Generation 2 may be older than the last retired input, or be that input.
        for retired in [8, 2] {
            let chain = SandboxGainChain::local_fallback(0);
            let bus = |level: f32| {
                let bus = SandboxBusBuffer::new(0, 2, chain.block_frames());
                for frame in 0..FRAMES {
                    bus.left()[frame].store(level.to_bits(), Ordering::Relaxed);
                    bus.right()[frame].store(level.to_bits(), Ordering::Relaxed);
                }
                [bus]
            };
            let event = |value| SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 0,
                value,
            };
            let process = |level| {
                chain.process_bus_buffers_rt_block(FRAMES, &bus(level), &bus(0.0));
                let sequence = chain.input_sequence.load(Ordering::Acquire);
                let slot = sequence as usize % SANDBOX_RING_BLOCKS;
                (sequence, chain.transport.read_output_header(slot).unwrap())
            };
            for sequence in 1..=8 {
                assert!(chain.push_parameter_event(event(0.25)));
                assert_eq!(process(0.1).0, sequence);
            }
            // The child now reads generation 2, which the reset retired,
            // whose slot the parent empties while it publishes block 9.
            chain
                .transport
                .retired_input_sequence()
                .store(retired, Ordering::Release);
            assert_eq!(
                chain.transport.input_generation(2).load(Ordering::SeqCst),
                2
            );
            chain
                .transport
                .input_owner_store(2, protocol_v2::SlotOwner::Reading);
            let (sequence, header) = process(0.5);
            assert_eq!(sequence, 9);
            assert_eq!(header.input_render_start, 8 * FRAMES as u64);
            assert_eq!(header.status, 0);
            assert_eq!(
                chain.input_block[0].load(Ordering::Relaxed),
                0.5_f32.to_bits()
            );
            // Until the child is done, nobody else may touch the slot.
            assert!(!chain.push_parameter_event(event(0.75)));
            assert_eq!(
                chain.transport.input_generation(2).load(Ordering::SeqCst),
                2
            );
            chain
                .transport
                .input_owner_store(2, protocol_v2::SlotOwner::Empty);
            assert!(chain.push_parameter_event(event(0.75)));
            assert_eq!(
                chain.transport.param_event_count(2).load(Ordering::SeqCst),
                1
            );
            let (sequence, header) = process(0.5);
            assert_eq!(sequence, 10);
            assert_eq!(header.input_render_start, 9 * FRAMES as u64);
            assert_eq!(header.status, 0);
            assert!(!chain.has_input_gap());
            chain.begin_activation_quiesce();
            assert_eq!(
                chain.poll_activation_quiesce_status(),
                SandboxActivationQuiesceStatus::Ready
            );
        }
    }

    /// A block that finds the ring full is one lost interval: the render cursor
    /// moves once, nothing is published in its place, and the gap stays visible.
    #[test]
    fn full_ring_loses_exactly_one_bus_interval() {
        const FRAMES: usize = 64;
        let chain = SandboxGainChain::local_fallback(0);
        let bus = || [SandboxBusBuffer::new(0, 2, chain.block_frames())];
        let process = || {
            chain.process_bus_buffers_rt_block(FRAMES, &bus(), &bus());
        };
        let lost = || {
            chain
                .transport
                .input_event_stat(INPUT_STAT_LOST_BLOCKS)
                .load(Ordering::Relaxed)
        };
        process();
        for owner in [
            protocol_v2::SlotOwner::Ready,
            // Not retired: the child is behind, not recovering events.
            protocol_v2::SlotOwner::Reading,
        ] {
            let sequence = chain.input_sequence.load(Ordering::Acquire);
            let cursor = chain.render_cursor.load(Ordering::Acquire);
            let before = lost();
            let slot = (sequence + 2) as usize % SANDBOX_RING_BLOCKS;
            chain
                .transport
                .input_generation(slot)
                .store(sequence + 1, Ordering::SeqCst);
            chain.transport.input_owner_store(slot, owner);
            process();
            assert_eq!(chain.input_sequence.load(Ordering::Acquire), sequence);
            assert_eq!(
                chain.render_cursor.load(Ordering::Acquire),
                cursor + FRAMES as u64
            );
            assert_eq!(lost(), before + 1);
            chain
                .transport
                .input_owner_store(slot, protocol_v2::SlotOwner::Empty);
        }
        process();
        assert!(chain.has_input_gap());
    }

    #[test]
    fn quiesce_latches_recreate_for_completed_input_gap_receipt() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(!chain.process_block_rt(64));
        let blocked_slot = 2 % SANDBOX_RING_BLOCKS;
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Ready);
        assert!(!chain.process_block_rt(64));
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Empty);
        let _ = chain.process_block_rt(64);
        let _ = chain.process_block_rt(64);
        let final_sequence = chain.input_sequence.load(Ordering::Acquire);
        assert_eq!(final_sequence, 3);
        let block = final_sequence as usize % SANDBOX_RING_BLOCKS;
        assert_eq!(chain.transport.output_sequence().load(Ordering::Acquire), 3);
        assert_eq!(chain.transport.read_output_header(block).unwrap().status, 2);

        chain.begin_activation_quiesce();
        assert_eq!(
            chain.poll_activation_quiesce_status(),
            SandboxActivationQuiesceStatus::RecreateRequired
        );
        assert_eq!(
            chain.poll_activation_quiesce_status(),
            SandboxActivationQuiesceStatus::RecreateRequired
        );
    }

    fn gapped_capture_chain() -> SandboxGainChain {
        let chain = SandboxGainChain::local_fallback(0);
        chain.process_block_rt(64);
        chain.render_cursor.fetch_add(64, Ordering::AcqRel);
        chain.process_block_rt(64);
        assert!(chain.has_input_gap());
        chain
    }

    #[test]
    fn real_vst3_gap_rearm_produces_fresh_capture_receipt() {
        let Some(bundle) = std::env::var_os("FLOAT_TEST_VST3_REBASE_BUNDLE") else {
            eprintln!("FLOAT_TEST_VST3_REBASE_BUNDLE unset; skipping real VST3 test");
            return;
        };
        let host =
            std::env::var_os("FLOAT_PLUGIN_HOST").expect("explicit worktree helper required");
        let chain = SandboxGainChain::spawn_vst3(host, bundle, None).unwrap();
        if chain.is_instrument() {
            assert!(chain.push_note_event(SandboxNoteEvent {
                channel: 0,
                sample_offset: 0,
                key: 60,
                velocity: 100,
                note_on: true,
            }));
        }
        chain.process_block_rt(64);
        std::thread::sleep(Duration::from_millis(100));
        chain.render_cursor.fetch_add(64, Ordering::AcqRel);
        chain.process_block_rt(64);
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            chain.has_input_gap(),
            "real helper must publish an InputGap"
        );
        assert!(chain.editor_capture_token().is_none());
        chain.rearm_input_gap_for_capture(|| {}, || true).unwrap();
        assert!(chain.editor_capture_token().is_some());
        assert!(!chain.save_state().unwrap().is_empty());
    }

    #[test]
    fn real_vst3_project_blob_reads_expected_parameter() {
        let Some(blob) = std::env::var_os("FLOAT_TEST_VST3_PROJECT_BLOB") else {
            return;
        };
        let host =
            std::env::var_os("FLOAT_PLUGIN_HOST").expect("explicit worktree helper required");
        let bundle = std::env::var_os("FLOAT_TEST_VST3_REBASE_BUNDLE").expect("bundle required");
        let id: u32 = std::env::var("FLOAT_TEST_VST3_PARAMETER_ID")
            .unwrap()
            .parse()
            .unwrap();
        let expected: f64 = std::env::var("FLOAT_TEST_VST3_PARAMETER_VALUE")
            .unwrap()
            .parse()
            .unwrap();
        let chain = SandboxGainChain::spawn_vst3(host, bundle, None).unwrap();
        chain.load_state(&std::fs::read(blob).unwrap()).unwrap();
        let actual = chain.read_parameter(id).unwrap();
        assert!(
            (actual - expected).abs() < 1e-5,
            "vendor state parameter {id}: expected {expected}, got {actual}"
        );
    }

    #[test]
    fn real_vst3_parameter_change_capture_survives_new_helper() {
        let Some(bundle) = std::env::var_os("FLOAT_TEST_VST3_REBASE_BUNDLE") else {
            return;
        };
        let host =
            std::env::var_os("FLOAT_PLUGIN_HOST").expect("explicit worktree helper required");
        let chain = SandboxGainChain::spawn_vst3(&host, &bundle, None).unwrap();
        let parameter = chain
            .plugin_parameters()
            .iter()
            .find(|p| p.step_count == 0 && p.min_plain < p.max_plain)
            .unwrap();
        let id = parameter.id;
        let value = parameter.min_plain + (parameter.max_plain - parameter.min_plain) * 0.37;
        let before = chain.save_state().unwrap();
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: id,
            value
        }));
        chain.process_block_rt(64);
        std::thread::sleep(Duration::from_millis(100));
        let changed = chain.save_state().unwrap();
        assert_ne!(
            before, changed,
            "vendor component state must reflect the edit"
        );
        chain.shutdown_child_with_status();
        let reopened = SandboxGainChain::spawn_vst3(&host, &bundle, None).unwrap();
        reopened.load_state(&changed).unwrap();
        let restored = reopened.save_state().unwrap();
        assert_eq!(
            changed, restored,
            "fresh helper must retain the edited vendor state"
        );
    }

    #[test]
    fn stopped_rearm_requires_fresh_clean_receipt_and_invalidates_old_token() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.process_block_rt(64);
        let old = chain.editor_capture_token().unwrap();
        chain.render_cursor.fetch_add(64, Ordering::AcqRel);
        chain.process_block_rt(64);
        let before = chain.input_sequence.load(Ordering::Acquire);
        let epoch = chain.stream_epoch.load(Ordering::Acquire);
        chain
            .rearm_input_gap_for_capture(
                || {
                    // Preparing rebase never grants a token from the old InputGap receipt.
                    assert!(chain.editor_capture_token().is_none());
                    assert!(chain.transport.producer_gap.load(Ordering::Acquire));
                },
                || true,
            )
            .unwrap();
        let token = chain.editor_capture_token().unwrap();
        assert!(token.control_input_sequence > before);
        let receipt = chain
            .transport
            .read_output_header(token.control_input_sequence as usize % SANDBOX_RING_BLOCKS)
            .unwrap();
        assert_eq!(receipt.status, 0);
        assert_eq!(receipt.stream_epoch, epoch + 1);
        assert!(!chain.editor_capture_token_is_current(old));
        chain.render_cursor.fetch_add(64, Ordering::AcqRel);
        chain.process_block_rt(64);
        assert!(chain.editor_capture_token().is_none());
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn rearm_must_not_lose_parameter_when_output_advances_past_retired_packet() {
        let chain = gapped_capture_chain();
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 0.37,
        }));
        let abandoned = chain.advance_input_sequence().unwrap();
        chain.capture_legacy_context(abandoned, 64);
        chain
            .transport
            .write_input(abandoned, 64, &chain.input_block, true, None);
        chain.transport.retire_ready_inputs();
        chain.process_block_rt(64);
        assert!(chain.transport.output_sequence().load(Ordering::Acquire) > abandoned);
        // Accepted fail-closed contract: no exact application receipt exists,
        // so re-arm and capture must explicitly refuse, not certify later audio.
        assert!(matches!(
            chain.rearm_input_gap_for_capture(|| panic!("must refuse before rebase"), || true),
            Err(SandboxError::RetiredParameterControls { sequence }) if sequence == abandoned
        ));
        assert!(matches!(
            chain.save_state(),
            Err(SandboxError::RetiredParameterControls { sequence }) if sequence == abandoned
        ));
        assert!(chain.editor_capture_token().is_none());

        // Slot reuse and fresh controls for another parameter cannot repair the
        // missing write, nor may the host lose evidence when the ring wraps.
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 1,
            value: 0.81,
        }));
        for _ in 0..SANDBOX_RING_BLOCKS + 1 {
            chain.process_block_rt(64);
        }
        assert!(matches!(
            chain.rearm_input_gap_for_capture(|| {}, || true),
            Err(SandboxError::RetiredParameterControls { sequence }) if sequence == abandoned
        ));
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.save_state().is_err());

        // Even a genuinely clean audio boundary after a worker-side rebase is
        // not proof of the missing control. Refuse also when has_input_gap=false.
        silence_and_authorize_capture_rebase(&chain.transport, false, |_, _, _| Ok(())).unwrap();
        chain.process_block_rt(64);
        assert!(!chain.has_input_gap());
        assert!(chain.editor_capture_token().is_none());
        assert!(matches!(
            chain.rearm_input_gap_for_capture(|| {}, || true),
            Err(SandboxError::RetiredParameterControls { sequence }) if sequence == abandoned
        ));
        assert!(chain.save_state().is_err());

        // The watermark belongs to this processor session, not a global latch.
        let healthy = SandboxGainChain::local_fallback(0);
        healthy.process_block_rt(64);
        assert!(healthy.editor_capture_token().is_some());
        assert!(healthy.save_state().is_ok());
    }

    #[test]
    fn rearm_barrier_refuses_parameters_it_retires_during_the_attempt() {
        let chain = gapped_capture_chain();
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 0.37,
        }));
        let abandoned = chain.advance_input_sequence().unwrap();
        chain.capture_legacy_context(abandoned, 64);
        chain
            .transport
            .write_input(abandoned, 64, &chain.input_block, true, None);
        chain.process_block_rt(64);
        assert_eq!(
            chain
                .transport
                .uncertain_parameter_sequence()
                .load(Ordering::Acquire),
            0
        );
        assert!(matches!(chain.rearm_input_gap_for_capture(|| {}, || true),
            Err(SandboxError::RetiredParameterControls { sequence }) if sequence == abandoned));
        assert!(chain.has_input_gap());
        assert!(chain.editor_capture_token().is_none());
        assert!(matches!(
            chain.save_state(),
            Err(SandboxError::RetiredParameterControls { .. })
        ));
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn real_vst3_retired_parameter_refuses_capture_after_later_dsp_receipt() {
        let Some(bundle) = std::env::var_os("FLOAT_TEST_VST3_REBASE_BUNDLE") else {
            return;
        };
        let host = std::env::var_os("FLOAT_PLUGIN_HOST").expect("same-tree helper required");
        let chain = SandboxGainChain::spawn_vst3(host, bundle, None).unwrap();
        let id = chain
            .plugin_parameters()
            .iter()
            .find(|p| p.step_count == 0)
            .unwrap()
            .id;
        let value = 0.73;
        let saved = chain.save_state().unwrap();
        assert!(!saved.is_empty());
        let observer = SandboxTransport::open_observer(chain.transport.path()).unwrap();
        observer
            .restart_component_flags()
            .fetch_or(RESTART_PAUSE_REQUEST, Ordering::AcqRel);
        let deadline = Instant::now() + Duration::from_secs(2);
        while observer.restart_component_flags().load(Ordering::Acquire) & RESTART_PAUSED == 0 {
            assert!(Instant::now() < deadline, "worker pause timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: id,
            value,
        }));
        let abandoned = chain.advance_input_sequence().unwrap();
        chain.capture_legacy_context(abandoned, 64);
        chain
            .transport
            .write_input(abandoned, 64, &chain.input_block, true, None);
        observer.retire_ready_inputs();
        resume_vst3_worker(&observer);
        chain.process_block_rt(64);
        let fresh = chain.input_sequence.load(Ordering::Acquire);
        let deadline = Instant::now() + Duration::from_secs(2);
        while chain.transport.output_sequence().load(Ordering::Acquire) < fresh {
            assert!(Instant::now() < deadline, "real DSP receipt timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(fresh > abandoned);
        // The paused worker never owned the retired parameter packet; this
        // later, parameter-free DSP receipt is deliberately not its receipt.
        assert_eq!(
            observer
                .uncertain_parameter_sequence()
                .load(Ordering::Acquire),
            abandoned
        );
        assert!(matches!(chain.rearm_input_gap_for_capture(|| {}, || true),
            Err(SandboxError::RetiredParameterControls { sequence }) if sequence == abandoned));
        assert!(matches!(chain.save_state(),
            Err(SandboxError::RetiredParameterControls { sequence }) if sequence == abandoned));
        assert!(chain.editor_capture_token().is_none());
    }

    #[test]
    fn stopped_rearm_retires_skipped_ready_blocks_and_flushes_staged_midi() {
        let chain = gapped_capture_chain();
        let abandoned = 7 % SANDBOX_RING_BLOCKS;
        chain
            .transport
            .input_owner_store(abandoned, protocol_v2::SlotOwner::Ready);
        assert!(chain.push_midi_event(SandboxMidiEvent {
            sample_offset: 0,
            data: [0x90, 60, 100]
        }));
        chain.rearm_input_gap_for_capture(|| {}, || true).unwrap();
        assert_eq!(
            chain.transport.input_owner_load(abandoned),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert!(chain.queued_midi_events_for_test().is_empty());
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn rearm_refuses_an_admitted_publisher_and_releases_its_submission_fence() {
        let chain = gapped_capture_chain();
        let publisher = chain.begin_submission().unwrap();
        let epoch = chain.stream_epoch.load(Ordering::Acquire);
        assert!(chain.rearm_input_gap_for_capture(|| {}, || true).is_err());
        assert_eq!(chain.stream_epoch.load(Ordering::Acquire), epoch);
        assert!(chain.has_input_gap());
        drop(publisher);
        chain.rearm_input_gap_for_capture(|| {}, || true).unwrap();
        assert!(chain.begin_submission().is_some());
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn rearm_command_has_no_reset_clears_ledger_before_ack_and_times_out_without_clean_receipt() {
        let mut chain = gapped_capture_chain();
        chain.cross_process = true;
        let (commands, requests) = std::sync::mpsc::sync_channel(1);
        let (responses, results) = std::sync::mpsc::channel();
        *chain.control_tx.lock().unwrap() = Some(commands);
        *chain.control_rx.lock().unwrap() = Some(results);
        let ledger_cleared = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cleared = Arc::clone(&ledger_cleared);
        let control = std::thread::spawn(move || {
            let (command, _) = requests.recv().unwrap();
            assert_eq!(command, "silence_and_authorize_rebase\n");
            assert!(cleared.load(Ordering::Acquire));
            responses.send("ok".into()).unwrap();
            assert!(requests.try_recv().is_err(), "no separate reset command");
        });
        let started = Instant::now();
        let error = chain
            .rearm_input_gap_for_capture(|| ledger_cleared.store(true, Ordering::Release), || true)
            .unwrap_err();
        assert!(
            error.to_string().contains("audio re-arm timed out"),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(chain.has_input_gap());
        assert!(chain.editor_capture_token().is_none());
        control.join().unwrap();
    }

    /// Leaves the final publication without a receipt, as a worker does while a
    /// timeline epoch reset is pending, and reports whether re-arm reached the worker.
    fn rearm_with_unreceipted_final_publication(retired: bool) -> (SandboxGainChain, bool) {
        let mut chain = gapped_capture_chain();
        chain.cross_process = true;
        let final_publication = chain.input_sequence.load(Ordering::Acquire);
        chain
            .transport
            .output_sequence()
            .store(final_publication - 1, Ordering::Release);
        chain.capture_gap_latched.store(true, Ordering::Release);
        if retired {
            chain
                .transport
                .retired_input_sequence()
                .store(final_publication, Ordering::Release);
        }
        let (commands, requests) = std::sync::mpsc::sync_channel(1);
        let (responses, results) = std::sync::mpsc::channel();
        *chain.control_tx.lock().unwrap() = Some(commands);
        *chain.control_rx.lock().unwrap() = Some(results);
        let control = std::thread::spawn(move || {
            let reached = requests.recv_timeout(Duration::from_secs(3)).is_ok();
            if reached {
                responses.send("ok".into()).unwrap();
            }
            reached
        });
        let error = chain
            .rearm_input_gap_for_capture(|| {}, || true)
            .unwrap_err();
        assert!(
            error.to_string().contains("audio re-arm timed out"),
            "{error}"
        );
        // Drop the sender so a worker that was never reached stops waiting.
        chain.control_tx.lock().unwrap().take();
        (chain, control.join().unwrap())
    }

    #[test]
    fn rearm_rebases_after_epoch_reset_retires_the_final_publication() {
        let (chain, reached_worker) = rearm_with_unreceipted_final_publication(true);
        assert!(reached_worker, "a retired publication never gets a receipt");
        // Skipping that receipt does not grant capture: only the fresh one can.
        assert!(chain.has_input_gap());
        assert!(chain.editor_capture_token().is_none());
    }

    #[test]
    fn rearm_keeps_waiting_for_a_final_publication_that_was_not_retired() {
        let (chain, reached_worker) = rearm_with_unreceipted_final_publication(false);
        assert!(!reached_worker);
        assert!(chain.has_input_gap());
    }

    #[test]
    fn generated_lane_retirement_preserves_manual_control_uncertainty() {
        for manual in [false, true] {
            let chain = SandboxGainChain::local_fallback(0);
            let event = SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 0,
                value: 0.5,
            };
            assert!(chain.push_automation_parameter_event(event));
            if manual {
                assert!(chain.push_parameter_event(event));
            }
            let sequence = 1;
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            chain
                .transport
                .input_generation(block)
                .store(sequence, Ordering::SeqCst);
            chain
                .transport
                .input_owner_store(block, protocol_v2::SlotOwner::Reading);
            chain.transport.abort_output_block_for_epoch_reset(sequence);
            assert_eq!(
                chain
                    .transport
                    .require_certain_parameter_controls()
                    .is_err(),
                manual
            );
            assert!(chain.transport.reset_input_slot(sequence));
            assert_eq!(
                chain
                    .transport
                    .parameter_origins(block)
                    .load(Ordering::Acquire),
                0
            );
            assert!(chain.push_parameter_event(event));
            chain
                .transport
                .input_generation(block)
                .store(sequence, Ordering::SeqCst);
            chain
                .transport
                .input_owner_store(block, protocol_v2::SlotOwner::Reading);
            chain.transport.abort_output_block_for_epoch_reset(sequence);
            assert!(
                chain
                    .transport
                    .require_certain_parameter_controls()
                    .is_err(),
                "slot reuse must not inherit automation provenance"
            );
        }
    }

    #[test]
    fn epoch_reset_abort_latches_the_abandoned_parameter_controls() {
        let chain = SandboxGainChain::local_fallback(0);
        let sequence = 3;
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        chain
            .transport
            .input_generation(block)
            .store(sequence, Ordering::SeqCst);
        chain
            .transport
            .param_event_count(block)
            .store(1, Ordering::SeqCst);
        chain
            .transport
            .input_owner_store(block, protocol_v2::SlotOwner::Reading);
        chain.transport.abort_output_block_for_epoch_reset(sequence);
        assert_eq!(
            chain.transport.input_owner_load(block),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert!(matches!(
            chain.transport.require_certain_parameter_controls(),
            Err(SandboxError::RetiredParameterControls { sequence: 3 })
        ));
    }

    #[cfg(all(target_os = "macos", feature = "au-child"))]
    #[test]
    #[ignore = "requires a system AU and the freshly built same-worktree helper"]
    fn system_au_quiescent_rearm_roundtrip_without_editor() {
        let descriptor = float_au::scan_components()
            .unwrap()
            .into_iter()
            .find(|descriptor| {
                descriptor.is_instrument()
                    && descriptor.accepts_midi()
                    && descriptor.component_manufacturer == u32::from_be_bytes(*b"appl")
            })
            .expect("installed Apple MIDI instrument");
        let executable = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("float-plugin-host");
        let chain = SandboxGainChain::spawn_au(executable, &descriptor.stable_id()).unwrap();
        assert!(chain.push_midi_event(SandboxMidiEvent {
            sample_offset: 0,
            data: [0x90, 60, 100]
        }));
        chain.process_block_rt(64);
        assert!(chain.wait_for_output_offline(1));
        let old = chain.editor_capture_token().unwrap();
        chain.render_cursor.fetch_add(64, Ordering::AcqRel);
        chain.process_block_rt(64);
        assert!(chain.wait_for_output_offline(2));
        assert!(chain.has_input_gap());
        assert!(chain.editor_capture_token().is_none());
        chain.rearm_input_gap_for_capture(|| {}, || true).unwrap();
        let token = chain.editor_capture_token().unwrap();
        assert!(!chain.editor_capture_token_is_current(old));
        assert!(!chain.save_state().unwrap().is_empty());
        assert!(chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn midi_arrival_at_clean_receipt_still_aborts_rearm() {
        let chain = gapped_capture_chain();
        let checks = AtomicU32::new(0);
        let result = chain.rearm_input_gap_for_capture(
            || {},
            || {
                if checks.fetch_add(1, Ordering::AcqRel) == 1 {
                    assert!(!chain.push_midi_event(SandboxMidiEvent {
                        sample_offset: 0,
                        data: [0x90, 64, 100]
                    }));
                }
                true
            },
        );
        assert!(result.unwrap_err().to_string().contains("live MIDI"));
        assert!(chain.has_input_gap());
        assert!(chain.editor_capture_token().is_none());
    }

    #[test]
    fn midi_arriving_during_rearm_keeps_capture_gap_latched_until_another_rebase() {
        let chain = gapped_capture_chain();
        let arrived = std::sync::atomic::AtomicBool::new(false);
        let result = chain.rearm_input_gap_for_capture(
            || {},
            || {
                if !arrived.swap(true, Ordering::AcqRel) {
                    // The fenced submission is rejected, but its ingress still aborts capture.
                    assert!(!chain.push_midi_event(SandboxMidiEvent {
                        sample_offset: 0,
                        data: [0x90, 64, 100],
                    }));
                }
                true
            },
        );
        assert!(result.unwrap_err().to_string().contains("live MIDI"));
        assert!(chain.has_input_gap());
        assert!(chain.editor_capture_token().is_none());
        chain.rearm_input_gap_for_capture(|| {}, || true).unwrap();
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn editor_settlement_refuses_input_gap_and_invalidates_prior_token() {
        let chain = SandboxGainChain::local_fallback(0);
        let token = chain.editor_capture_token().expect("initial boundary");
        assert!(!chain.process_block_rt(64));
        let blocked_slot = 2 % SANDBOX_RING_BLOCKS;
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Ready);
        assert!(!chain.process_block_rt(64));
        chain
            .transport
            .input_owner_store(blocked_slot, protocol_v2::SlotOwner::Empty);
        let _ = chain.process_block_rt(64);
        let _ = chain.process_block_rt(64);
        let sequence = chain.input_sequence.load(Ordering::Acquire);
        assert_eq!(sequence, 3);
        assert_eq!(
            chain
                .transport
                .read_output_header(sequence as usize % SANDBOX_RING_BLOCKS)
                .unwrap()
                .status,
            2
        );
        assert!(!chain.editor_capture_token_is_current(token));
        assert!(chain.editor_capture_token().is_none());
        let started = Instant::now();
        assert!(chain.editor_capture_token_after_settlement().is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn clap_quiesce_requires_retirement_through_final_input() {
        // Freeze the gap between publication and the worker claiming input.
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.clap_child = true;
        chain.transport.input_sequence().store(2, Ordering::Release);
        chain
            .transport
            .retired_input_sequence()
            .store(1, Ordering::Release);
        chain.begin_activation_quiesce();
        assert_eq!(
            chain.poll_activation_quiesce_preserving_output(),
            SandboxActivationQuiesceStatus::Pending
        );
        chain
            .transport
            .retired_input_sequence()
            .store(2, Ordering::Release);
        assert_eq!(
            chain.poll_activation_quiesce_deferring_discard(),
            SandboxActivationQuiesceStatus::Pending
        );
        assert_eq!(
            chain.poll_activation_quiesce_preserving_output(),
            SandboxActivationQuiesceStatus::Ready
        );
    }

    /// VST3 and AU children drop the first packet after a seek or stop. Only the
    /// reset that dropped the final packet settles it; every missing fact waits.
    #[test]
    fn native_quiesce_accepts_only_a_packet_dropped_by_a_finished_reset() {
        for case in [
            "settled",
            "older packet retired",
            "other epoch accepted",
            "no epoch accepted",
            "reset pending",
            "barrier closed",
            "manual value uncertain",
        ] {
            for retained in [false, true] {
                let chain = SandboxGainChain::local_fallback(0);
                let transport = &chain.transport;
                transport.input_sequence().store(2, Ordering::Release);
                transport
                    .retired_input_sequence()
                    .store(2, Ordering::Release);
                transport
                    .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + 2 * 8)
                    .store(7, Ordering::Release);
                transport.complete_epoch_reset(7);
                match case {
                    "older packet retired" => transport
                        .retired_input_sequence()
                        .store(1, Ordering::Release),
                    "other epoch accepted" => transport.complete_epoch_reset(6),
                    "no epoch accepted" => transport
                        .atomic_u32(EPOCH_ACCEPTED_VALID)
                        .store(0, Ordering::Release),
                    "reset pending" => transport.request_epoch_reset(8),
                    "barrier closed" => assert!(transport.begin_epoch_barrier()),
                    "manual value uncertain" => transport
                        .uncertain_parameter_sequence()
                        .store(1, Ordering::Release),
                    _ => {}
                }
                chain.begin_activation_quiesce();
                let status = if retained {
                    chain.poll_activation_quiesce_preserving_output()
                } else {
                    chain.poll_activation_quiesce_status()
                };
                let expected = if case == "settled" {
                    SandboxActivationQuiesceStatus::Ready
                } else {
                    SandboxActivationQuiesceStatus::Pending
                };
                assert_eq!(status, expected, "{case} retained={retained}");
            }
        }
    }

    /// A refusal keeps the final output for the old graph. An activation that is
    /// cancelled after the discard keeps its proof for the next attempt.
    #[test]
    fn deferred_discard_survives_refusal_and_cancellation() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(!chain.process_block_rt(64));
        let block =
            chain.transport.input_sequence().load(Ordering::Acquire) as usize % SANDBOX_RING_BLOCKS;
        for owner in [
            protocol_v2::SlotOwner::Ready,
            protocol_v2::SlotOwner::Empty,
            protocol_v2::SlotOwner::Empty,
        ] {
            chain.begin_activation_quiesce();
            chain.discard_quiesced_output();
            assert_eq!(
                chain.poll_activation_quiesce_deferring_discard(),
                SandboxActivationQuiesceStatus::Ready
            );
            if owner == protocol_v2::SlotOwner::Empty {
                chain.discard_quiesced_output();
            }
            assert_eq!(chain.transport.output_owner_load(block), owner as u32);
            chain.resume_activation_quiesce();
        }
    }

    #[test]
    fn quiesce_accepts_certified_consumed_final_ok_receipt() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(!chain.process_block_rt(64));
        let sequence = chain.transport.input_sequence().load(Ordering::Acquire);
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        assert!(chain.transport.begin_output_read_for_quiesce(sequence));
        let header = chain.transport.read_output_header(block).unwrap();
        assert_eq!(header.status, 0);
        chain.activation_receipt_certificate.store(&header);
        chain.transport.end_output_read(sequence);
        chain.begin_activation_quiesce();
        assert_eq!(
            chain.poll_activation_quiesce_status(),
            SandboxActivationQuiesceStatus::Ready
        );
    }

    #[test]
    fn consumed_certificate_requires_accepted_native_epoch() {
        for accepted in [false, true] {
            let mut chain = SandboxGainChain::local_fallback(0);
            assert!(!chain.process_block_rt(64));
            let sequence = chain.transport.input_sequence().load(Ordering::Acquire);
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            assert!(chain.transport.begin_output_read_for_quiesce(sequence));
            let header = chain.transport.read_output_header(block).unwrap();
            chain.activation_receipt_certificate.store(&header);
            chain.transport.end_output_read(sequence);
            chain.reset_requires_control_thread = true;
            chain
                .transport
                .atomic_u32(EPOCH_ACCEPTED_VALID)
                .store(u32::from(accepted), Ordering::Release);
            chain
                .transport
                .atomic_u64(EPOCH_ACCEPTED_TARGET)
                .store(header.transport_epoch, Ordering::Release);
            chain.begin_activation_quiesce();
            assert_eq!(
                chain.poll_activation_quiesce_status(),
                if accepted {
                    SandboxActivationQuiesceStatus::Ready
                } else {
                    SandboxActivationQuiesceStatus::RecreateRequired
                }
            );
        }
    }

    #[test]
    fn legacy_bus_consumption_certifies_real_successful_sequence() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames);
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames);
        assert!(
            !chain
                .process_bus_buffers_rt_block(
                    64,
                    std::slice::from_ref(&input),
                    std::slice::from_ref(&output)
                )
                .ready
        );
        assert!(
            chain
                .process_bus_buffers_rt_block(64, &[input], &[output])
                .ready
        );
        assert_eq!(chain.output_sequence.load(Ordering::Acquire), 1);
        assert_eq!(
            chain.transport.output_owner_load(1),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert_eq!(
            chain
                .activation_receipt_certificate
                .sequence
                .load(Ordering::Acquire),
            1
        );
        assert_eq!(
            chain
                .activation_receipt_certificate
                .status
                .load(Ordering::Relaxed),
            0
        );
        assert_eq!(
            chain
                .strict_receipt_certificate
                .sequence
                .load(Ordering::Acquire),
            0
        );
    }

    #[test]
    fn legacy_bus_does_not_certify_consumed_input_gap() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames);
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames);
        let process = || {
            chain.process_bus_buffers_rt_block(
                64,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            )
        };
        let _ = process();
        chain
            .transport
            .input_owner_store(2, protocol_v2::SlotOwner::Ready);
        let _ = process();
        chain
            .transport
            .input_owner_store(2, protocol_v2::SlotOwner::Empty);
        let _ = process();
        let _ = process();
        let sequence = chain.transport.input_sequence().load(Ordering::Acquire);
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        assert_eq!(chain.transport.read_output_header(block).unwrap().status, 2);
        let _ = process();
        assert_eq!(chain.output_sequence.load(Ordering::Acquire), sequence);
        assert_eq!(
            chain.transport.output_owner_load(block),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert_ne!(
            chain
                .activation_receipt_certificate
                .sequence
                .load(Ordering::Acquire),
            sequence
        );
    }

    #[test]
    fn quiesce_rejects_consumed_bad_certificates_and_inflight_owner() {
        for case in 0..5 {
            let chain = SandboxGainChain::local_fallback(0);
            assert!(!chain.process_block_rt(64));
            let sequence = chain.transport.input_sequence().load(Ordering::Acquire);
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            assert!(chain.transport.begin_output_read_for_quiesce(sequence));
            let mut header = chain.transport.read_output_header(block).unwrap();
            match case {
                0 => header.status = 2,
                1 => header.session_id += 1,
                2 => header.input_render_start += 1,
                3 => header.frames += 1,
                _ => {}
            }
            chain.activation_receipt_certificate.store(&header);
            chain.transport.end_output_read(sequence);
            if case == 4 {
                chain.transport.output_owner_store(
                    (block + 1) % SANDBOX_RING_BLOCKS,
                    protocol_v2::SlotOwner::Writing,
                );
            }
            chain.begin_activation_quiesce();
            assert_eq!(
                chain.poll_activation_quiesce_status(),
                if case == 4 {
                    SandboxActivationQuiesceStatus::Pending
                } else {
                    SandboxActivationQuiesceStatus::RecreateRequired
                },
                "case {case}"
            );
        }
    }

    #[test]
    fn quiesce_rejects_consumed_final_input_gap_instead_of_waiting_forever() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(!chain.process_block_rt(64));
        let blocked = 2 % SANDBOX_RING_BLOCKS;
        chain
            .transport
            .input_owner_store(blocked, protocol_v2::SlotOwner::Ready);
        assert!(!chain.process_block_rt(64));
        chain
            .transport
            .input_owner_store(blocked, protocol_v2::SlotOwner::Empty);
        let _ = chain.process_block_rt(64);
        let _ = chain.process_block_rt(64);
        let sequence = chain.transport.input_sequence().load(Ordering::Acquire);
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        assert_eq!(chain.transport.read_output_header(block).unwrap().status, 2);
        assert!(chain.transport.begin_output_read_for_quiesce(sequence));
        chain.transport.end_output_read(sequence);
        chain.begin_activation_quiesce();
        assert_eq!(
            chain.poll_activation_quiesce_status(),
            SandboxActivationQuiesceStatus::RecreateRequired
        );
    }

    #[test]
    fn native_lane_restore_waits_for_epoch_and_retries_rejected_submission() {
        let mut chain = SandboxGainChain::local_fallback(0);
        assert!(chain.can_queue_native_restores([0].into_iter()));
        assert!(chain.queue_native_restore(SandboxParameterEvent {
            parameter_id: 0,
            sample_offset: 0,
            value: 0.375
        }));
        chain.cross_process = true;
        chain
            .transport
            .atomic_u32(EPOCH_ACCEPTED_VALID)
            .store(1, Ordering::Release);
        chain
            .transport
            .atomic_u64(EPOCH_ACCEPTED_TARGET)
            .store(1, Ordering::Release);
        chain.drain_native_restores(2);
        chain.cross_process = false;
        assert!(chain.native_restore_pending.load(Ordering::Acquire));
        chain.begin_activation_quiesce();
        chain.drain_native_restores(2);
        assert!(chain.native_restore_pending.load(Ordering::Acquire));
        chain.resume_activation_quiesce();
        chain.drain_native_restores(2);
        assert!(!chain.native_restore_pending.load(Ordering::Acquire));
        chain.process_block_offline(64);
        let events = chain.published_parameter_events_for_test();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].value, 0.375);
    }

    #[test]
    fn block_staging_admission_closes_atomically_with_quiesce() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(chain.begin_block(1));
        assert!(chain.set_input_frame(0, 0.25, -0.5));
        chain.begin_activation_quiesce();
        assert!(!chain.begin_block(1));
        assert!(!chain.set_input_frame(0, 0.75, 0.5));
        assert_eq!(
            f32::from_bits(chain.input_block[0].load(Ordering::Acquire)),
            0.25
        );
        assert_eq!(
            f32::from_bits(chain.input_block[1].load(Ordering::Acquire)),
            -0.5
        );
    }

    #[test]
    fn quiesce_waits_for_admitted_external_bus_publisher_before_freezing_watermark() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};

        let chain = SandboxGainChain::local_fallback(0);
        chain
            .submission_test_barrier
            .enabled
            .store(true, Ordering::Release);
        let publisher = std::thread::scope(|scope| {
            let _release_on_panic =
                SubmissionBarrierReleaseGuard(&chain.submission_test_barrier.released);
            let handle = scope.spawn(|| {
                let input = SandboxBusBuffer::new(0, 2, 64);
                let output = SandboxBusBuffer::new(0, 2, 64);
                chain.process_bus_buffers_rt_block(64, &[input], &[output])
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            while !chain
                .submission_test_barrier
                .admitted
                .load(Ordering::Acquire)
                && Instant::now() < deadline
            {
                std::thread::yield_now();
            }
            assert!(
                chain
                    .submission_test_barrier
                    .admitted
                    .load(Ordering::Acquire)
            );

            chain.begin_activation_quiesce();
            assert_eq!(
                chain.poll_activation_quiesce_status(),
                SandboxActivationQuiesceStatus::Pending
            );
            assert_eq!(
                chain.quiesce_watermark.load(Ordering::Acquire),
                QUIESCE_WATERMARK_UNSET
            );
            let rejected_input = SandboxBusBuffer::new(0, 2, 64);
            let rejected_output = SandboxBusBuffer::new(0, 2, 64);
            let rejected =
                chain.process_bus_buffers_rt_block(64, &[rejected_input], &[rejected_output]);
            assert!(!rejected.ready);
            assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 0);
            chain
                .submission_test_barrier
                .released
                .store(true, Ordering::Release);
            handle.join().expect("publisher thread panicked")
        });

        let submitted = chain.transport.input_sequence().load(Ordering::Acquire);
        assert_eq!(submitted, 1);
        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            let status = chain.poll_activation_quiesce_status();
            if status != SandboxActivationQuiesceStatus::Pending || Instant::now() >= deadline {
                break status;
            }
            std::thread::yield_now();
        };
        assert_eq!(chain.quiesce_watermark.load(Ordering::Acquire), submitted);
        assert!(!publisher.ready);
        // The local fallback completes synchronously inside the admitted call.
        // The spawned-helper variant below separately checks its child receipt.
        assert_eq!(status, SandboxActivationQuiesceStatus::Ready);
        assert!((0..SANDBOX_RING_BLOCKS).all(|block| {
            chain.transport.input_owner_load(block) != protocol_v2::SlotOwner::Reading as u32
                && chain.transport.output_owner_load(block)
                    != protocol_v2::SlotOwner::Writing as u32
        }));
    }

    #[test]
    fn quiesce_waits_for_admitted_external_bus_publisher_and_child_receipt() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};

        let host = discover_host_binary().expect("same-worktree rebuilt helper required");
        let chain = SandboxGainChain::spawn(host, 0).expect("spawn gain helper");
        chain
            .submission_test_barrier
            .enabled
            .store(true, Ordering::Release);
        std::thread::scope(|scope| {
            let _release_on_panic =
                SubmissionBarrierReleaseGuard(&chain.submission_test_barrier.released);
            let handle = scope.spawn(|| {
                let input = SandboxBusBuffer::new(0, 2, 64);
                let output = SandboxBusBuffer::new(0, 2, 64);
                chain.process_bus_buffers_rt_block(64, &[input], &[output])
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            while !chain
                .submission_test_barrier
                .admitted
                .load(Ordering::Acquire)
                && Instant::now() < deadline
            {
                std::thread::yield_now();
            }
            assert!(
                chain
                    .submission_test_barrier
                    .admitted
                    .load(Ordering::Acquire)
            );

            chain.begin_activation_quiesce();
            assert_eq!(
                chain.poll_activation_quiesce_status(),
                SandboxActivationQuiesceStatus::Pending
            );
            assert_eq!(
                chain.quiesce_watermark.load(Ordering::Acquire),
                QUIESCE_WATERMARK_UNSET
            );
            let rejected = chain.process_bus_buffers_rt_block(
                64,
                &[SandboxBusBuffer::new(0, 2, 64)],
                &[SandboxBusBuffer::new(0, 2, 64)],
            );
            assert!(!rejected.ready);
            assert_eq!(chain.transport.input_sequence().load(Ordering::Acquire), 0);

            chain
                .submission_test_barrier
                .released
                .store(true, Ordering::Release);
            let publisher = handle.join().expect("publisher thread panicked");
            assert!(!publisher.ready, "first live block is still priming");
        });

        let watermark = chain.transport.input_sequence().load(Ordering::Acquire);
        assert_eq!(watermark, 1);
        let block = watermark as usize % SANDBOX_RING_BLOCKS;
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            let status = chain.poll_activation_quiesce_status();
            if status != SandboxActivationQuiesceStatus::Pending || Instant::now() >= deadline {
                break status;
            }
            std::thread::yield_now();
        };
        assert_eq!(status, SandboxActivationQuiesceStatus::Ready);
        assert_eq!(chain.quiesce_watermark.load(Ordering::Acquire), watermark);
        assert_eq!(
            chain.transport.output_sequence().load(Ordering::Acquire),
            watermark
        );
        assert_eq!(
            chain.transport.input_owner_load(block),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert_eq!(
            chain.transport.output_owner_load(block),
            protocol_v2::SlotOwner::Empty as u32
        );
        for slot in 0..SANDBOX_RING_BLOCKS {
            assert_ne!(
                chain.transport.input_owner_load(slot),
                protocol_v2::SlotOwner::Reading as u32,
                "input slot {slot} remains Reading"
            );
            assert_ne!(
                chain.transport.output_owner_load(slot),
                protocol_v2::SlotOwner::Writing as u32,
                "output slot {slot} remains Writing"
            );
        }

        let header = chain.transport.read_output_header(block).unwrap();
        assert_eq!(header.request_id, watermark);
        assert_eq!(header.session_id, chain.ipc_session_id());
        assert_eq!(
            header.status, 0,
            "child receipt must be a successful receipt"
        );
        assert_eq!(
            header.stream_epoch,
            chain
                .transport
                .input_stream_epoch(block)
                .load(Ordering::Acquire)
        );
        assert_eq!(
            header.transport_epoch,
            chain
                .transport
                .atomic_u64(INPUT_TRANSPORT_EPOCH_BASE + block * 8)
                .load(Ordering::Acquire)
        );
        assert_eq!(
            header.plan_revision,
            chain
                .transport
                .atomic_u64(INPUT_PLAN_REVISION_BASE + block * 8)
                .load(Ordering::Acquire)
        );
        assert_eq!(
            header.state_epoch,
            chain
                .transport
                .atomic_u64(INPUT_STATE_EPOCH_BASE + block * 8)
                .load(Ordering::Acquire)
        );
        assert_eq!(
            header.input_render_start,
            chain
                .transport
                .input_render_start(block)
                .load(Ordering::Acquire)
        );
        assert_eq!(
            header.delivery_render_start,
            chain
                .transport
                .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
                .load(Ordering::Acquire)
        );
    }

    #[test]
    fn skipped_ready_input_is_reclaimed_only_after_latest_output_completion() {
        let chain = SandboxGainChain::local_fallback(0);
        make_input_ready(&chain.transport, 1, 64);
        chain.transport.input_sequence().store(2, Ordering::Release);
        chain.input_sequence.store(2, Ordering::Release);
        chain
            .transport
            .output_sequence()
            .store(2, Ordering::Release);
        chain.begin_activation_quiesce();
        assert_eq!(
            chain.poll_activation_quiesce_status(),
            SandboxActivationQuiesceStatus::RecreateRequired
        );
        assert_eq!(
            chain.transport.input_owner_load(1),
            protocol_v2::SlotOwner::Empty as u32
        );
        assert_eq!(
            chain.poll_activation_quiesce_status(),
            SandboxActivationQuiesceStatus::RecreateRequired,
            "failure remains latched instead of becoming Pending on the next poll"
        );
    }

    #[test]
    fn quiesce_does_not_reclaim_ready_input_while_any_output_is_writing() {
        let chain = SandboxGainChain::local_fallback(0);
        make_input_ready(&chain.transport, 1, 64);
        chain.transport.input_sequence().store(2, Ordering::Release);
        chain.input_sequence.store(2, Ordering::Release);
        chain
            .transport
            .output_sequence()
            .store(2, Ordering::Release);
        chain
            .transport
            .output_owner_store(7, protocol_v2::SlotOwner::Writing);
        chain.begin_activation_quiesce();
        assert_eq!(
            chain.poll_activation_quiesce_status(),
            SandboxActivationQuiesceStatus::Pending
        );
        assert_eq!(
            chain.transport.input_owner_load(1),
            protocol_v2::SlotOwner::Ready as u32
        );
    }

    fn hostblock_fixture(frames: usize) -> (SandboxGainChain, SandboxBlockContext) {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.bus_outputs = (0..3)
            .map(|index| SandboxBusDescriptor {
                index,
                direction: SandboxBusDirection::Output,
                role: SandboxBusRole::Main,
                channels: if index == 1 { 1 } else { 2 },
                active: true,
                name: format!("bus {index}"),
            })
            .collect();
        chain
            .transport
            .initialize_bus_descriptors(&chain.bus_inputs, &chain.bus_outputs);
        make_input_ready(&chain.transport, 1, frames);
        assert!(chain.transport.begin_output_block(1));
        let bits = [0x8000_0000, 0x0000_0001, 0x7fc0_0123, 0x3f80_0000];
        let left = (0..frames)
            .map(|i| f32::from_bits(bits[i % bits.len()]))
            .collect::<Vec<_>>();
        let right = (0..frames).map(|i| -(i as f32)).collect::<Vec<_>>();
        for bus in 0..3 {
            chain.transport.write_bus_output(
                1,
                bus,
                if bus == 1 { 1 } else { 2 },
                frames,
                &left,
                &right,
            );
        }
        chain.transport.publish_output_block(1);
        let header = chain.transport.read_output_header(1).unwrap();
        let context = SandboxBlockContext {
            session_id: header.session_id,
            stream_epoch: header.stream_epoch,
            transport_epoch: header.transport_epoch,
            plan_revision: header.plan_revision,
            state_epoch: header.state_epoch,
            render_start: header.delivery_render_start,
            delivery_render_start: header.delivery_render_start + frames as u64,
        };
        (chain, context)
    }

    #[test]
    fn hostblock_plane_copy_matches_scalar_for_malformed_and_short_bus_records() {
        let (chain, _) = hostblock_fixture(7);
        assert!(chain.transport.begin_output_read(1));
        let offset = v2_bus_record_offset(1, true, 0);
        let original =
            protocol_v2::BusRecord::decode(&chain.transport.mmap[offset..offset + 32]).unwrap();
        for mutation in 0..10 {
            let mut record = original;
            match mutation {
                0 => {}
                1 => record.bus_id = 4,
                2 => record.channels = 1,
                3 => record.format = 9,
                4 => record.flags = 1,
                5 => record.audio_offset += 4,
                6 => record.channel_stride_bytes += 4,
                7 => record.capacity_frames = 0,
                8 => record.capacity_frames = 3,
                9 => record.capacity_frames = u32::MAX,
                _ => unreachable!(),
            }
            chain.transport.write_v2_bytes(offset, &record.encode());
            let output = SandboxBusBuffer::new(0, 2, 16);
            let (left, right) = chain.transport.bus_output_planes(1, 0, 16);
            AtomicSinks(std::slice::from_ref(&output)).copy_bus(0, 16, left, right);
            let mut left_plain = [1.0; 16];
            let mut right_plain = [1.0; 16];
            let mut plain = [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut left_plain,
                right: &mut right_plain,
            }];
            plain.as_mut_slice().copy_bus(0, 16, left, right);
            for frame in 0..16 {
                let (left, right) = chain.transport.bus_output_frame(1, 0, frame);
                assert_eq!(
                    output.left()[frame].load(Ordering::Relaxed),
                    left.to_bits(),
                    "mutation={mutation} frame={frame}"
                );
                assert_eq!(
                    output.right()[frame].load(Ordering::Relaxed),
                    right.to_bits()
                );
                assert_eq!(left_plain[frame].to_bits(), left.to_bits());
                assert_eq!(right_plain[frame].to_bits(), right.to_bits());
            }
        }
        chain.transport.end_output_read(1);
    }

    #[test]
    fn hostblock_staging_matches_scalar_bits_and_honors_submission_barrier() {
        let chain = SandboxGainChain::local_fallback(0);
        let audio = (0..7)
            .map(|i| {
                (
                    f32::from_bits(0x8000_0000 + i),
                    f32::from_bits(0x7fc0_0000 + i),
                )
            })
            .collect::<Vec<_>>();
        assert!(chain.begin_block(7));
        for (frame, &(left, right)) in audio.iter().enumerate() {
            assert!(chain.set_input_frame(frame, left, right));
        }
        let scalar = chain
            .input_block
            .iter()
            .map(|sample| sample.load(Ordering::Relaxed))
            .collect::<Vec<_>>();
        assert!(chain.begin_block(7));
        assert!(chain.set_input_block(audio.iter().copied()));
        assert_eq!(
            scalar,
            chain
                .input_block
                .iter()
                .map(|sample| sample.load(Ordering::Relaxed))
                .collect::<Vec<_>>()
        );
        assert!(!chain.set_input_block(std::iter::repeat_n((0.0, 0.0), chain.block_frames() + 1)));
        chain
            .submission_gate
            .store(ACTIVATION_CLOSED, Ordering::Release);
        assert!(!chain.set_input_block(audio.iter().copied()));
    }

    #[test]
    fn hostblock_receipt_multibus_partial_bits_and_underrun() {
        let (chain, context) = hostblock_fixture(7);
        let outputs = (0..3)
            .map(|bus| SandboxBusBuffer::new(bus, if bus == 1 { 1 } else { 2 }, 16))
            .collect::<Vec<_>>();
        let mut sinks = AtomicSinks(&outputs);
        assert_eq!(
            chain.read_rt_receipt(2, context, &mut sinks, 16, true, false, true),
            SandboxBlockStatus::Ready
        );
        let bits = [0x8000_0000, 0x0000_0001, 0x7fc0_0123, 0x3f80_0000];
        for output in &outputs {
            for frame in 0..16 {
                assert_eq!(
                    output.left()[frame].load(Ordering::Relaxed),
                    if frame < 7 { bits[frame % 4] } else { 0 }
                );
                if output.channels == 2 {
                    assert_eq!(
                        output.right()[frame].load(Ordering::Relaxed),
                        if frame < 7 {
                            (-(frame as f32)).to_bits()
                        } else {
                            0
                        }
                    );
                }
            }
        }
        assert_eq!(
            chain.read_rt_receipt(3, context, &mut sinks, 16, true, false, true),
            SandboxBlockStatus::Failed
        );
        for output in &outputs {
            assert!(
                output
                    .left()
                    .iter()
                    .all(|sample| sample.load(Ordering::Relaxed) == 0)
            );
            assert!(
                output
                    .right()
                    .iter()
                    .all(|sample| sample.load(Ordering::Relaxed) == 0)
            );
        }
        assert_eq!(chain.underrun_count(), 1);
    }

    #[test]
    #[ignore = "release host-side receipt sanity timing; no child DSP"]
    fn hostblock_receipt_microbenchmark() {
        const CHAINS: usize = 65;
        const FRAMES: usize = 256;
        const CALLBACKS: usize = 300;
        let fixtures = (0..CHAINS)
            .map(|_| hostblock_fixture(FRAMES))
            .collect::<Vec<_>>();
        let outputs = (0..CHAINS)
            .map(|_| SandboxBusBuffer::new(0, 2, FRAMES))
            .collect::<Vec<_>>();
        for _ in 0..5 {
            let mut elapsed = std::time::Duration::ZERO;
            for _ in 0..CALLBACKS {
                // Re-arm the identical receipt outside the timed section. Only this
                // thread accesses the anonymous fixture; production uses the owner CAS.
                for (chain, _) in &fixtures {
                    chain
                        .transport
                        .output_owner_store(1, protocol_v2::SlotOwner::Ready);
                }
                let start = Instant::now();
                for ((chain, context), output) in fixtures.iter().zip(&outputs) {
                    let mut sinks = AtomicSinks(std::slice::from_ref(output));
                    assert_eq!(
                        std::hint::black_box(
                            chain.read_rt_receipt(
                                2, *context, &mut sinks, FRAMES, true, false, true
                            )
                        ),
                        SandboxBlockStatus::Ready
                    );
                }
                elapsed += start.elapsed();
            }
            eprintln!(
                "hostblock_receipt_ns_per_65x256_callback={}",
                elapsed.as_nanos() / CALLBACKS as u128
            );
        }
    }

    #[test]
    fn rt_bus_reader_discards_stale_payload_even_when_global_sequence_is_ahead() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let input = SandboxBusBuffer::new(0, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);

        // Slot 1 still contains an old generation. At local input sequence 9,
        // the next input is 10 and the fixed-latency reader expects output 9.
        let stale_left = vec![0.9_f32; frames];
        let stale_right = vec![-0.9_f32; frames];
        make_input_ready(&chain.transport, 1, frames);
        assert!(chain.transport.begin_output_block(1));
        chain
            .transport
            .write_bus_output(1, 0, 2, frames, &stale_left, &stale_right);
        chain.transport.publish_output_block(1);
        chain.input_sequence.store(9, Ordering::Release);
        chain.last_block_frames.store(frames, Ordering::Release);
        chain.last_block_valid.store(true, Ordering::Release);

        let result = chain.process_bus_buffers_rt_block(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );

        assert!(!result.ready, "stale slot must be treated as an underrun");
        assert_eq!(chain.underrun_count(), 1);
        assert!(
            output
                .left()
                .iter()
                .all(|sample| f32::from_bits(sample.load(Ordering::Acquire)) == 0.0)
        );
        assert!(
            output
                .right()
                .iter()
                .all(|sample| f32::from_bits(sample.load(Ordering::Acquire)) == 0.0)
        );
    }

    #[test]
    fn output_ring_never_accepts_a_payload_during_concurrent_slot_reuse() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for sequence in 1..=20_000_u64 {
                    if transport.reserve_input_slot(sequence) {
                        let block = sequence as usize % SANDBOX_RING_BLOCKS;
                        transport
                            .input_frame_count(block)
                            .store(16, Ordering::Release);
                        transport
                            .input_generation(block)
                            .store(sequence, Ordering::SeqCst);
                        transport
                            .input_stream_epoch(block)
                            .store(sequence, Ordering::Release);
                        transport
                            .input_render_start(block)
                            .store(0, Ordering::Release);
                        transport
                            .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
                            .store(16, Ordering::Release);
                        let _ = transport.input_owner_cas(
                            block,
                            protocol_v2::SlotOwner::Writing,
                            protocol_v2::SlotOwner::Ready,
                        );
                    }
                    if !transport.begin_output_block(sequence) {
                        std::thread::yield_now();
                        continue;
                    }
                    let value = sequence as f32;
                    let left = [value; 16];
                    let right = [-value; 16];
                    transport.write_bus_output(sequence, 0, 2, 16, &left, &right);
                    transport.publish_output_block(sequence);
                }
            });
            for _ in 0..20_000 {
                let sequence = transport.output_sequence().load(Ordering::Acquire);
                if sequence == 0 || !transport.begin_output_read(sequence) {
                    continue;
                }
                let mut samples = [(0.0, 0.0); 16];
                for (frame, sample) in samples.iter_mut().enumerate() {
                    *sample = transport.bus_output_frame(sequence, 0, frame);
                }
                transport.end_output_read(sequence);
                let expected = sequence as f32;
                assert!(
                    samples
                        .iter()
                        .all(|&(left, right)| left == expected && right == -expected)
                );
            }
        });
    }

    #[test]
    fn transport_info_slot_never_exposes_a_torn_snapshot_during_reuse() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let first = transport_fixture(1);
        let second = transport_fixture(2);
        transport.write_transport_info(0, &first);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for index in 0..50_000 {
                    transport
                        .write_transport_info(0, if index & 1 == 0 { &second } else { &first });
                }
            });
            for _ in 0..50_000 {
                let snapshot = transport.read_transport_info(0);
                assert!(
                    snapshot == first
                        || snapshot == second
                        || snapshot == SandboxTransportInfo::default()
                );
            }
        });
    }

    #[test]
    fn editor_ring_is_bounded_and_reports_overwrite() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        for index in 1..=(MAX_EDITOR_EVENTS as u64 + 3) {
            transport.push_editor_event(SandboxEditorEvent {
                kind: SandboxEditorEventKind::PerformEdit,
                parameter_id: index as u32,
                value: index as f64,
                gesture_id: 7,
            });
        }
        let published = transport.editor_event_sequence().load(Ordering::Acquire);
        assert_eq!(published, (MAX_EDITOR_EVENTS + 3) as u64);
        let first = published - MAX_EDITOR_EVENTS as u64 + 1;
        assert_eq!(transport.read_editor_event(first).unwrap().parameter_id, 4);
        assert!(transport.read_editor_event(1).is_none());
    }

    fn editor_event(kind: SandboxEditorEventKind, gesture_id: u64) -> SandboxEditorEvent {
        SandboxEditorEvent {
            kind,
            parameter_id: 9,
            value: 0.5,
            gesture_id,
        }
    }

    #[test]
    fn external_value_stream_does_not_invalidate_authoritative_capture() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 1));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        let token = chain
            .editor_capture_token()
            .expect("external stream boundary");
        for gesture in 2..302 {
            chain
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, gesture));
        }
        assert!(
            chain.editor_capture_token_is_current(token),
            "vendor-only notifications during getState must not discard the blob"
        );
        chain.drain_editor_events(MAX_EDITOR_EVENTS);
        let token = chain.editor_capture_token().unwrap();
        assert!(chain.acknowledge_authoritative_editor_state(token));
        assert!(
            !chain
                .editor_capture_token()
                .unwrap()
                .requires_authoritative_commit(),
            "a fully captured vendor boundary must not keep clearing later user overrides"
        );
    }

    #[test]
    fn external_stream_acknowledgement_preserves_active_user_gesture() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 1));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        chain.acknowledge_editor_external_state_change(batch.publication_sequence);
        assert!(
            chain.editor_capture_token().is_none(),
            "a vendor value cannot fabricate End for the user's active Begin"
        );
    }

    #[test]
    fn thousands_of_preset_gestures_recover_without_losing_an_active_user_boundary() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        for gesture in 1..4001 {
            for kind in [
                SandboxEditorEventKind::BeginEdit,
                SandboxEditorEventKind::PerformEdit,
                SandboxEditorEventKind::EndEdit,
            ] {
                chain
                    .transport
                    .push_editor_event(editor_event(kind, gesture));
            }
        }
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(batch.dropped > 10_000);
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        let token = chain.editor_capture_token().unwrap();
        assert!(token.requires_authoritative_commit());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 5000));
        for gesture in 6000..10000 {
            chain
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, gesture));
        }
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!chain.editor_capture_token_is_current(token));
        assert!(!chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 5000));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn restart_notification_and_vendor_stream_preserve_real_gesture_commit_ack() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        // ExternalState is also restartComponent(kParamValuesChanged).
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        let token = chain.editor_capture_token().unwrap();
        assert!(token.requires_authoritative_commit());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 42));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(
            chain.editor_capture_token().is_none(),
            "End waits for CommandBus commit acknowledgement"
        );
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn vendor_notifications_after_close_allow_reopen_without_false_uncertainty() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 0));
        assert!(chain.acknowledge_editor_close(batch.publication_sequence));
        chain.attach_editor_consumer();
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn vendor_callbacks_without_an_editor_are_absorbed_for_authoritative_capture() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(chain.editor_capture_token().is_some());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 1));
        let token = chain
            .editor_capture_token()
            .expect("an unattended callback is opaque vendor state");
        assert!(token.requires_authoritative_commit());
        assert!(chain.editor_capture_token_is_current(token));
        assert!(chain.acknowledge_authoritative_editor_state(token));
        assert!(
            !chain
                .editor_capture_token()
                .unwrap()
                .requires_authoritative_commit()
        );
    }

    #[test]
    fn capture_token_tracks_drained_gesture_begin_and_end() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 17));
        chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.editor_capture_token().is_none());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 17));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 17));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.events.len(), 2);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        let token = chain.editor_capture_token().expect("gesture ended");
        assert!(chain.editor_capture_token_is_current(token));

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 18));
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn unattended_begin_is_vendor_state_without_fabricating_a_user_end() {
        let chain = SandboxGainChain::local_fallback(0);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        let token = chain
            .editor_capture_token()
            .expect("no editor consumer owns a user gesture");
        assert!(chain.editor_capture_token_is_current(token));
        assert!(chain.acknowledge_authoritative_editor_state(token));
    }

    #[test]
    fn unsettled_event_query_ignores_latched_uncertainty_alone() {
        let uncertain = SandboxGainChain::local_fallback(0);
        uncertain.mark_editor_capture_uncertain();
        assert!(!uncertain.editor_has_unsettled_events());

        let active = SandboxGainChain::local_fallback(0);
        active
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 18));
        assert!(active.editor_has_unsettled_events());
        active.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(active.editor_has_unsettled_events());
    }

    #[test]
    fn completed_synthetic_triplet_stays_capture_blocked_until_host_ack() {
        let chain = SandboxGainChain::local_fallback(0);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::SyntheticBeginEdit, 31));
        chain.transport.push_editor_event(editor_event(
            SandboxEditorEventKind::SyntheticPerformEdit,
            31,
        ));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::SyntheticEndEdit, 31));

        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.events.len(), 3);
        assert!(batch.events.iter().all(|event| event.kind.is_synthetic()));
        // The host intentionally withholds this ack while its trailing-window
        // value is pending, so a capture token cannot race that commit.
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn event_overflow_recovers_at_an_authoritative_state_boundary() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        for index in 0..=(MAX_EDITOR_EVENTS as u64) {
            chain
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, index));
        }
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(batch.dropped > 0);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        let token = chain
            .editor_capture_token()
            .expect("overflow is now drained");
        assert!(token.requires_authoritative_commit());
        assert!(chain.acknowledge_authoritative_editor_state(token));
    }

    #[test]
    fn explicit_open_editor_gesture_remains_blocked_until_host_acknowledgement() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 42));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!batch.capture_uncertain);
        assert!(chain.editor_capture_token().is_none());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 42));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn unrecognized_published_event_invalidates_capture_until_editor_close() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.transport.push_unrecognized_editor_event(u32::MAX);
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.dropped, 1);
        assert!(chain.editor_capture_token().is_none());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.editor_capture_token().is_none());
        assert!(batch.capture_uncertain);
        assert!(!chain.acknowledge_editor_close(batch.publication_sequence));
    }

    #[test]
    fn editor_close_preserves_events_for_supervisor_before_close_boundary() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain.cross_process = true;
        let (command_tx, command_rx) = std::sync::mpsc::sync_channel(1);
        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
        chain.control_tx = Mutex::new(Some(command_tx));
        chain.control_rx = Mutex::new(Some(response_rx));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        let chain = std::sync::Arc::new(chain);
        assert!(chain.editor_capture_token().is_none());

        let child_transport = std::sync::Arc::clone(&chain);
        let child = std::thread::spawn(move || {
            assert_eq!(command_rx.recv().unwrap().0, "editor_close\n");
            child_transport
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
            response_tx.send("ok".to_owned()).unwrap();
        });

        chain.close_editor().unwrap();
        child.join().unwrap();
        assert!(
            chain.editor_capture_token().is_none(),
            "close acknowledgement must not let capture race supervisor event handling"
        );
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.events.len(), 2);
        assert_eq!(batch.events[0].kind, SandboxEditorEventKind::BeginEdit);
        assert_eq!(batch.events[0].gesture_id, 42);
        assert_eq!(batch.events[1].kind, SandboxEditorEventKind::WindowClosed);
        assert!(!batch.capture_uncertain);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn closed_editor_boundary_requires_consumer_ack_after_drain() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        assert!(!chain.acknowledge_editor_close(1));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!batch.capture_uncertain);
        assert!(chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn callbacks_after_close_boundary_keep_capture_uncertain() {
        let chain = SandboxGainChain::local_fallback(0);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 81));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 81));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(batch.capture_uncertain);
        assert!(!chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());
    }

    #[test]
    fn uncertain_editor_requires_processor_replacement_for_capture() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.transport.push_unrecognized_editor_event(u32::MAX);
        chain.drain_editor_events(MAX_EDITOR_EVENTS);
        let close = editor_event(SandboxEditorEventKind::WindowClosed, 0);
        chain.transport.push_editor_event(close);
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());

        // A newly instantiated processor begins at the project/blob boundary.
        let replacement = SandboxGainChain::local_fallback(0);
        assert!(replacement.editor_capture_token().is_some());
    }

    #[test]
    fn active_restore_blocks_capture_and_completion_invalidates_old_token() {
        let chain = SandboxGainChain::local_fallback(0);
        let token = chain.editor_capture_token().expect("initial boundary");
        let guard = chain.begin_editor_restore();
        let second_guard = chain.begin_editor_restore();
        assert!(chain.editor_capture_token().is_none());
        assert!(!chain.editor_capture_token_is_current(token));
        drop(guard);
        assert!(chain.editor_capture_token().is_none());
        drop(second_guard);
        assert!(chain.editor_capture_token().is_some());
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn direct_restore_keeps_capture_blocked_until_control_response() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.cross_process = true;
        let (command_tx, command_rx) = std::sync::mpsc::sync_channel(1);
        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
        chain.control_tx = Mutex::new(Some(command_tx));
        chain.control_rx = Mutex::new(Some(response_rx));
        let chain = std::sync::Arc::new(chain);
        let token = chain.editor_capture_token().expect("initial boundary");

        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        let child = std::thread::spawn(move || {
            let command = command_rx.recv().unwrap().0;
            assert!(command.starts_with("editor_restore 9 "));
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            response_tx.send("ok".to_owned()).unwrap();
        });

        let restore_chain = std::sync::Arc::clone(&chain);
        let restore = std::thread::spawn(move || restore_chain.restore_editor_parameter(9, 0.75));
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("restore command entered control worker");
        assert!(chain.editor_capture_token().is_none());
        assert!(!chain.editor_capture_token_is_current(token));

        release_tx.send(()).unwrap();
        assert!(restore.join().unwrap().is_ok());
        child.join().unwrap();
        assert!(chain.editor_capture_token().is_some());
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn bus_transport_rejects_unsupported_width_without_publishing() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = [0.25_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut right = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let accepted = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[SandboxInputBus {
                index: 0,
                channels: 3,
                left: Some(&input),
                right: Some(&input),
            }],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut right,
            }],
        );
        assert!(!accepted);
        assert_eq!(output[0], 0.0);
        assert_eq!(right[0], 0.0);
    }

    #[test]
    fn bus_transport_rejects_width_mismatch_against_ready_descriptor() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = [0.25_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut right = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let accepted = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[SandboxInputBus {
                index: 0,
                channels: 1,
                left: Some(&input),
                right: None,
            }],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut right,
            }],
        );
        assert!(!accepted);
        assert_eq!(output[0], 0.0);
        assert_eq!(right[0], 0.0);
    }

    #[test]
    #[ignore = "manual parent-side RT transport microbenchmark"]
    fn benchmark_22_chain_bus_transport_512_frames() {
        const CHAINS: usize = 22;
        const FRAMES: usize = 512;
        const CALLBACKS_PER_TRIAL: usize = 2_000;
        const TRIALS: usize = 5;

        let chains = (0..CHAINS)
            .map(|_| {
                let transport = SandboxTransport::anonymous(0).unwrap();
                let ready = ReadyMessage {
                    latency: 0,
                    parameters: Vec::new(),
                    bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
                    bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
                    accepts_midi: false,
                    is_instrument: false,
                    offline_rendering_enabled: None,
                    ipc_v2: None,
                    subspan_qualification: SubspanQualification::default(),
                };
                SandboxGainChain::from_transport(transport, ready, FRAMES, None, None, None, false)
            })
            .collect::<Vec<_>>();
        let inputs = (0..CHAINS)
            .map(|_| SandboxBusBuffer::new(0, 2, FRAMES))
            .collect::<Vec<_>>();
        let outputs = (0..CHAINS)
            .map(|_| SandboxBusBuffer::new(0, 2, FRAMES))
            .collect::<Vec<_>>();
        for input in &inputs {
            for frame in 0..FRAMES {
                input.left()[frame].store((frame as f32).to_bits(), Ordering::Relaxed);
                input.right()[frame].store((-(frame as f32)).to_bits(), Ordering::Relaxed);
            }
        }

        let mut elapsed = Vec::with_capacity(TRIALS);
        for _ in 0..TRIALS {
            let start = Instant::now();
            for _ in 0..CALLBACKS_PER_TRIAL {
                for index in 0..CHAINS {
                    let _ = chains[index].process_bus_buffers_rt_block(
                        FRAMES,
                        std::slice::from_ref(&inputs[index]),
                        std::slice::from_ref(&outputs[index]),
                    );
                }
            }
            elapsed.push(start.elapsed().as_nanos() / CALLBACKS_PER_TRIAL as u128);
        }
        eprintln!("sandbox_bus_transport_ns_per_22_chain_callback={elapsed:?}");
    }

    #[test]
    fn disconnected_sidechain_clears_previous_transport_samples() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.bus_inputs.push(SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        });
        chain
            .transport
            .initialize_bus_descriptors(&chain.bus_inputs, &chain.bus_outputs);
        let main = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let side_left = [0.75_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let side_right = [0.5_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output_right = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let _ = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[
                SandboxInputBus {
                    index: 0,
                    channels: 2,
                    left: Some(&main),
                    right: Some(&main),
                },
                SandboxInputBus {
                    index: 1,
                    channels: 2,
                    left: Some(&side_left),
                    right: Some(&side_right),
                },
            ],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut output_right,
            }],
        );
        let _ = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[
                SandboxInputBus {
                    index: 0,
                    channels: 2,
                    left: Some(&main),
                    right: Some(&main),
                },
                SandboxInputBus {
                    index: 1,
                    channels: 2,
                    left: None,
                    right: None,
                },
            ],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut output_right,
            }],
        );
        let mut cleared_left = [1.0_f32; 1];
        let mut cleared_right = [1.0_f32; 1];
        chain
            .transport
            .read_bus_input(2, 1, 2, 1, &mut cleared_left, &mut cleared_right);
        assert_eq!(cleared_left, [0.0]);
        assert_eq!(cleared_right, [0.0]);
    }

    #[test]
    fn bus_publication_preserves_legacy_audio_across_large_small_large_blocks() {
        const CAPACITY: usize = DEFAULT_SANDBOX_BLOCK_FRAMES;
        let chain = SandboxGainChain::local_fallback(0);
        let input = SandboxBusBuffer::new(0, 2, CAPACITY);
        let output = SandboxBusBuffer::new(0, 2, CAPACITY);
        let mut left = [0.0_f32; CAPACITY];
        let mut right = [0.0_f32; CAPACITY];

        // Sequence 9 reuses sequence 1's large-block slot with a smaller
        // block. Sequence 10 then reuses a prior small-block slot at full size.
        for (call, frames) in [128, 64, 64, 64, 64, 64, 64, 64, 64, 128]
            .into_iter()
            .enumerate()
        {
            let base = 1_000.0 + call as f32 * 1_000.0;
            for frame in 0..frames {
                input.left()[frame].store((base + frame as f32).to_bits(), Ordering::Relaxed);
                input.right()[frame].store((-(base + frame as f32)).to_bits(), Ordering::Relaxed);
            }
            let result = chain.process_bus_buffers_rt_block(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            );
            if call == 0 {
                assert!(!result.ready, "first block is the fixed-latency warmup");
            } else {
                assert!(result.ready);
            }

            let sequence = chain.input_sequence.load(Ordering::Acquire);
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            assert_eq!(
                chain
                    .transport
                    .input_frame_count(block)
                    .load(Ordering::Acquire) as usize,
                frames
            );
            chain.transport.read_bus_input(
                sequence,
                0,
                2,
                frames,
                &mut left[..frames],
                &mut right[..frames],
            );
            for frame in 0..frames {
                let expected_left = base + frame as f32;
                let expected_right = -expected_left;
                assert_eq!(left[frame], expected_left);
                assert_eq!(right[frame], expected_right);
                assert_eq!(
                    f32::from_bits(
                        chain
                            .transport
                            .input_sample(block, frame * CHANNELS)
                            .load(Ordering::Acquire)
                    ),
                    expected_left
                );
                assert_eq!(
                    f32::from_bits(
                        chain
                            .transport
                            .input_sample(block, frame * CHANNELS + 1)
                            .load(Ordering::Acquire)
                    ),
                    expected_right
                );
            }
        }
    }

    #[test]
    fn bus_publication_without_main_input_keeps_sidechain_and_legacy_silence() {
        const FRAMES: usize = DEFAULT_SANDBOX_BLOCK_FRAMES;
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.bus_inputs = vec![SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        }];
        chain
            .transport
            .initialize_bus_descriptors(&chain.bus_inputs, &chain.bus_outputs);
        let input = SandboxBusBuffer::new(1, 2, FRAMES);
        let output = SandboxBusBuffer::new(0, 2, FRAMES);
        for frame in 0..FRAMES {
            input.left()[frame].store(0.25_f32.to_bits(), Ordering::Relaxed);
            input.right()[frame].store((-0.5_f32).to_bits(), Ordering::Relaxed);
        }

        let result = chain.process_bus_buffers_rt_block(
            FRAMES,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert!(!result.ready, "first block is the fixed-latency warmup");
        let sequence = chain.input_sequence.load(Ordering::Acquire);
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let mut left = [0.0_f32; FRAMES];
        let mut right = [0.0_f32; FRAMES];
        chain
            .transport
            .read_bus_input(sequence, 1, 2, FRAMES, &mut left, &mut right);
        assert!(left.iter().all(|sample| *sample == 0.25));
        assert!(right.iter().all(|sample| *sample == -0.5));
        assert!(left.iter().zip(&right).all(|(l, r)| l != r));
        assert!(
            (0..FRAMES * CHANNELS).all(|sample| chain
                .transport
                .input_sample(block, sample)
                .load(Ordering::Acquire)
                == 0),
            "legacy stereo input remains silent without a main bus"
        );
        assert!(
            (0..FRAMES * CHANNELS).all(|sample| chain
                .transport
                .bus_input_sample(0, block, sample)
                .load(Ordering::Acquire)
                == 0),
            "sidechain publication must not synthesize a main-bus mirror"
        );
    }

    #[test]
    fn legacy_process_block_still_mirrors_main_bus_input() {
        const FRAMES: usize = 32;
        let chain = SandboxGainChain::local_fallback(0);
        for frame in 0..FRAMES {
            assert!(chain.set_input_frame(frame, frame as f32, -(frame as f32)));
        }

        assert!(!chain.process_block_rt(FRAMES), "first block is warmup");
        let sequence = chain.input_sequence.load(Ordering::Acquire);
        let mut left = [0.0_f32; FRAMES];
        let mut right = [0.0_f32; FRAMES];
        chain
            .transport
            .read_bus_input(sequence, 0, 2, FRAMES, &mut left, &mut right);
        for frame in 0..FRAMES {
            assert_eq!(left[frame], frame as f32);
            assert_eq!(right[frame], -(frame as f32));
        }
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn vst3_same_latency_renotification_preserves_ready_value() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        admit_vst3_ready_latency(&transport, 4113);
        publish_vst3_latency(&transport, 4113);
        assert_eq!(
            transport.child_delay_samples().load(Ordering::Acquire),
            4113
        );
        assert_eq!(
            transport.raw_latency_samples().load(Ordering::Acquire),
            4113
        );
        assert_eq!(transport.latency_clamped().load(Ordering::Acquire), 0);
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn native_latency_publication_keeps_raw_value() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        publish_vst3_latency(&transport, MAX_SANDBOX_LATENCY_SAMPLES as u32 + 17);
        assert_eq!(
            transport.child_delay_samples().load(Ordering::Acquire),
            MAX_SANDBOX_LATENCY_SAMPLES as u32 + 17
        );
        assert_eq!(
            transport.raw_latency_samples().load(Ordering::Acquire),
            MAX_SANDBOX_LATENCY_SAMPLES as u32 + 17
        );
        assert_eq!(transport.latency_clamped().load(Ordering::Acquire), 0);
        publish_vst3_latency(&transport, 31);
        assert_eq!(transport.child_delay_samples().load(Ordering::Acquire), 31);
        assert_eq!(transport.raw_latency_samples().load(Ordering::Acquire), 31);
        assert_eq!(transport.latency_clamped().load(Ordering::Acquire), 0);
    }

    #[test]
    fn vst3_ready_admission_publishes_the_exact_raw_latency_and_saturates_pdc() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        admit_vst3_ready_latency(&transport, MAX_SANDBOX_LATENCY_SAMPLES as u32 + 17);
        assert_eq!(
            transport.child_delay_samples().load(Ordering::Acquire),
            MAX_SANDBOX_LATENCY_SAMPLES as u32 + 17
        );
        assert_eq!(transport.latency_clamped().load(Ordering::Acquire), 0);

        let mut chain = SandboxGainChain::local_fallback(0);
        chain.cross_process = true;
        admit_vst3_ready_latency(&chain.transport, u32::MAX);
        assert_eq!(chain.raw_latency_samples(), u32::MAX);
        assert_eq!(chain.dynamic_latency_samples(), u32::MAX);
    }

    #[test]
    fn legacy_main_bus_mirrors_both_directions() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = [0.25_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES * CHANNELS];
        let mut interleaved_input = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES * CHANNELS];
        for frame in 0..DEFAULT_SANDBOX_BLOCK_FRAMES {
            interleaved_input[frame * CHANNELS] = input[frame];
            interleaved_input[frame * CHANNELS + 1] = -input[frame];
        }
        let _ = chain.process_interleaved_block_rt(&interleaved_input, &mut output);
        let mut bus_left = [0.0_f32; 1];
        let mut bus_right = [0.0_f32; 1];
        chain
            .transport
            .read_bus_input(1, 0, 2, 1, &mut bus_left, &mut bus_right);
        assert_eq!(bus_left, [0.25]);
        assert_eq!(bus_right, [-0.25]);
        let mut legacy_left = [0.0_f32; 1];
        let mut legacy_right = [0.0_f32; 1];
        chain
            .transport
            .read_bus_output(1, 0, 2, 1, &mut legacy_left, &mut legacy_right);
        assert_eq!(legacy_left, [0.25]);
        assert_eq!(legacy_right, [-0.25]);
    }

    #[test]
    fn auxiliary_bus_slots_are_isolated_in_the_fixed_mapping() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let descriptors = vec![SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        }];
        let outputs = vec![SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Output,
            role: SandboxBusRole::Auxiliary,
            channels: 2,
            active: true,
            name: "Auxiliary".to_owned(),
        }];
        transport.initialize_bus_descriptors(&descriptors, &outputs);
        transport.write_bus_input(3, 1, 2, 2, Some(&[0.2, 0.3]), Some(&[0.4, 0.5]));
        transport.write_bus_output(3, 1, 2, 2, &[0.6, 0.7], &[0.8, 0.9]);
        let mut left = [0.0; 2];
        let mut right = [0.0; 2];
        transport.read_bus_input(3, 1, 2, 2, &mut left, &mut right);
        assert_eq!(left, [0.2, 0.3]);
        assert_eq!(right, [0.4, 0.5]);
        left.fill(0.0);
        right.fill(0.0);
        transport.read_bus_output(3, 1, 2, 2, &mut left, &mut right);
        assert_eq!(left, [0.6, 0.7]);
        assert_eq!(right, [0.8, 0.9]);
    }
}

#[cfg(test)]
mod sandbox_diagnostic_tests {
    use super::*;

    #[test]
    fn diagnostics_require_the_exact_opt_in_value() {
        assert!(!sandbox_diagnostics_requested(None));
        assert!(!sandbox_diagnostics_requested(Some("")));
        assert!(!sandbox_diagnostics_requested(Some("true")));
        assert!(!sandbox_diagnostics_requested(Some("0")));
        assert!(sandbox_diagnostics_requested(Some("1")));
    }

    #[test]
    fn diagnostic_categories_never_include_plugin_error_text() {
        let plugin_error = SandboxError::SharedMemory("vendor detail must stay private".into());
        let io_error = SandboxError::Io(io::Error::other("private path"));

        assert_eq!(
            sandbox_error_diagnostic_category(&plugin_error, Duration::ZERO),
            "sandbox_error"
        );
        assert_eq!(
            sandbox_error_diagnostic_category(&io_error, Duration::ZERO),
            "io_error"
        );
        assert_eq!(
            sandbox_error_diagnostic_category(&SandboxError::Unhealthy, Duration::ZERO),
            "unavailable"
        );
        assert_eq!(
            sandbox_error_diagnostic_category(&SandboxError::Unhealthy, SANDBOX_STATE_TIMEOUT),
            "timeout"
        );
        assert_eq!(plugin_state_response_category("ok"), "ok");
        for unknown in [
            "future_reply",
            "no_clap_state extra",
            "ok extra",
            "no_clap_state",
        ] {
            assert_eq!(plugin_state_response_category(unknown), "plugin_error");
        }
        assert_eq!(
            plugin_state_response_category("error vendor path / private state"),
            "plugin_error"
        );
    }
}

#[cfg(all(test, feature = "au-child"))]
mod au_editor_lifecycle_tests {
    use super::*;

    #[test]
    fn child_main_mapping_publishes_close_after_worker_mapping_is_gone() {
        let parent = SandboxTransport::create(0).unwrap();
        let worker = SandboxTransport::open(parent.path()).unwrap();
        let editor = SandboxTransport::open_observer(parent.path()).unwrap();
        let events = AuEditorEvents {
            transport: &editor,
            visible: std::cell::Cell::new(false),
        };
        let context = std::ptr::from_ref(&events).cast_mut().cast();
        let emit = |kind, value| au_editor_event_callback(context, kind as u32, 42, value, 1);
        emit(SandboxEditorEventKind::SyntheticPerformEdit, 0.1);
        assert_eq!(parent.editor_event_sequence().load(Ordering::Acquire), 0);
        events.visible.set(true);
        drop(worker);
        emit(SandboxEditorEventKind::BeginEdit, 0.0);
        emit(SandboxEditorEventKind::PerformEdit, 0.3);
        emit(SandboxEditorEventKind::EndEdit, 0.0);
        emit(SandboxEditorEventKind::SyntheticPerformEdit, f64::NAN);
        emit(SandboxEditorEventKind::SyntheticPerformEdit, 0.5);
        assert_eq!(parent.editor_event_sequence().load(Ordering::Acquire), 2);
        for i in 1..=2 {
            assert_eq!(
                parent.read_editor_event(i).unwrap().kind,
                SandboxEditorEventKind::ExternalState
            );
        }
        assert_eq!(
            parent
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire),
            0
        );
        events.visible.set(false);
        editor.publish_au_editor_closed();
        emit(SandboxEditorEventKind::PerformEdit, 0.6);
        assert_eq!(parent.editor_event_sequence().load(Ordering::Acquire), 3);
        assert_eq!(
            parent.read_editor_event(3).unwrap().kind,
            SandboxEditorEventKind::WindowClosed
        );
        assert_eq!(
            parent
                .atomic_u64(EDITOR_ACTIVE_GESTURES)
                .load(Ordering::Acquire),
            0
        );
    }
}

#[cfg(test)]
mod plugin_state_restore_tests {
    use super::*;

    #[test]
    fn component_restore_survives_controller_rejection() {
        assert_eq!(
            parse_state_restore_response("ok controller_state_rejected").unwrap(),
            PluginStateRestoreOutcome::ControllerStateRejected
        );
    }

    #[test]
    fn component_restore_failure_remains_an_error() {
        assert!(parse_state_restore_response("error component state rejected").is_err());
    }
}

#[cfg(test)]
mod bounded_control_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn early_child_exit_is_reported_without_waiting_for_startup_deadline() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 7"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let started = Instant::now();
        let result = read_ready_with_timeout(child, stdin, stdout, Duration::from_secs(30), None);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("exited before ready"), "{error}");
        assert!(!error.contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn offline_stop_interrupts_child_ready_wait() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read value"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let cancelled = AtomicBool::new(false);
        let start = Instant::now();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(80));
                cancelled.store(true, Ordering::Release);
            });
            read_ready_with_timeout(
                child,
                stdin,
                stdout,
                Duration::from_secs(10),
                Some(&cancelled),
            )
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("startup cancelled")
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn slow_override_reply_survives_save_but_not_edit_timeout() {
        let Some(host) = discover_host_binary() else {
            return;
        };
        for edit in [false, true] {
            let chain = SandboxGainChain::spawn(&host, 0).unwrap();
            let state = chain.save_state().unwrap();
            let gain = f64::from_le_bytes(state[4..].try_into().unwrap());
            // Interpose only on params: the gain helper saves a real state but
            // has no native query. Keep its broker alive for the next save.
            let (tx, requests) = std::sync::mpsc::sync_channel(1);
            let (responses, rx) = std::sync::mpsc::sync_channel(1);
            let old_tx = chain.control_tx.lock().unwrap().replace(tx);
            let old_rx = chain.control_rx.lock().unwrap().replace(rx);
            let child = std::thread::spawn(move || {
                let (cmd, _) = requests.recv_timeout(Duration::from_secs(3)).unwrap();
                assert!(cmd.starts_with("params "));
                std::thread::sleep(Duration::from_millis(1200));
                let _ = responses.send(params_reply(&cmd[7..], |_| Ok(Some(gain))));
            });
            let deadline = edit.then(|| Instant::now() + Duration::from_secs(5));
            let result = chain.read_overrides(&[0], deadline);
            child.join().unwrap();
            *chain.control_tx.lock().unwrap() = old_tx;
            *chain.control_rx.lock().unwrap() = old_rx;
            if edit {
                assert_eq!(result[&0], Err(()));
                assert_eq!(chain.health(), PluginHealth::Crashed);
            } else {
                assert_eq!(result[&0], Ok(Some(gain)));
                assert_eq!(chain.save_state().unwrap(), state);
            }
        }
    }

    #[test]
    fn override_queries_wait_for_short_control_contention_but_not_past_budget() {
        let Some(host) = discover_host_binary() else {
            return;
        };
        let chain = SandboxGainChain::spawn(host, 0).unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let lock = &chain.control_request_lock;
            scope.spawn(move || {
                let _guard = lock.lock().unwrap();
                tx.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(2)).unwrap();
                std::thread::sleep(Duration::from_millis(60));
            });
            rx.recv().unwrap();
            let start = Instant::now();
            assert!(
                chain
                    .send_command_and_wait_timeout("params [1]\n", Duration::from_millis(10))
                    .is_err()
            );
            release.send(()).unwrap();
            assert!(start.elapsed() < Duration::from_millis(250));
            assert_eq!(chain.read_overrides(&[1], None)[&1], Ok(None));
        });
    }

    #[test]
    fn override_queries_are_bounded_and_only_explicit_refusal_clears() {
        let failure = params_reply("[1,2]", |i| if i == 1 { Ok(None) } else { Err(()) });
        assert!(
            override_queries(&[1, 2], |_| Some(failure.clone()))
                .values()
                .all(Result::is_err)
        );
        let ids = vec![u32::MAX; 512];
        let input = serde_json::to_string(&ids).unwrap();
        let reply = params_reply(&input, |_| Ok(Some(f64::from_bits(u64::MAX))));
        assert!(reply.len() + 1 < MAX_CONTROL_LINE_BYTES);
        assert!(
            params_reply(&serde_json::to_string(&vec![0; 513]).unwrap(), |_| Ok(
                Some(0.)
            ))
            .starts_with("error")
        );
        for (answer, expected) in [
            ("error unsupported_parameter_query", Ok(None)),
            ("error unsupported_command", Err(())),
            ("[3]", Err(())),
            ("bad", Err(())),
        ] {
            let mut calls = 0;
            let values = override_queries(&(0..900).collect::<Vec<_>>(), |cmd| {
                calls += 1;
                assert!(cmd.len() <= MAX_CONTROL_LINE_BYTES);
                Some(answer.into())
            });
            assert_eq!(calls, 1);
            assert_eq!(values.len(), 900);
            assert!(values.values().all(|v| v == &expected));
        }
        let mut calls = 0;
        let values = override_queries(&(0..1500).collect::<Vec<_>>(), |cmd| {
            calls += 1;
            (calls == 1).then(|| params_reply(&cmd[7..], |id| Ok((id != 0).then_some(id as f64))))
        });
        assert_eq!(calls, 2);
        assert_eq!(values[&1], Ok(Some(1.)));
        assert_eq!(values[&0], Ok(None));
        assert_eq!(values[&1499], Err(()));
    }
    #[test]
    fn oversized_line_stops_reading_at_bound_instead_of_allocating_the_stream() {
        let mut source = io::Cursor::new(vec![b'x'; MAX_CONTROL_LINE_BYTES * 4]);
        assert!(read_bounded_line(&mut source).is_err());
        assert_eq!(source.position(), (MAX_CONTROL_LINE_BYTES + 1) as u64);
    }
    #[test]
    fn ready_metadata_can_exceed_small_control_budget_but_remains_bounded() {
        let mut payload = vec![b'x'; MAX_CONTROL_LINE_BYTES * 2];
        payload.push(b'\n');
        assert!(
            read_limited_line(&mut io::Cursor::new(payload), MAX_READY_LINE_BYTES)
                .unwrap()
                .is_some()
        );
        let mut source = io::Cursor::new(vec![b'x'; MAX_READY_LINE_BYTES + 100]);
        assert!(read_limited_line(&mut source, MAX_READY_LINE_BYTES).is_err());
        assert_eq!(source.position(), (MAX_READY_LINE_BYTES + 1) as u64);
    }
}

#[cfg(all(test, windows))]
mod windows_child_containment_tests {
    use super::{contain_child, sandbox_command};
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn sandbox_child_has_no_console_and_preserves_piped_stdout() {
        // Observe the child's actual console association instead of checking flags.
        let probe = r#"Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class ConsoleProbe { [DllImport("kernel32.dll")] public static extern IntPtr GetConsoleWindow(); }'; [Console]::WriteLine([ConsoleProbe]::GetConsoleWindow().ToInt64())"#;
        let output = sandbox_command(std::path::Path::new("powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", probe])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("launch console probe");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");
    }

    fn process_alive(pid: u32) -> bool {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    }

    #[test]
    fn contained_children_die_with_a_killed_supervisor() {
        const CHILD_MARKER: &str = "FLOAT_SANDBOX_CONTAINMENT_SUPERVISOR";
        if std::env::var_os(CHILD_MARKER).is_some() {
            // Supervisor role: start a long-lived plug-in stand-in, contain it,
            // report its pid and wait to be killed.
            let mut child = Command::new("ping")
                .args(["-n", "60", "127.0.0.1"])
                .stdout(Stdio::null())
                .spawn()
                .expect("spawn stand-in");
            contain_child(&child);
            println!("grandchild {}", child.id());
            std::thread::sleep(Duration::from_secs(60));
            let _ = child.kill();
            let _ = child.wait();
            return;
        }

        let mut supervisor = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "windows_child_containment_tests::contained_children_die_with_a_killed_supervisor",
                "--nocapture",
            ])
            .env(CHILD_MARKER, "1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn supervisor");
        let mut reader = BufReader::new(supervisor.stdout.take().unwrap());
        let grandchild = loop {
            let mut line = String::new();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "supervisor exited"
            );
            if let Some(pid) = line.trim().strip_prefix("grandchild ") {
                break pid.parse::<u32>().unwrap();
            }
        };
        assert!(process_alive(grandchild));
        supervisor.kill().unwrap();
        supervisor.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while process_alive(grandchild) {
            assert!(
                Instant::now() < deadline,
                "contained child {grandchild} outlived its supervisor"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
mod au_stdout_isolation_tests {
    use super::separate_plugin_stdout;
    use std::io::Write;
    use std::process::Command;

    #[test]
    fn au_plugin_stdout_is_redirected_without_moving_protocol_stdout() {
        const CHILD_MARKER: &str = "FLOAT_AU_STDOUT_ISOLATION_CHILD";
        const NOISE: &str = "AU_PLUGIN_STDOUT_NOISE_MARKER";
        const PROTOCOL: &str = "AU_PROTOCOL_STDOUT_MARKER";

        if std::env::var_os(CHILD_MARKER).is_some() {
            let mut protocol = separate_plugin_stdout().expect("split AU stdout");
            println!("{NOISE}");
            // Vendor DLLs write through the C runtime, not Rust's stdout.
            let crt_noise = std::ffi::CString::new(NOISE).expect("marker has no NUL");
            // SAFETY: `puts` reads one NUL-terminated string; `fflush(NULL)`
            // flushes every C stream and takes no other pointer.
            unsafe {
                libc::puts(crt_noise.as_ptr());
                libc::fflush(std::ptr::null_mut());
            }
            writeln!(protocol, "{PROTOCOL}").expect("write protocol marker");
            protocol.flush().expect("flush protocol marker");
            return;
        }

        let output = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "au_stdout_isolation_tests::au_plugin_stdout_is_redirected_without_moving_protocol_stdout",
                "--nocapture",
            ])
            .env(CHILD_MARKER, "1")
            .output()
            .expect("run isolated stdout child");
        assert!(output.status.success(), "child failed: {:?}", output);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stdout.contains(PROTOCOL),
            "protocol missing from stdout: {stdout}"
        );
        assert!(
            stderr.contains(NOISE),
            "plugin noise missing from stderr: {stderr}"
        );
        assert!(
            !stdout.contains(NOISE),
            "plugin noise leaked into stdout: {stdout}"
        );
    }
}

#[cfg(test)]
mod input_event_recovery_tests {
    use super::*;

    fn note(on: bool, channel: u8, key: u8, offset: u32) -> SandboxNoteEvent {
        SandboxNoteEvent {
            channel,
            sample_offset: offset,
            key,
            velocity: if on { 100 } else { 0 },
            note_on: on,
        }
    }

    fn cc(channel: u8, controller: u8, value: u8, offset: u32) -> SandboxMidiEvent {
        SandboxMidiEvent {
            sample_offset: offset,
            data: [0xb0 | channel, controller, value],
        }
    }

    fn publish(chain: &SandboxGainChain) {
        assert!(chain.begin_block(chain.block_frames()));
        let _ = chain.process_block_rt(chain.block_frames());
    }

    fn latest(chain: &SandboxGainChain) -> u64 {
        chain.transport.input_sequence().load(Ordering::Acquire)
    }

    fn held_count(collector: &InputEventCollector) -> u32 {
        collector.held.iter().map(|keys| keys.count_ones()).sum()
    }

    #[test]
    fn vst3_epoch_retirement_replays_releases_before_live_notes() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        let mut cursor = Vst3EventCursor::default();
        let mut voices = 0_u128;
        let mut sustained = 0_u128;
        let mut pedal = false;
        let mut apply = |events: &[SandboxMidiEvent]| {
            for event in events {
                match midi_voice_effect(event.data) {
                    MidiVoiceEffect::NoteOn { key, .. } => voices |= 1_u128 << key,
                    MidiVoiceEffect::NoteOff { key, .. } => {
                        if pedal {
                            sustained |= voices & (1_u128 << key);
                        }
                        voices &= !(1_u128 << key);
                    }
                    MidiVoiceEffect::SustainOn { .. } => pedal = true,
                    MidiVoiceEffect::SustainOff { .. } => {
                        pedal = false;
                        sustained = 0;
                    }
                    _ => {}
                }
            }
        };
        assert!(chain.push_note_event(note(true, 0, 60, 0)));
        assert!(chain.push_note_event(note(true, 0, 67, 0)));
        assert!(chain.push_midi_event(cc(0, 64, 127, 0)));
        publish(&chain);
        chain
            .transport
            .input_owner_store(1, protocol_v2::SlotOwner::Ready);
        cursor.collect(&mut collector, &chain.transport, 1);
        apply(collector.midi_events());

        // The modeled VST3 deliberately retains voices across deactivate/reactivate.
        assert!(chain.push_midi_event(cc(0, 64, 0, 0)));
        assert!(chain.push_note_event(note(false, 0, 60, 0)));
        publish(&chain);
        cursor.epoch_reset_requested(0);
        assert!(chain.push_note_event(note(true, 0, 72, 0)));
        publish(&chain);
        chain.transport.retire_ready_inputs();
        cursor.audio_retired(3);
        publish(&chain);
        chain
            .transport
            .input_owner_store(4, protocol_v2::SlotOwner::Ready);
        let stats = cursor.collect(&mut collector, &chain.transport, 4);
        assert_eq!(stats.lost_blocks, 0);
        assert_eq!(
            collector.midi_events(),
            &[
                note_event(0xb0, 64, 0, 0),
                note_event(0x80, 60, 0, 0),
                note_event(0x90, 72, 100, 0),
            ]
        );
        apply(collector.midi_events());
        assert_eq!(voices | sustained, (1_u128 << 67) | (1_u128 << 72));
    }

    #[test]
    fn vst3_epoch_recovery_releases_held_notes_if_retired_ring_is_overwritten() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        let mut cursor = Vst3EventCursor::default();
        assert!(chain.push_note_event(note(true, 0, 60, 0)));
        publish(&chain);
        chain
            .transport
            .input_owner_store(1, protocol_v2::SlotOwner::Ready);
        cursor.collect(&mut collector, &chain.transport, 1);
        cursor.epoch_reset_requested(0);
        for _ in 0..9 {
            publish(&chain);
        }
        let retired = latest(&chain);
        chain.transport.retire_ready_inputs();
        cursor.audio_retired(retired);
        publish(&chain);
        let latest = latest(&chain);
        chain.transport.input_owner_store(
            latest as usize % SANDBOX_RING_BLOCKS,
            protocol_v2::SlotOwner::Ready,
        );
        let stats = cursor.collect(&mut collector, &chain.transport, latest);
        assert!(stats.lost_blocks > 0);
        assert!(
            collector
                .midi_events()
                .contains(&note_event(0x80, 60, 0, 0))
        );
    }

    #[test]
    fn vst3_ordinary_retirement_does_not_replay_previous_events() {
        let mut cursor = Vst3EventCursor::default();
        cursor.audio_retired(9);
        assert_eq!(cursor.delivered, 9);
        assert!(!cursor.recover_retired);
        cursor.epoch_reset_requested(0);
        assert!(cursor.invalidate_after_control_change(1, 11));
        assert_eq!(cursor.delivered, 11);
        assert!(!cursor.recover_retired);
    }

    #[test]
    fn vst3_state_change_during_epoch_releases_old_voices_before_new_notes() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        let mut cursor = Vst3EventCursor::default();
        assert!(chain.push_note_event(note(true, 0, 60, 0)));
        assert!(chain.push_note_event(note(true, 0, 67, 0)));
        assert!(chain.push_midi_event(cc(0, 64, 127, 0)));
        publish(&chain);
        chain
            .transport
            .input_owner_store(1, protocol_v2::SlotOwner::Ready);
        cursor.collect(&mut collector, &chain.transport, 1);
        cursor.epoch_reset_requested(0);
        assert!(chain.push_note_event(note(false, 0, 60, 0)));
        assert!(chain.push_note_event(note(true, 0, 72, 0)));
        publish(&chain);
        chain.transport.retire_ready_inputs();
        if cursor.invalidate_after_control_change(1, 2) {
            collector.owe_all_releases();
        }
        assert!(chain.push_note_event(note(true, 0, 74, 0)));
        publish(&chain);
        chain
            .transport
            .input_owner_store(3, protocol_v2::SlotOwner::Ready);
        cursor.collect(&mut collector, &chain.transport, 3);
        assert_eq!(
            collector.midi_events(),
            &[
                note_event(0xb0, 64, 0, 0),
                note_event(0x80, 60, 0, 0),
                note_event(0x80, 67, 0, 0),
                note_event(0x90, 74, 100, 0),
            ]
        );
    }

    #[test]
    fn epoch_releases_only_fill_gaps_before_the_parent_chase() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        for channel in 0..2 {
            assert!(chain.push_note_event(note(true, channel, 60, 0)));
            assert!(chain.push_midi_event(cc(channel, 64, 127, 0)));
        }
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        collector.instrument_reset = true;
        assert!(chain.push_midi_event(cc(0, 64, 0, 0)));
        assert!(chain.push_note_event(note(false, 0, 60, 0)));
        assert!(chain.push_note_event(note(true, 1, 60, 0)));
        assert!(chain.push_note_event(note(false, 1, 60, 8)));
        publish(&chain);
        collector.collect(&chain.transport, 1, 2);
        assert_eq!(
            collector.midi_events(),
            &[
                note_event(0xb1, 64, 0, 0),
                note_event(0x81, 60, 0, 0),
                note_event(0xb0, 64, 0, 0),
                note_event(0x80, 60, 0, 0),
                note_event(0x91, 60, 100, 0),
                note_event(0x81, 60, 0, 8),
            ]
        );
    }

    #[test]
    fn epoch_keeps_all_128_releases_and_attacks_at_capacity() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        for key in 0..128 {
            assert!(chain.push_note_event(note(true, 0, key, 0)));
        }
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        collector.instrument_reset = true;
        for on in [false, true] {
            for key in 0..128 {
                assert!(chain.push_note_event(note(on, 0, key, 0)));
            }
        }
        publish(&chain);
        assert_eq!(collector.collect(&chain.transport, 1, 2).dropped_events, 0);
        let events = collector.midi_events();
        assert_eq!(events.len(), 256);
        for key in 0..128 {
            assert_eq!(events[key], note_event(0x80, key as u8, 0, 0));
            assert_eq!(events[key + 128], note_event(0x90, key as u8, 100, 0));
        }
    }

    #[test]
    fn skipped_note_off_is_replayed_in_order_before_the_latest_block() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        assert!(chain.push_note_event(note(true, 0, 60, 3)));
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        assert_eq!(collector.midi_events(), &[note_event(0x90, 60, 100, 3)]);
        assert_eq!(held_count(&collector), 1);

        // The child misses blocks 2 and 3 and next sees block 4.
        assert!(chain.push_note_event(note(false, 0, 60, 5)));
        publish(&chain);
        assert!(chain.push_midi_event(cc(0, 1, 42, 9)));
        publish(&chain);
        assert!(chain.push_note_event(note(true, 0, 62, 11)));
        publish(&chain);
        assert_eq!(latest(&chain), 4);

        let stats = collector.collect(&chain.transport, 1, 4);
        assert_eq!(
            collector.midi_events(),
            &[
                note_event(0x80, 60, 0, 0),
                note_event(0xb0, 1, 42, 0),
                note_event(0x90, 62, 100, 11),
            ]
        );
        assert_eq!(
            stats,
            InputCollectStats {
                recovered_blocks: 2,
                lost_blocks: 0,
                dropped_events: 0
            }
        );
        assert_eq!(collector.held[0], 1 << 62);
    }

    fn note_event(status: u8, data1: u8, data2: u8, offset: u32) -> SandboxMidiEvent {
        SandboxMidiEvent {
            sample_offset: offset,
            data: [status, data1, data2],
        }
    }

    #[test]
    fn catch_up_window_recovers_six_blocks_and_releases_on_the_seventh() {
        for (skipped_blocks, recoverable) in [(6_u64, true), (7, false)] {
            let chain = SandboxGainChain::local_fallback(0);
            let mut collector = InputEventCollector::new();
            assert!(chain.push_note_event(note(true, 0, 60, 0)));
            assert!(chain.push_note_event(note(true, 0, 64, 0)));
            publish(&chain);
            collector.collect(&chain.transport, 0, 1);
            assert_eq!(held_count(&collector), 2);

            // Block 2 releases key 60 only; key 64 stays held in the source.
            assert!(chain.push_note_event(note(false, 0, 60, 0)));
            publish(&chain);
            for _ in 1..skipped_blocks {
                publish(&chain);
            }
            publish(&chain);
            let latest = latest(&chain);
            assert_eq!(latest, 2 + skipped_blocks);

            let stats = collector.collect(&chain.transport, 1, latest);
            if recoverable {
                assert_eq!(stats.lost_blocks, 0);
                assert_eq!(stats.recovered_blocks, skipped_blocks);
                assert_eq!(collector.midi_events(), &[note_event(0x80, 60, 0, 0)]);
                assert_eq!(
                    collector.held[0],
                    1 << 64,
                    "key 64 is still legitimately held"
                );
            } else {
                assert_eq!(stats.lost_blocks, 1);
                assert_eq!(stats.recovered_blocks, skipped_blocks - 1);
                // The lost block may have released anything: every delivered
                // note is released explicitly, lowest key first.
                assert_eq!(
                    collector.midi_events(),
                    &[note_event(0x80, 60, 0, 0), note_event(0x80, 64, 0, 0)]
                );
                assert_eq!(held_count(&collector), 0);
            }
        }
    }

    #[test]
    fn a_reused_slot_is_never_read_as_its_previous_generation() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        // Blocks 2..=10; block 9 reuses block 1's slot and carries key 61.
        for sequence in 2..=10_u64 {
            if sequence == 9 {
                assert!(chain.push_note_event(note(true, 0, 61, 0)));
            }
            publish(&chain);
        }
        let mut notes = [note_event(0, 0, 0, 0); MAX_BLOCK_PARAM_EVENTS];
        let mut params = [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS];
        assert_eq!(
            chain
                .transport
                .read_input_events(1, &mut notes, &mut params),
            None
        );
        assert_eq!(
            chain
                .transport
                .read_input_events(2, &mut notes, &mut params),
            None
        );
        assert_eq!(
            chain
                .transport
                .read_input_events(3, &mut notes, &mut params),
            None
        );
        assert_eq!(
            chain
                .transport
                .read_input_events(9, &mut notes, &mut params),
            Some((1, 0, false))
        );

        let stats = collector.collect(&chain.transport, 1, 10);
        assert_eq!(stats.lost_blocks, 2);
        let note_ons = collector
            .midi_events()
            .iter()
            .filter(|event| event.data == [0x90, 61, 100])
            .count();
        assert_eq!(note_ons, 1, "block 9's note must be delivered exactly once");
    }

    #[test]
    fn skipped_parameter_changes_collapse_to_the_last_value() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        let param = |parameter_id, value, sample_offset| SandboxParameterEvent {
            sample_offset,
            parameter_id,
            value,
        };
        assert!(chain.push_parameter_event(param(5, 0.1, 1)));
        assert!(chain.push_parameter_event(param(5, 0.2, 2)));
        assert!(chain.push_parameter_event(param(6, 0.3, 3)));
        publish(&chain);
        assert!(chain.push_parameter_event(param(5, 0.4, 4)));
        publish(&chain);
        assert!(chain.push_parameter_event(param(5, 0.9, 7)));
        publish(&chain);

        collector.collect(&chain.transport, 1, 4);
        let event = |parameter_id, sample_offset, value| InputParamEvent {
            parameter_id,
            sample_offset,
            value,
        };
        assert_eq!(
            collector.parameter_events(),
            &[event(5, 0, 0.4), event(6, 0, 0.3), event(5, 7, 0.9)]
        );
    }

    #[test]
    fn a_full_block_keeps_skipped_releases_and_drops_note_ons_instead() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        for key in 0..10 {
            assert!(chain.push_note_event(note(true, 0, key, 0)));
        }
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        for key in 0..10 {
            assert!(chain.push_note_event(note(false, 0, key, 0)));
        }
        publish(&chain);
        for index in 0..MAX_BLOCK_PARAM_EVENTS {
            let channel = 1 + (index / 128) as u8;
            assert!(chain.push_note_event(note(true, channel, (index % 128) as u8, 1)));
        }
        publish(&chain);

        let stats = collector.collect(&chain.transport, 1, 3);
        let events = collector.midi_events();
        assert_eq!(events.len(), MAX_BLOCK_PARAM_EVENTS);
        for (key, event) in events[..10].iter().enumerate() {
            assert_eq!(*event, note_event(0x80, key as u8, 0, 0));
        }
        assert_eq!(stats.dropped_events, 10);
        assert_eq!(collector.held[0], 0);
        assert_eq!(held_count(&collector), (MAX_BLOCK_PARAM_EVENTS - 10) as u32);
    }

    #[test]
    fn releases_that_do_not_fit_are_owed_to_the_next_block() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        // 384 voices across three channels.
        for channel in 0..2 {
            for key in 0..128 {
                assert!(chain.push_note_event(note(true, channel, key, 0)));
            }
        }
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        for key in 0..128 {
            assert!(chain.push_note_event(note(true, 2, key, 0)));
        }
        publish(&chain);
        collector.collect(&chain.transport, 1, 2);
        assert_eq!(held_count(&collector), 384);

        // All Notes Off on every channel: a VST3 plug-in may ignore the CC,
        // so each voice needs an explicit note-off.
        for channel in 0..3 {
            assert!(chain.push_midi_event(cc(channel, 123, 0, 4)));
        }
        publish(&chain);
        let stats = collector.collect(&chain.transport, 2, 3);
        assert_eq!(collector.midi_events().len(), MAX_BLOCK_PARAM_EVENTS);
        let released_now = collector
            .midi_events()
            .iter()
            .filter(|event| event.data[0] & 0xf0 == 0x80)
            .count();
        // CC 123 on channels 0 and 1 fit, each followed by its channel's
        // note-offs; the block is full before channel 2's CC, which is dropped
        // while its 128 note-offs stay owed.
        assert_eq!(released_now, MAX_BLOCK_PARAM_EVENTS - 2);
        assert_eq!(stats.dropped_events, 1);
        let owed = 384 - released_now;
        assert_eq!(held_count(&collector), owed as u32);

        // Owed releases go out first, so re-striking an owed key is ordered
        // after its release instead of being cut by it a block later.
        assert!(chain.push_note_event(note(true, 2, 127, 2)));
        assert!(chain.push_note_event(note(true, 0, 0, 2)));
        publish(&chain);
        let stats = collector.collect(&chain.transport, 3, 4);
        let events = collector.midi_events();
        assert_eq!(events.len(), owed + 2);
        assert!(
            events[..owed]
                .iter()
                .all(|event| event.data[0] & 0xf0 == 0x80)
        );
        assert!(events[..owed].contains(&note_event(0x82, 127, 0, 0)));
        assert_eq!(events[owed], note_event(0x92, 127, 100, 2));
        assert_eq!(events[owed + 1], note_event(0x90, 0, 100, 2));
        assert_eq!(stats.dropped_events, 0);
        assert_eq!(collector.held, {
            let mut held = [0; 16];
            held[0] = 1;
            held[2] = 1 << 127;
            held
        });
    }

    #[test]
    fn unrecoverable_skip_releases_a_held_sustain_pedal() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        assert!(chain.push_midi_event(cc(3, 64, 127, 0)));
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        for _ in 0..12 {
            publish(&chain);
        }
        let stats = collector.collect(&chain.transport, 1, 13);
        assert!(stats.lost_blocks > 0);
        assert_eq!(collector.midi_events(), &[note_event(0xb3, 64, 0, 0)]);
    }

    #[test]
    fn vst3_seek_chases_only_after_overflow_release_is_consumed() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.cross_process = true;
        chain.reset_requires_control_thread = true;
        chain.is_instrument = true;
        chain.bus_inputs.clear();
        let transport = &chain.transport;
        assert!(!transport.observe_timeline_epoch(0));
        assert!(chain.defer_instrument_midi(1, false));
        transport.record_dropped_input_submission();
        transport.complete_epoch_reset(1);
        assert!(chain.defer_instrument_midi(1, true));
        publish(&chain);
        assert!(chain.defer_instrument_midi(1, true));
        InputEventCollector::new().collect(transport, 0, 1);
        assert!(!chain.defer_instrument_midi(1, true));
    }

    #[test]
    fn rejected_slot_submission_is_counted_and_releases_held_notes_on_next_packet() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        assert!(chain.push_note_event(note(true, 0, 60, 100)));
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        assert_eq!(collector.midi_events(), &[note_event(0x90, 60, 100, 100)]);

        chain.transport.record_dropped_input_submission();
        publish(&chain);
        collector.collect(&chain.transport, 1, 2);
        assert_eq!(
            chain
                .transport
                .input_event_stat(INPUT_STAT_LOST_BLOCKS)
                .load(Ordering::Acquire),
            1
        );
        assert_eq!(collector.midi_events(), &[note_event(0x80, 60, 0, 0)]);
    }

    #[test]
    fn input_slots_never_yield_a_mixed_generation_during_concurrent_reuse() {
        let chain = SandboxGainChain::local_fallback(0);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for sequence in 1..=20_000_u64 {
                    // Every event of block `s` encodes `s`.
                    for index in 0..3 {
                        while !chain.push_midi_event(SandboxMidiEvent {
                            sample_offset: 0,
                            data: [0x90, (sequence % 128) as u8, index + 1],
                        }) {
                            std::thread::yield_now();
                        }
                        while !chain.push_parameter_event(SandboxParameterEvent {
                            sample_offset: 0,
                            parameter_id: 7,
                            value: (sequence % 2) as f64,
                        }) {
                            std::thread::yield_now();
                        }
                    }
                    while latest(&chain) < sequence {
                        let _ = chain.process_block_rt(16);
                        std::thread::yield_now();
                    }
                }
                done.store(true, Ordering::Release);
            });
            let mut notes = [note_event(0, 0, 0, 0); MAX_BLOCK_PARAM_EVENTS];
            let mut params = [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS];
            let mut validated = 0_u64;
            while !done.load(Ordering::Acquire) {
                let latest = latest(&chain);
                for sequence in latest.saturating_sub(9)..=latest {
                    let Some((note_count, param_count, _release_all)) =
                        chain.transport.read_input_events_allow_retired(
                            sequence,
                            &mut notes,
                            &mut params,
                            true,
                            false,
                        )
                    else {
                        continue;
                    };
                    assert_eq!((note_count, param_count), (3, 3), "sequence {sequence}");
                    for (index, event) in notes[..3].iter().enumerate() {
                        assert_eq!(event.sample_offset, 0);
                        assert_eq!(event.data, [0x90, (sequence % 128) as u8, index as u8 + 1]);
                    }
                    assert!(
                        params[..3]
                            .iter()
                            .all(|param| param.value == (sequence % 2) as f64)
                    );
                    validated += 1;
                }
            }
            assert!(validated > 0);
        });
    }
}

#[cfg(test)]
mod transport_toggle_tests {
    use super::*;

    #[test]
    fn native_space_presses_cross_the_shared_mapping_exactly_once() {
        let host = SandboxTransport::create(0).unwrap();
        let child = SandboxTransport::open_observer(host.path()).unwrap();
        assert_eq!(host.take_editor_transport_toggles(8), 0);
        child
            .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
            .fetch_add(2, Ordering::AcqRel);
        child
            .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
            .fetch_add(1, Ordering::AcqRel);
        assert_eq!(host.take_editor_transport_toggles(8), 3);
        assert_eq!(
            host.take_editor_transport_toggles(8),
            0,
            "a read press is never delivered twice"
        );
        // The counter is outside the gesture ring: it must not look like a capture event.
        assert_eq!(host.editor_event_sequence().load(Ordering::Acquire), 0);
    }

    /// Host policy: at most 8 toggles per tick, the remainder stays in the authoritative counter.
    #[test]
    fn backlog_beyond_the_tick_bound_is_retained_not_dropped() {
        let host = SandboxTransport::create(0).unwrap();
        let child = SandboxTransport::open_observer(host.path()).unwrap();
        let produce = |n: u64| {
            child
                .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
                .fetch_add(n, Ordering::AcqRel);
        };
        produce(17);
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        assert_eq!(host.take_editor_transport_toggles(8), 1);
        assert_eq!(host.take_editor_transport_toggles(8), 0);
        produce(17);
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        produce(3); // interleaved producer while 9 are pending: 12 remain
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        assert_eq!(host.take_editor_transport_toggles(8), 4);
        assert_eq!(host.take_editor_transport_toggles(8), 0);
        assert_eq!(
            host.take_editor_transport_toggles(8),
            0,
            "idempotent when empty"
        );
        // u32 boundary with a large (but bounded) max: nothing is truncated, 5 stay queued.
        produce(u64::from(u32::MAX) + 5);
        assert_eq!(host.take_editor_transport_toggles(u32::MAX), u32::MAX);
        assert_eq!(host.take_editor_transport_toggles(u32::MAX), 5);
        assert_eq!(host.take_editor_transport_toggles(u32::MAX), 0);
    }
}

#[cfg(test)]
mod processor_failure_regression_tests {
    use super::*;

    fn test_span() -> protocol_v2::SubspanRecord {
        protocol_v2::SubspanRecord {
            frame_offset: 4,
            frames: 4,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: 0,
            context_validity: 0,
        }
    }

    fn publish_input(transport: &SandboxTransport, sequence: u64) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        assert!(transport.reserve_input_slot(sequence));
        transport
            .input_frame_count(block)
            .store(8, Ordering::Release);
        transport
            .input_generation(block)
            .store(sequence, Ordering::SeqCst);
        transport
            .input_stream_epoch(block)
            .store(1, Ordering::Release);
        transport
            .input_render_start(block)
            .store(0, Ordering::Release);
        transport
            .atomic_u64(INPUT_DELIVERY_RENDER_BASE + block * 8)
            .store(
                u64::from(8_u32) * u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS),
                Ordering::Release,
            );
        transport.write_v2_input(sequence, 8, None);
        assert!(transport.input_owner_cas(
            block,
            protocol_v2::SlotOwner::Writing,
            protocol_v2::SlotOwner::Ready
        ));
        transport
            .input_sequence()
            .store(sequence, Ordering::Release);
    }

    fn reserved_wrapped_transaction() -> (SandboxTransport, u64, u64) {
        let transport = SandboxTransport::create(0).unwrap();
        let old = 1;
        publish_input(&transport, old);
        assert!(transport.begin_output_block(old));
        transport
            .output_sample(old as usize % SANDBOX_RING_BLOCKS, 0)
            .store(0x3f80_0000, Ordering::Relaxed);
        transport.publish_output_block(old);
        assert!(transport.has_output_block(old));

        let current = SANDBOX_RING_BLOCKS as u64 + old;
        publish_input(&transport, current);
        assert!(transport.begin_output_block(current));
        assert!(!transport.has_output_block(old));
        assert!(!transport.has_output_block(current));
        (transport, old, current)
    }

    #[derive(Default)]
    struct FakeVst3 {
        calls: Vec<(String, i32, u32, f64)>,
        fail_at: Option<usize>,
        midi_result: bool,
    }

    impl Vst3EventQueue for FakeVst3 {
        type Error = &'static str;

        fn add_parameter_change(
            &mut self,
            id: u32,
            offset: i32,
            value: f64,
        ) -> Result<(), Self::Error> {
            self.calls.push(("parameter".into(), offset, id, value));
            if self.fail_at == Some(self.calls.len()) {
                Err("parameter failed")
            } else {
                Ok(())
            }
        }

        fn add_midi_event(
            &mut self,
            offset: i32,
            status: u8,
            data1: u8,
            data2: u8,
        ) -> Result<bool, Self::Error> {
            self.calls.push((
                "midi".into(),
                offset,
                u32::from(status) << 16 | u32::from(data1) << 8 | u32::from(data2),
                0.0,
            ));
            if self.fail_at == Some(self.calls.len()) {
                Err("midi failed")
            } else {
                Ok(self.midi_result)
            }
        }
    }

    #[test]
    fn enqueue_failure_aborts_wrapped_generation_and_drops_stale_output() {
        let span = test_span();
        let parameters = [InputParamEvent {
            parameter_id: 7,
            sample_offset: 6,
            value: 0.5,
        }];
        let midi = [SandboxMidiEvent {
            sample_offset: 7,
            data: [0x90, 60, 100],
        }];
        for stage in 1..=3 {
            let (transport, old, sequence) = reserved_wrapped_transaction();
            let mut fake = FakeVst3 {
                fail_at: Some(stage),
                midi_result: true,
                ..Default::default()
            };
            let result = enqueue_vst3_block_events(
                &mut fake,
                &mut [Some((3, 0.25))],
                &parameters,
                &midi,
                span,
                &transport,
                sequence,
            );
            assert!(result.is_err(), "stage {stage}");
            assert_eq!(
                fake.calls.len(),
                stage,
                "later native operations must not run"
            );
            assert!(!transport.has_output_block(old));
            assert!(!transport.has_output_block(sequence));
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            assert_eq!(
                transport.output_owner_load(block),
                protocol_v2::SlotOwner::Empty as u32
            );
            assert_eq!(
                transport.input_owner_load(block),
                protocol_v2::SlotOwner::Empty as u32
            );
        }
    }

    #[test]
    fn enqueue_midi_err_and_unsupported_abort_wrapped_transaction() {
        let span = test_span();
        let midi = [SandboxMidiEvent {
            sample_offset: 7,
            data: [0x90, 60, 100],
        }];
        for returns_error in [true, false] {
            let (transport, old, sequence) = reserved_wrapped_transaction();
            let mut fake = FakeVst3 {
                fail_at: returns_error.then_some(1),
                midi_result: false,
                ..Default::default()
            };
            let result = enqueue_vst3_block_events(
                &mut fake,
                &mut [],
                &[],
                &midi,
                span,
                &transport,
                sequence,
            );
            assert!(result.is_err());
            assert_eq!(fake.calls.len(), 1);
            assert!(!transport.has_output_block(old));
            assert!(!transport.has_output_block(sequence));
            assert_eq!(
                transport.input_owner_load(sequence as usize % SANDBOX_RING_BLOCKS),
                protocol_v2::SlotOwner::Empty as u32
            );
        }
    }

    #[test]
    fn enqueue_success_preserves_exact_order_offsets_and_publishes_current_generation() {
        let (transport, old, sequence) = reserved_wrapped_transaction();
        let span = test_span();
        let parameters = [InputParamEvent {
            parameter_id: 7,
            sample_offset: 6,
            value: 0.5,
        }];
        let midi = [SandboxMidiEvent {
            sample_offset: 7,
            data: [0x90, 60, 100],
        }];
        let mut fake = FakeVst3 {
            midi_result: true,
            ..Default::default()
        };
        enqueue_vst3_block_events(
            &mut fake,
            &mut [Some((3, 0.25))],
            &parameters,
            &midi,
            span,
            &transport,
            sequence,
        )
        .unwrap();
        assert_eq!(
            fake.calls,
            vec![
                ("parameter".into(), 0, 3, 0.25),
                ("parameter".into(), 2, 7, 0.5),
                ("midi".into(), 3, 0x903c64, 0.0),
            ]
        );
        transport.publish_output_block(sequence);
        assert!(!transport.has_output_block(old));
        assert!(transport.has_output_block(sequence));
    }

    #[test]
    fn native_worker_failure_is_published_for_the_chain_health_observer() {
        let chain = SandboxGainChain::local_fallback(0);
        let observer = SandboxTransport::open_observer(chain.transport.path()).unwrap();
        let result: Result<(), SandboxError> = Err(SandboxError::SharedMemory("fixture".into()));
        finish_processor_worker(&result, observer.health());
        assert_eq!(chain.poll_health(), PluginHealth::Crashed);
    }
}

/// Test-support child entry (feature `native-test-support`, used by the `assembled_space_child`
/// example on its main thread): opens the shared mapping, captures injected Space events in a real
/// native editor window and publishes them with the production publisher.
#[cfg(all(
    feature = "native-test-support",
    target_os = "macos",
    any(feature = "vst3-child", feature = "au-child")
))]
#[doc(hidden)]
pub fn native_space_child_main(path: &str) {
    let observer = SandboxTransport::open_observer(path).expect("child opens shared mapping");
    let content = native_editor::NativeEditor::create_content(200, 120).unwrap();
    let editor = native_editor::NativeEditor::open_hidden_with_resize_callback(
        content,
        200,
        120,
        "assembled-space",
        std::ptr::null_mut(),
        None,
    )
    .unwrap();
    editor.show().unwrap();
    native_editor::NativeEditor::pump_events();
    let command = 1u64 << 20;
    for _ in 0..17 {
        assert!(editor.inject_space_for_test(false, false, 0));
        assert!(editor.inject_space_for_test(true, false, 0));
    }
    // Ignored: modifier Space, and an auto-repeat that does not belong to a captured press.
    assert!(editor.inject_space_for_test(false, false, command));
    assert!(editor.inject_space_for_test(false, true, 0));
    for _ in 0..4 {
        publish_native_transport_toggles(&observer);
    }
}

/// Minimal assembled path: a REAL child process (the example, main thread) opens the shared mapping
/// and a real native editor window; the host drains with the bounded production call.
/// Injected NSEvents through -sendEvent:, not hardware keys; no plug-in or Tauri involved.
#[cfg(all(
    test,
    feature = "native-test-support",
    target_os = "macos",
    any(feature = "vst3-child", feature = "au-child")
))]
mod assembled_native_space_tests {
    use super::*;

    #[test]
    fn child_to_shared_map_to_host_bounded_drain_is_exact() {
        let host = SandboxTransport::create(0).unwrap();
        let exe = std::env::current_exe().unwrap();
        let child = exe
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples/assembled_space_child");
        let status = std::process::Command::new(&child)
            .arg(host.path())
            .status()
            .unwrap_or_else(|e| panic!("spawn {child:?}: {e}"));
        assert!(status.success(), "child process failed: {status:?}");
        let drained: Vec<u32> = (0..5)
            .map(|_| host.take_editor_transport_toggles(8))
            .collect();
        assert_eq!(drained, vec![8, 8, 1, 0, 0]);
        // No gesture-ring event was produced by the captured Space presses.
        assert_eq!(host.editor_event_sequence().load(Ordering::Acquire), 0);
    }
}

#[cfg(test)]
mod descriptor_plane_regressions {
    use super::*;
    #[test]
    fn input_slot_zero_never_overwrites_output_bus_descriptors() {
        let transport = SandboxTransport::create(0).unwrap();
        let inputs = default_bus_descriptors(SandboxBusDirection::Input, true);
        let outputs = default_bus_descriptors(SandboxBusDirection::Output, true);
        transport.initialize_bus_descriptors(&inputs, &outputs);
        let offset = bus_descriptor_offset(SandboxBusDirection::Output, 0);
        assert_eq!(transport.atomic_u32(offset + 8).load(Ordering::Acquire), 2);
        let samples = [0.0_f32; 128];
        transport.write_bus_input(8, 0, 2, 128, Some(&samples), Some(&samples));
        assert_eq!(
            transport.atomic_u32(offset + 8).load(Ordering::Acquire),
            2,
            "input audio ring must not alias the immutable output descriptor plane"
        );
    }
}

#[cfg(test)]
mod actual_mapping_manifest_regressions {
    use super::*;

    #[test]
    fn every_actual_region_and_mapping_length_is_part_of_the_handshake() {
        let expected = protocol_v2::IpcHandshake::current(128);
        expected.layout_manifest.validate().unwrap();
        assert_eq!(expected.layout_manifest.mapping_bytes, MAPPED_LEN as u64);
        assert_eq!(expected.subspan_capacity as usize * 64, V2_SUBSPAN_BYTES);
        for index in 0..expected.layout_manifest.regions.len() {
            let mut peer = expected.clone();
            peer.layout_manifest.regions[index].offset ^= 8;
            assert!(
                peer.validate(&expected).is_err(),
                "region {index} offset accepted"
            );
            let mut peer = expected.clone();
            peer.layout_manifest.regions[index].bytes = u64::MAX;
            assert!(
                peer.validate(&expected).is_err(),
                "region {index} overflow accepted"
            );
        }
        let mut peer = expected.clone();
        peer.layout_manifest.mapping_bytes += 128;
        assert!(peer.validate(&expected).is_err());
        let mut peer = expected.clone();
        peer.layout_manifest.regions[1].offset = 0;
        assert!(peer.validate(&expected).is_err());
    }
    #[test]
    fn helper_refuses_absent_or_malformed_actual_layout_before_mapping() {
        let expected = protocol_v2::IpcHandshake::current(128);
        let mut missing = serde_json::to_value(&expected).unwrap();
        missing.as_object_mut().unwrap().remove("layout_manifest");
        let peer = serde_json::from_value::<protocol_v2::IpcHandshake>(missing);
        assert!(peer.is_err() || peer.unwrap().validate(&expected).is_err());
        let mut malformed = serde_json::to_value(&expected).unwrap();
        malformed["layout_manifest"] = serde_json::json!({"mapping_bytes": 1});
        let peer = serde_json::from_value::<protocol_v2::IpcHandshake>(malformed);
        assert!(peer.is_err() || peer.unwrap().validate(&expected).is_err());
    }
}

#[cfg(test)]
mod parameter_domain_wire_regressions {
    use super::*;
    fn parameter(id: u32, min: f64, max: f64) -> SandboxParameterInfo {
        SandboxParameterInfo {
            value_domain: SandboxParameterDomain::Unknown,
            native_flags: None,
            automatable: false,
            read_only: true,
            can_ramp: false,
            id,
            name: "domain".into(),
            step_count: 0,
            default_value: 0.0,
            default_plain: 0.0,
            unit: String::new(),
            min_plain: min,
            max_plain: max,
        }
    }
    #[test]
    fn au_id_zero_display_values_use_prepared_bounds_not_normalized_bounds() {
        let transport = SandboxTransport::create(0).unwrap();
        assert!(!transport.parameter_value_is_valid(0, -80.0));
        transport
            .initialize_plain_parameter_domains(&[
                parameter(2, 20.0, 20000.0),
                parameter(0, -80.0, 6.0),
            ])
            .unwrap();
        assert!(transport.parameter_value_is_valid(0, -80.0));
        assert!(transport.parameter_value_is_valid(2, 20000.0));
        for (id, value) in [
            (0, -80.01),
            (0, 6.01),
            (1, 0.5),
            (2, f64::NAN),
            (2, f64::INFINITY),
            (2, f64::MAX),
        ] {
            assert!(!transport.parameter_value_is_valid(id, value));
        }
    }
    #[test]
    fn plain_domains_are_rejected_while_being_replaced() {
        let transport = SandboxTransport::create(0).unwrap();
        transport
            .initialize_plain_parameter_domains(&[parameter(7, 0.0, 1.0)])
            .unwrap();
        let kind = transport.atomic_u32(PARAMETER_DOMAIN_KIND);
        let published = kind.load(Ordering::SeqCst);
        assert_eq!(published & 1, 1);
        assert!(transport.parameter_value_is_valid(7, 0.5));
        kind.store(published + 1, Ordering::SeqCst);
        assert!(!transport.parameter_value_is_valid(7, 0.5));
        kind.store(published, Ordering::SeqCst);
        transport
            .initialize_plain_parameter_domains(&[parameter(7, 10.0, 11.0)])
            .unwrap();
        assert_ne!(kind.load(Ordering::SeqCst), published);
        assert!(!transport.parameter_value_is_valid(7, 0.5));
        assert!(transport.parameter_value_is_valid(7, 10.5));
        // A rejected manifest leaves the published table in place.
        assert!(
            transport
                .initialize_plain_parameter_domains(&[parameter(7, 1.0, 0.0)])
                .is_err()
        );
        assert!(transport.parameter_value_is_valid(7, 10.5));
    }
    #[test]
    fn replaced_plain_domains_are_never_read_as_a_mixture() {
        let transport = SandboxTransport::create(0).unwrap();
        let low: Vec<_> = (0..64).map(|id| parameter(id, 0.0, 1.0)).collect();
        let high: Vec<_> = (0..64).map(|id| parameter(id, 10.0, 11.0)).collect();
        transport.initialize_plain_parameter_domains(&low).unwrap();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..20_000 {
                    transport.initialize_plain_parameter_domains(&high).unwrap();
                    transport.initialize_plain_parameter_domains(&low).unwrap();
                }
                done.store(true, Ordering::SeqCst);
            });
            // 5.0 is in neither table. Only a row mixing the old minimum with the
            // new maximum would admit it.
            while !done.load(Ordering::SeqCst) {
                for id in 0..64 {
                    assert!(!transport.parameter_value_is_valid(id, 5.0));
                }
            }
        });
        assert!(transport.parameter_value_is_valid(63, 0.5));
        assert!(!transport.parameter_value_is_valid(63, 10.5));
    }
    #[test]
    fn invalid_display_domain_metadata_is_rejected_before_ready() {
        for domains in [
            vec![parameter(0, f64::NAN, 1.0)],
            vec![parameter(0, 1.0, 0.0)],
            vec![parameter(0, 0.0, f64::MAX)],
            vec![parameter(0, 0.0, 1.0), parameter(0, 0.0, 2.0)],
        ] {
            let transport = SandboxTransport::create(0).unwrap();
            assert!(
                transport
                    .initialize_plain_parameter_domains(&domains)
                    .is_err()
            );
        }
    }
}

#[cfg(test)]
mod recovery_generation_source_tests {
    use super::*;

    #[test]
    fn armed_identity_mismatch_fails_before_sequence_or_cursor_mutation() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let original = SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 1,
            transport_epoch: 0,
            plan_revision: 3,
            state_epoch: 4,
            render_start: 0,
            delivery_render_start: 64,
        };
        let _ = chain.process_bus_buffers_rt_block_with_context(
            64,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            original,
        );
        assert_eq!(chain.input_sequence.load(Ordering::Acquire), 1);
        chain.recovery_watermark.store(1, Ordering::Release);
        chain.recovery_render_minimum.store(64, Ordering::Release);
        chain
            .recovery_phase
            .store(RECOVERY_ARMED, Ordering::Release);
        chain
            .submission_gate
            .fetch_and(!RECOVERY_CLOSED, Ordering::Release);

        let before_cursor = chain.render_cursor.load(Ordering::Acquire);
        let before_sequence = chain.input_sequence.load(Ordering::Acquire);
        let wrong = SandboxBlockContext {
            plan_revision: 9,
            render_start: 64,
            delivery_render_start: 128,
            ..original
        };
        let result = chain.process_bus_buffers_rt_block_with_context(
            64,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
            wrong,
        );
        assert!(!result.ready);
        assert_eq!(
            chain.input_sequence.load(Ordering::Acquire),
            before_sequence
        );
        assert_eq!(chain.render_cursor.load(Ordering::Acquire), before_cursor);
        assert_eq!(
            chain.recovery_phase.load(Ordering::Acquire),
            RECOVERY_FAILED
        );
        assert_ne!(
            chain.submission_gate.load(Ordering::Acquire) & RECOVERY_CLOSED,
            0
        );
    }

    #[test]
    fn parameter_control_is_staged_during_open_recovery_but_midi_remains_closed() {
        let chain = SandboxGainChain::local_fallback(0);
        chain
            .recovery_phase
            .store(RECOVERY_ARMED, Ordering::Release);
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 100,
            parameter_id: 0,
            value: 0.5,
        }));
        assert!(!chain.push_midi_event(SandboxMidiEvent {
            sample_offset: 0,
            data: [0x90, 60, 100],
        }));
    }

    #[test]
    fn rejected_full_parameter_stage_does_not_publish_gain() {
        let chain = SandboxGainChain::local_fallback(0);
        let event = |value| SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value,
        };
        // Fill exactly one sequence's bounded event staging area.
        for index in 0..MAX_BLOCK_PARAM_EVENTS {
            assert!(chain.push_parameter_event(event(0.1 + index as f64 / 4_000.0)));
        }
        let last_accepted = 0.1 + (MAX_BLOCK_PARAM_EVENTS - 1) as f64 / 4_000.0;
        assert_eq!(
            f64::from_bits(chain.transport.gain_bits().load(Ordering::Acquire)) as f32,
            last_accepted as f32
        );
        assert!(!chain.push_parameter_event(event(0.9)));
        assert_eq!(
            f64::from_bits(chain.transport.gain_bits().load(Ordering::Acquire)) as f32,
            last_accepted as f32
        );
    }

    #[test]
    fn continuity_ack_parser_rejects_wrong_stale_and_replayed_generations() {
        let header = protocol_v2::Header {
            request_id: 7,
            session_id: 11,
            stream_epoch: 2,
            transport_epoch: 3,
            plan_revision: 4,
            state_epoch: 5,
            input_render_start: 96,
            delivery_render_start: 192,
            frames: 96,
            bus_count: 1,
            event_count: 0,
            subspan_count: 0,
            payload_bytes: 0,
            flags: 0,
            status: 0,
            layout_id: 1,
        };
        let ack = serde_json::json!({
            "version": 1, "generation": 8, "sequence": 7,
            "next_sequence": 8, "minimum_render_start": 192,
            "status": "armed", "session": 11, "stream": 2,
            "transport": 3, "plan": 4, "state": 5
        })
        .to_string();
        assert!(continuity_ack_matches(&ack, 8, 7, &header));
        assert!(!continuity_ack_matches(&ack, 9, 7, &header));
        assert!(!continuity_ack_matches(&ack, 8, 6, &header));
        assert!(is_replayed_continuity_ack(&ack, 8));
        let wrong_identity = ack.replace("\"plan\":4", "\"plan\":99");
        assert!(!continuity_ack_matches(&wrong_identity, 8, 7, &header));
    }

    #[test]
    fn pending_parameter_event_is_rebased_and_midi_fails_closed() {
        let transport = SandboxTransport::create(0).unwrap();
        let block = 2;
        transport
            .param_event_count(block)
            .store(1, Ordering::Release);
        transport
            .param_event_offset(block, 0)
            .store(100, Ordering::Release);
        transport
            .param_event_id(block, 0)
            .store(0, Ordering::Release);
        transport
            .param_event_value(block, 0)
            .store(0.75_f64.to_bits(), Ordering::Release);
        assert!(rebase_pending_parameter_events(&transport, 1));
        assert_eq!(
            transport
                .param_event_offset(block, 0)
                .load(Ordering::Acquire),
            0
        );
        assert_eq!(
            f64::from_bits(
                transport
                    .param_event_value(block, 0)
                    .load(Ordering::Acquire)
            ),
            0.75
        );

        transport
            .note_event_count(block)
            .store(1, Ordering::Release);
        assert!(!rebase_pending_parameter_events(&transport, 1));
    }
}

#[cfg(test)]
mod bypass_epoch_tests {
    use super::*;

    // Publish without the local processor, then run the real child-side branch:
    // same order as the AU worker (observe epoch -> reset, otherwise process).
    fn publish(chain: &SandboxGainChain, epoch: u64) -> u64 {
        let info = SandboxTransportInfo {
            timeline_epoch: epoch,
            ..SandboxTransportInfo::default()
        };
        chain.push_transport_info(info);
        let seq = chain.advance_input_sequence().unwrap();
        chain.capture_legacy_context(seq, 64);
        chain
            .transport
            .write_input(seq, 64, &chain.input_block, true, None);
        seq
    }

    fn send(
        chain: &SandboxGainChain,
        events: &mut InputEventCollector,
        epoch: u64,
    ) -> &'static str {
        let seq = publish(chain, epoch);
        if chain.transport.observe_timeline_epoch(epoch) {
            // While the worker is stalled, the producer must not flood the ring.
            for _ in 0..32 {
                assert!(!chain.needs_bypass_submission(epoch));
            }
            assert!(chain.transport.begin_output_block(seq));
            reset_audio_timeline_epoch(&chain.transport, events, seq, epoch, || Ok(())).unwrap();
            "dropped"
        } else {
            chain.process_locally(seq, 64);
            "processed"
        }
    }
    fn settled(chain: &SandboxGainChain) -> bool {
        chain
            .editor_capture_token_before(Instant::now() + Duration::from_millis(300))
            .is_some()
    }
    fn note_off(chain: &SandboxGainChain) {
        assert!(chain.push_midi_event(SandboxMidiEvent {
            sample_offset: 0,
            data: [0x80, 60, 0]
        }));
    }

    // Run the worker separately so two callbacks can publish before it wakes.
    fn consume(chain: &SandboxGainChain, events: &mut InputEventCollector, last: &mut u64) {
        loop {
            let seq = chain.transport.next_pending_input_sequence(*last);
            if seq == *last {
                return;
            }
            *last = seq;
            if seq
                <= chain
                    .transport
                    .retired_input_sequence()
                    .load(Ordering::Acquire)
            {
                continue;
            }
            let epoch = chain.input_epoch(seq);
            if chain.transport.observe_timeline_epoch(epoch) {
                assert!(chain.transport.begin_output_block(seq));
                reset_audio_timeline_epoch(&chain.transport, events, seq, epoch, || Ok(()))
                    .unwrap();
            } else {
                chain.process_locally(seq, 64);
            }
        }
    }

    #[test]
    fn bypass_reannounces_an_epoch_retired_by_an_older_reset() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.cross_process = true;
        let mut events = InputEventCollector::new();
        send(&chain, &mut events, 0);
        let stop = publish(&chain, 1);
        let seek = publish(&chain, 2);
        let transport = &chain.transport;
        assert!(transport.begin_output_block(stop));
        transport.abort_output_block_for_epoch_reset(stop);
        transport.request_epoch_reset(1);
        assert!(!chain.needs_bypass_submission(3));
        assert!(transport.begin_epoch_barrier());
        transport.retire_ready_inputs();
        assert_eq!(
            transport.retired_input_sequence().load(Ordering::Acquire),
            seek
        );
        assert!(!chain.needs_bypass_submission(2));
        transport.complete_epoch_reset(1);
        assert!(!chain.needs_bypass_submission(2));
        transport.end_epoch_barrier();
        assert!(chain.needs_bypass_submission(2));
        assert_eq!(send(&chain, &mut events, 2), "dropped");
        assert!(chain.needs_bypass_submission(2));
        assert_eq!(send(&chain, &mut events, 2), "processed");
        assert!(!chain.needs_bypass_submission(2));
        assert!(settled(&chain));
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 0.5
        }));
        assert_eq!(send(&chain, &mut events, 2), "processed");
        assert!(settled(&chain));
        chain.cross_process = false;
    }

    #[test]
    fn bypass_epoch_bursts_settle_with_bounded_retries() {
        for seed in 1..=64_u64 {
            let mut chain = SandboxGainChain::local_fallback(0);
            chain.cross_process = true;
            let mut events = InputEventCollector::new();
            let mut last = 0;
            let mut epoch = 0;
            publish(&chain, epoch);
            consume(&chain, &mut events, &mut last);
            let mut bits = seed;
            for _ in 0..12 {
                bits = bits.wrapping_mul(6364136223846793005).wrapping_add(1);
                epoch += bits >> 63;
                if chain.needs_bypass_submission(epoch) {
                    publish(&chain, epoch);
                }
                if bits & (1 << 62) != 0 {
                    consume(&chain, &mut events, &mut last);
                }
            }
            consume(&chain, &mut events, &mut last);
            for _ in 0..2 {
                if chain.needs_bypass_submission(epoch) {
                    publish(&chain, epoch);
                }
                consume(&chain, &mut events, &mut last);
            }
            assert!(chain.automation_epoch_is_ready(epoch), "seed {seed}");
            assert!(!chain.needs_bypass_submission(epoch), "seed {seed}");
            assert!(
                chain.settled_control_input_sequence().is_some(),
                "seed {seed}"
            );
            chain.cross_process = false;
        }
    }

    #[test]
    fn bypass_drains_deferred_clap_after_reset() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.clap_child = true;
        chain.cross_process = true;
        let mut events = InputEventCollector::new();
        assert_eq!(send(&chain, &mut events, 0), "processed");
        chain
            .clap_pending
            .push((AtomicU64::new(0), AtomicU64::new(0.5f64.to_bits())));
        assert!(!chain.automation_epoch_is_ready(1));
        assert!(chain.needs_bypass_submission(1));
        assert_eq!(send(&chain, &mut events, 1), "dropped");
        assert!(chain.automation_epoch_is_ready(1));
        chain.drain_clap_parameters();
        assert_eq!(chain.clap_pending[0].0.load(Ordering::Acquire), u64::MAX);
        assert!(chain.needs_bypass_submission(1));
        assert_eq!(send(&chain, &mut events, 1), "processed");
        assert!(settled(&chain));
        chain.cross_process = false;
    }

    #[test]
    fn bypass_settles_stop_and_seek_before_the_next_edit() {
        for sounding in [true, false] {
            let mut chain = SandboxGainChain::local_fallback(0);
            chain.cross_process = true; // use native epoch admission without spawning a child
            let mut events = InputEventCollector::new();
            assert_eq!(send(&chain, &mut events, 0), "processed");
            if sounding {
                note_off(&chain);
            }
            assert!(chain.needs_bypass_submission(1));
            assert_eq!(send(&chain, &mut events, 1), "dropped");
            assert!(chain.needs_bypass_submission(1));
            assert_eq!(send(&chain, &mut events, 1), "processed");
            assert!(!chain.needs_bypass_submission(1));
            assert!(settled(&chain));
            assert!(chain.push_parameter_event(SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 0,
                value: 0.5
            }));
            assert!(chain.needs_bypass_submission(1));
            assert_eq!(send(&chain, &mut events, 1), "processed");
            assert!(settled(&chain));
            assert!(chain.transport.require_certain_parameter_controls().is_ok());
            chain.cross_process = false;
        }
    }
}
